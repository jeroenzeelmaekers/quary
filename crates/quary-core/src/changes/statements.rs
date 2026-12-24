//! The staged edits as SQL.

use std::collections::BTreeMap;

use crate::dialect::Dialect;
use crate::query::{RowKey, raw, table_name};

use super::ChangeError;
use super::order;
use super::staged::{Edited, InsertId, NewValue, Staged};

/// One statement of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    pub change: Change,
}

/// What a statement does, and to which row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Delete(RowKey),
    Update(RowKey),
    Insert(InsertId),
}

impl Staged {
    /// One statement per staged row, in the order the [module](super) describes. Each has to touch
    /// exactly one row, which [`apply`](super::apply) checks.
    pub fn to_statements(&self, dialect: &dyn Dialect) -> Result<Vec<Statement>, ChangeError> {
        let table = table_name(&self.table.object, dialect)?;
        let mut rows: Vec<(&RowKey, &Edited)> = self.rows.iter().map(|(key, row)| (&**key, &**row)).collect();
        rows.sort_by_key(|(_, row)| row.staged_at);
        let (deleted, updated): (Vec<_>, Vec<_>) = rows.into_iter().partition(|(_, row)| row.deleted);
        let mut statements = Vec::with_capacity(deleted.len() + updated.len() + self.inserted.len());
        let order = order::deletes(&self.table, &deleted.iter().map(|(_, row)| *row).collect::<Vec<_>>());
        for (key, row) in order.into_iter().map(|at| deleted[at]) {
            statements.push(Statement {
                sql: format!("DELETE FROM {table}\nWHERE {}", self.conditions(key, row, dialect)?),
                change: Change::Delete(key.clone()),
            });
        }
        let order = order::updates(&self.table, &updated.iter().map(|(_, row)| *row).collect::<Vec<_>>())?;
        for (key, row) in order.into_iter().map(|at| updated[at]) {
            let assignments: Vec<String> = self
                .assigned(&row.edits, dialect)
                .map(|(column, value)| format!("{column} = {value}"))
                .collect();
            statements.push(Statement {
                sql: format!(
                    "UPDATE {table}\nSET {}\nWHERE {}",
                    assignments.join(", "),
                    self.conditions(key, row, dialect)?
                ),
                change: Change::Update(key.clone()),
            });
        }
        for row in &self.inserted {
            let (columns, values): (Vec<String>, Vec<String>) = self.assigned(&row.values, dialect).unzip();
            let sql = if columns.is_empty() {
                format!("INSERT INTO {table} DEFAULT VALUES")
            } else {
                format!(
                    "INSERT INTO {table} ({})\nVALUES ({})",
                    columns.join(", "),
                    values.join(", ")
                )
            };
            statements.push(Statement {
                sql,
                change: Change::Insert(row.id),
            });
        }
        Ok(statements)
    }

    /// Each column of `values`, quoted, and the SQL of its new value.
    fn assigned<'a>(
        &'a self,
        values: &'a BTreeMap<usize, NewValue>,
        dialect: &'a dyn Dialect,
    ) -> impl Iterator<Item = (String, String)> + 'a {
        values.iter().map(move |(at, new)| {
            let column = &self.table.columns[*at];
            let value = match new {
                NewValue::Value(text) => dialect.stored(text, column.class),
                NewValue::Null => dialect.literal(None, column.class),
                NewValue::Default => "DEFAULT".to_owned(),
                NewValue::Expr(sql) => raw::wrapped(sql.trim()),
            };
            (dialect.quote_ident(&column.name), value)
        })
    }

    /// The condition that finds the row and requires what was read of it to be unchanged: the
    /// columns an update writes, or every column. A key column that is not written needs no check
    /// of its own.
    fn conditions(&self, key: &RowKey, row: &Edited, dialect: &dyn Dialect) -> Result<String, ChangeError> {
        let table = &self.table;
        let mut conditions = vec![table.identity.predicate(key, dialect)?];
        for (at, value) in &row.read {
            let written = !row.deleted && row.edits.contains_key(at);
            let read = (row.deleted || table.checks_whole_rows) && !table.key.contains(at);
            if written || read {
                conditions.push(table.columns[*at].unchanged(value.as_deref(), dialect)?);
            }
        }
        Ok(conditions.join("\n  AND "))
    }
}
