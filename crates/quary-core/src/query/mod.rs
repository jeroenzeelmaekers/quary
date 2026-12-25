//! The `SELECT` behind a table tab: which rows of one table to show, in which order, a page at
//! a time, and the `COUNT(*)` that goes with it.
//!
//! Everything a [`TableQuery`] is built from is data, not SQL. Each name is written by
//! [`Dialect::quote_ident`] and each value by the [`Dialect`], typed by the class of the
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
//!
//! # Editing
//!
//! [`TableQuery::identity`] adds the columns that address each row to the result, after the
//! columns shown; see [`identity`].

mod error;
mod filter;
pub mod identity;
pub mod list;
mod lookup;
pub mod page;
pub mod raw;
#[cfg(test)]
mod tests;
mod value;

use std::collections::BTreeSet;

use crate::dialect::Dialect;
use crate::grid::SortDir;
use crate::object::{ObjectKind, ObjectRef};
use crate::type_class::TypeClass;

pub use error::QueryError;
pub use filter::{Combine, Filter, FilterColumn, FilterOp, FilterValue, LIKE_ESCAPE, Operands, like_escaped};
pub use identity::{KeyReader, ReadOnly, RowIdentity, RowKey};
pub use lookup::Lookup;
pub use raw::RawWhereError;

/// A column of the table: its name, how its values are written, and the server's type name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryColumn {
    pub name: String,
    pub class: TypeClass,
    /// The server's type name (`int4`, `text`, …), empty when unknown.
    pub ty: String,
    /// The type that says how its values compare: what a domain is over, `ty` for every other type.
    pub base: String,
    /// Whether the server can tell two of its values equal.
    pub has_equality: bool,
}

impl QueryColumn {
    pub fn new(name: &str, ty: &str, class: TypeClass) -> QueryColumn {
        QueryColumn {
            name: name.to_owned(),
            class,
            ty: ty.to_owned(),
            base: ty.to_owned(),
            has_equality: true,
        }
    }

    fn is_domain(&self) -> bool {
        self.base != self.ty
    }

    /// The condition that the column still has the `value` it was read with, `None` for `NULL`.
    /// Joined to [`RowIdentity::predicate`], it keeps a statement from overwriting a value that
    /// someone else changed since.
    pub fn unchanged(&self, value: Option<&str>, dialect: &dyn Dialect) -> Result<String, QueryError> {
        if value.is_some_and(|value| value.contains('\0')) {
            return Err(QueryError::NulInValue {
                column: self.name.clone(),
            });
        }
        let name = dialect.quote_ident(checked_name(&self.name)?);
        Ok(dialect.unchanged(&name, value, self.class, &self.ty))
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
    /// The table's columns, selected first and in this order; `SELECT *` when empty. A filter can
    /// only name a column listed here, and a sort one listed here or in the identity's key.
    pub columns: Vec<QueryColumn>,
    /// The names of the `columns` that are not selected, because the grid hides them. Rows are still
    /// filtered and sorted by them, so hiding a column never changes which rows a page holds.
    pub skipped: BTreeSet<String>,
    /// What addresses a row. Its columns that are not among the ones selected are selected after
    /// them, and [`RowIdentity::locate`] finds them by name.
    pub identity: Option<RowIdentity>,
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
            skipped: BTreeSet::new(),
            identity: None,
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
                .map(|locator| locator.place.join(", ")),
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

    /// The rows `filter` keeps of the ones that pass now, as one condition in SQL for
    /// [`TableQuery::raw_where`]. It is checked as SQL of the user's own is, since it takes that place.
    pub fn narrowed(&self, filter: &Filter, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let added = filter::predicate(filter, &self.columns, dialect)?;
        let applied = match self.conditions(dialect)? {
            (Some(filters), Some(raw)) => Some(format!("({filters}) AND ({raw})")),
            (Some(filters), None) => Some(filters),
            (None, raw) => raw.map(str::to_owned),
        };
        let narrowed = match applied {
            Some(applied) => format!("({applied}) AND {added}"),
            None => added,
        };
        raw::contained(&narrowed)?;
        Ok(narrowed)
    }

    /// The filters as one predicate, and the user's own.
    fn conditions(&self, dialect: &dyn Dialect) -> Result<(Option<String>, Option<&str>), QueryError> {
        let filters = filter::predicates(&self.filters, self.combine, &self.columns, dialect)?;
        let raw = match &self.raw_where {
            Some(raw) => raw::contained(raw)?,
            None => None,
        };
        Ok((filters, raw))
    }

    /// The columns of the table a page is read with: those not [`skipped`](Self::skipped), or all of
    /// them when nothing would be left.
    pub fn selected_columns(&self) -> Vec<&QueryColumn> {
        let kept: Vec<&QueryColumn> = self
            .columns
            .iter()
            .filter(|column| !self.skipped.contains(&column.name))
            .collect();
        if kept.is_empty() {
            self.columns.iter().collect()
        } else {
            kept
        }
    }

    fn selected(&self, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let every_column = self.columns.is_empty();
        let selected = self.selected_columns();
        let hidden = self
            .identity_key()
            .iter()
            .filter(|column| !every_column && !selected.iter().any(|shown| shown.name == column.name));
        let mut names = selected
            .iter()
            .copied()
            .chain(hidden)
            .map(|column| checked_name(&column.name).map(|name| dialect.quote_ident(name)))
            .collect::<Result<Vec<String>, QueryError>>()?;
        if every_column {
            names.push("*".to_owned());
        }
        if let Some(RowIdentity::Locator(locator)) = &self.identity {
            names.extend(locator.columns.iter().map(|column| {
                if column.sql == column.name {
                    column.sql.to_owned()
                } else {
                    format!("{} AS {}", column.sql, dialect.quote_ident(column.name))
                }
            }));
        }
        Ok(names.join(", "))
    }

    fn identity_key(&self) -> &[QueryColumn] {
        match &self.identity {
            Some(RowIdentity::Key(columns)) => columns,
            _ => &[],
        }
    }

    fn push_source_and_conditions(&self, sql: &mut String, dialect: &dyn Dialect) -> Result<(), QueryError> {
        sql.push_str("\nFROM ");
        sql.push_str(&table_name(&self.table, dialect)?);
        let (filters, raw) = self.conditions(dialect)?;
        let conditions = match (filters, raw.map(raw::wrapped)) {
            (Some(filters), Some(raw)) => format!("({filters}) AND {raw}"),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => return Ok(()),
        };
        sql.push_str("\nWHERE ");
        sql.push_str(&conditions);
        Ok(())
    }

    fn sort_key(&self, sort: &Sort, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let column = column(&self.columns, &sort.column).or_else(|_| column(self.identity_key(), &sort.column))?;
        let name = dialect.quote_ident(checked_name(&column.name)?);
        let direction = match sort.dir {
            SortDir::Ascending => "ASC",
            SortDir::Descending => "DESC",
        };
        Ok(format!(
            "{} {direction}",
            dialect.comparable(&name, column.class, &column.base)
        ))
    }
}

fn column<'a>(columns: &'a [QueryColumn], name: &str) -> Result<&'a QueryColumn, QueryError> {
    columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| QueryError::UnknownColumn(name.to_owned()))
}

/// The qualified name of `table` as SQL.
pub(crate) fn table_name(table: &ObjectRef, dialect: &dyn Dialect) -> Result<String, QueryError> {
    if let Some(schema) = &table.schema {
        checked_name(schema)?;
    }
    checked_name(&table.name)?;
    Ok(dialect.qualified(table))
}

/// No database takes an empty name, and none can be sent one that holds a NUL character.
fn checked_name(name: &str) -> Result<&str, QueryError> {
    if name.is_empty() || name.contains('\0') {
        return Err(QueryError::InvalidName(name.to_owned()));
    }
    Ok(name)
}
