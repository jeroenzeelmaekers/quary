//! The `SELECT` behind a table tab: which rows of one table to show, in which order, a page at
//! a time, and the `COUNT(*)` that goes with it.
//!
//! Everything a [`TableQuery`] is built from is data, not SQL. Each name is written by
//! [`Dialect::quote_ident`] and each value by [`Dialect::literal`], typed by the class of the
//! column it is compared with; a value the column cannot hold is a [`QueryError`], never a
//! query. The one exception is [`TableQuery::raw_where`], the user's own predicate, whose
//! limits are described in [`raw`].
//!
//! # Paging
//!
//! Rows are ordered by [`TableQuery::sort`], then by the dialect's row locator when
//! [`TableQuery::tiebreak`] asks for it. Where `NULL` sorts is left to the server. Without either
//! there is no `ORDER BY`, and with an order that does not tell every row apart ties come in any
//! order, so `LIMIT`/`OFFSET` pages may repeat or miss rows. [`page`] chooses an order that
//! does.

mod error;
mod filter;
pub mod page;
pub mod raw;
#[cfg(test)]
mod tests;
mod value;

use crate::dialect::Dialect;
use crate::grid::SortDir;
use crate::object::{ObjectKind, ObjectRef};
use crate::type_class::TypeClass;

pub use error::QueryError;
pub use filter::{Combine, Filter, FilterColumn, FilterOp, FilterValue, LIKE_ESCAPE, Operands, like_escaped};
pub use raw::RawWhereError;

/// A column of the table: its name, how its values are written, and the server's type name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryColumn {
    pub name: String,
    pub class: TypeClass,
    /// The server's type name (`int4`, `text`, …), empty when unknown.
    pub ty: String,
}

impl QueryColumn {
    pub fn new(name: &str, ty: &str, class: TypeClass) -> QueryColumn {
        QueryColumn {
            name: name.to_owned(),
            class,
            ty: ty.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sort {
    pub column: String,
    pub dir: SortDir,
}

impl Sort {
    pub fn new(column: &str, dir: SortDir) -> Sort {
        Sort {
            column: column.to_owned(),
            dir,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableQuery {
    pub table: ObjectRef,
    /// The table's columns, selected in this order; `SELECT *` when empty. A filter or a sort
    /// can only name a column listed here.
    pub columns: Vec<QueryColumn>,
    pub filters: Vec<Filter>,
    /// Whether a row has to pass every filter or any one of them.
    pub combine: Combine,
    /// The user's own predicate, required on top of the filters. See [`raw`].
    pub raw_where: Option<String>,
    /// The first entry sorts first.
    pub sort: Vec<Sort>,
    /// Ends the order with the row locator the dialect has for a relation of this kind
    /// ([`Dialect::row_locator`]), so rows the sort leaves tied keep one place.
    pub tiebreak: Option<ObjectKind>,
    pub limit: Option<u64>,
    pub offset: u64,
}

impl TableQuery {
    /// Every row of `table`, unfiltered, unsorted and unpaged.
    pub fn new(table: ObjectRef, columns: Vec<QueryColumn>) -> TableQuery {
        TableQuery {
            table,
            columns,
            filters: Vec::new(),
            combine: Combine::And,
            raw_where: None,
            sort: Vec::new(),
            tiebreak: None,
            limit: None,
            offset: 0,
        }
    }

    /// The page of rows this query describes.
    pub fn to_sql(&self, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let mut sql = format!("SELECT {}", self.selected(dialect)?);
        self.push_source_and_conditions(&mut sql, dialect)?;
        let mut keys = self
            .sort
            .iter()
            .map(|sort| self.sort_key(sort, dialect))
            .collect::<Result<Vec<String>, QueryError>>()?;
        keys.extend(
            self.tiebreak
                .and_then(|kind| dialect.row_locator(kind))
                .map(str::to_owned),
        );
        if !keys.is_empty() {
            sql.push_str("\nORDER BY ");
            sql.push_str(&keys.join(", "));
        }
        match self.limit {
            Some(limit) => {
                sql.push('\n');
                sql.push_str(&dialect.limit_offset(limit, self.offset));
            }
            None if self.offset > 0 => return Err(QueryError::OffsetWithoutLimit),
            None => {}
        }
        Ok(sql)
    }

    /// How many rows pass the filters, whatever the sort and the page.
    pub fn count_sql(&self, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let mut sql = "SELECT COUNT(*)".to_owned();
        self.push_source_and_conditions(&mut sql, dialect)?;
        Ok(sql)
    }

    fn selected(&self, dialect: &dyn Dialect) -> Result<String, QueryError> {
        if self.columns.is_empty() {
            return Ok("*".to_owned());
        }
        let names = self
            .columns
            .iter()
            .map(|column| checked_name(&column.name).map(|name| dialect.quote_ident(name)))
            .collect::<Result<Vec<String>, QueryError>>()?;
        Ok(names.join(", "))
    }

    fn push_source_and_conditions(&self, sql: &mut String, dialect: &dyn Dialect) -> Result<(), QueryError> {
        if let Some(schema) = &self.table.schema {
            checked_name(schema)?;
        }
        checked_name(&self.table.name)?;
        sql.push_str("\nFROM ");
        sql.push_str(&dialect.qualified(&self.table));
        let filters = filter::predicates(&self.filters, self.combine, &self.columns, dialect)?;
        let raw = match &self.raw_where {
            Some(raw) => raw::contained(raw)?.map(raw::wrapped),
            None => None,
        };
        let conditions = match (filters, raw) {
            (Some(filters), Some(raw)) => format!("({filters}) AND {raw}"),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => return Ok(()),
        };
        sql.push_str("\nWHERE ");
        sql.push_str(&conditions);
        Ok(())
    }

    fn sort_key(&self, sort: &Sort, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let column = column(&self.columns, &sort.column)?;
        let name = dialect.quote_ident(checked_name(&column.name)?);
        let direction = match sort.dir {
            SortDir::Ascending => "ASC",
            SortDir::Descending => "DESC",
        };
        Ok(format!(
            "{} {direction}",
            dialect.comparable(&name, column.class, &column.ty)
        ))
    }
}

fn column<'a>(columns: &'a [QueryColumn], name: &str) -> Result<&'a QueryColumn, QueryError> {
    columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| QueryError::UnknownColumn(name.to_owned()))
}

/// No database takes an empty name, and none can be sent one that holds a NUL character.
fn checked_name(name: &str) -> Result<&str, QueryError> {
    if name.is_empty() || name.contains('\0') {
        return Err(QueryError::InvalidName(name.to_owned()));
    }
    Ok(name)
}
