//! The staged edits as SQL.

use std::collections::BTreeMap;

use crate::dialect::Dialect;
use crate::query::{QueryColumn, RowKey, raw, table_name};

use super::order;
use super::staged::{Edited, InsertId, NewValue, RowRef, Staged};
use super::{ChangeError, Check, Checks};

/// One statement of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    pub change: Change,
    /// How many rows the server has to report for it, `None` to accept any answer.
    pub rows: Option<u64>,
}

/// `statements` as the transaction that commits them, for reading and copying.
pub fn script(statements: &[Statement]) -> String {
    let mut script = String::from("BEGIN;\n\n");
    for statement in statements {
        script.push_str(&statement.sql);
        script.push_str(";\n\n");
    }
    script.push_str("COMMIT;\n");
    script
}

/// What a statement does, and to which row or part of the structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Delete(RowKey),
    Update(RowKey),
    Insert(InsertId),
    /// Part of the changes to the structure at these indexes of
    /// [`TableEdits::changes`](crate::alter::TableEdits::changes): several when one statement makes
    /// them all.
    Alter(Vec<usize>),
    /// Part of creating a table.
    Create,
}

impl Change {
    /// The row it is about, `None` when it is about the structure.
    pub fn row(&self) -> Option<RowRef> {
        match self {
            Change::Delete(key) | Change::Update(key) => Some(RowRef::Read(key.clone())),
            Change::Insert(id) => Some(RowRef::Inserted(*id)),
            Change::Alter(_) | Change::Create => None,
        }
    }
}

/// The most rows one [`Check`] asks about.
const CHECKED_AT_ONCE: usize = 200;

impl Staged {
    /// The queries that tell whether the edited and deleted rows still are as they were read, for
    /// [`compare`](super::compare) after a commit the server did not confirm. When a key was edited,
    /// a row that took the key of another is told apart by its other columns.
    pub fn to_checks(&self, dialect: &dyn Dialect) -> Result<Checks, ChangeError> {
        let table = table_name(&self.table.object, dialect)?;
        let mut staged: Vec<(&RowKey, &Edited)> = self.rows.iter().map(|(key, row)| (&**key, &**row)).collect();
        staged.sort_by_key(|(_, row)| (self.tells_by_staying(row), row.staged_at));
        let keys_moved = staged.iter().any(|(_, row)| row.writes(&self.table.key));
        let lock = dialect.row_lock();
        let queries = staged
            .chunk_by(|(_, a), (_, b)| self.tells_by_staying(a) == self.tells_by_staying(b))
            .flat_map(|rows| rows.chunks(CHECKED_AT_ONCE))
            .map(|rows| {
                let conditions = rows
                    .iter()
                    .map(|(key, row)| Ok(format!("({})", self.conditions(key, row, keys_moved, dialect)?)))
                    .collect::<Result<Vec<String>, ChangeError>>()?;
                let conditions = conditions.join("\n   OR ");
                let plain = format!("SELECT COUNT(*) FROM {table}\nWHERE {conditions}");
                let held = lock.map(|lock| {
                    format!(
                        "SELECT COUNT(*) FROM (SELECT 1 FROM {table}\nWHERE {conditions}\n{}) AS held",
                        lock.clause
                    )
                });
                let (sql, unheld) = match held {
                    Some(held) => (held, Some(plain)),
                    None => (plain, None),
                };
                Ok(Check {
                    sql,
                    unheld,
                    rows: rows.len() as u64,
                    deleted: rows.iter().all(|(_, row)| self.tells_by_staying(row)),
                })
            })
            .collect::<Result<Vec<Check>, ChangeError>>()?;
        Ok(Checks {
            queries,
            has_new_rows: !self.inserted.is_empty(),
        })
    }

    /// Whether finding `row` shows that the commit did not go through: it is deleted, and no new row
    /// can take its key and be found in its place.
    fn tells_by_staying(&self, row: &Edited) -> bool {
        let key = &self.table.key;
        let takes = |values: &BTreeMap<usize, NewValue>| {
            key.iter().any(|at| values.contains_key(at))
                && key.iter().all(|at| match (values.get(at), row.held(*at)) {
                    (Some(new), Some(held)) => new.may_equal(held.as_deref(), self.table.columns[*at].class),
                    _ => true,
                })
        };
        row.deleted && !self.inserted.values().any(|inserted| takes(&inserted.values))
    }

    /// One statement per staged row, in the order the [module](super) describes. Each has to touch
    /// exactly one row, which [`apply`](super::apply) checks.
    pub fn to_statements(&self, dialect: &dyn Dialect) -> Result<Vec<Statement>, ChangeError> {
        let table = table_name(&self.table.object, dialect)?;
        let or_fail = if self.table.resolves_conflicts {
            dialect.or_fail()
        } else {
            ""
        };
        let mut staged: Vec<(&RowKey, &Edited)> = self.rows.iter().map(|(key, row)| (&**key, &**row)).collect();
        staged.sort_by_key(|(_, row)| row.staged_at);
        let rows: Vec<&Edited> = staged.iter().map(|(_, row)| *row).collect();
        if let Some((moved, renamed)) = order::cleared(&self.table, &rows) {
            return Err(ChangeError::ReferenceCleared {
                moved: staged[moved].0.clone(),
                renamed: staged[renamed].0.clone(),
            });
        }
        let order = order::sequence(&self.table, &rows).map_err(|(taker, holder)| ChangeError::KeysTraded {
            taker: staged[taker].0.clone(),
            holder: staged[holder].0.clone(),
        })?;
        let mut statements = Vec::with_capacity(staged.len() + self.inserted.len());
        let mut keys_moved = false;
        for (key, row) in order.into_iter().map(|at| staged[at]) {
            let conditions = self.conditions(key, row, keys_moved, dialect)?;
            keys_moved |= row.writes(&self.table.key);
            statements.push(if row.deleted {
                one_row(
                    format!("DELETE FROM {table}\nWHERE {conditions}"),
                    Change::Delete(key.clone()),
                )
            } else {
                let edits = row.edits.iter().map(|(at, edit)| (at, &edit.new));
                let assignments: Vec<String> = self
                    .assigned(edits, dialect, |column, name, value| {
                        dialect.replacing(name, value, column.class, &column.ty)
                    })
                    .map(|(column, value)| format!("{column} = {value}"))
                    .collect();
                one_row(
                    format!(
                        "UPDATE{or_fail} {table}\nSET {}\nWHERE {conditions}",
                        assignments.join(", ")
                    ),
                    Change::Update(key.clone()),
                )
            });
        }
        for (id, row) in &self.inserted {
            let stored = |column: &QueryColumn, _: &str, value: &str| dialect.stored(value, column.class);
            let (columns, values): (Vec<String>, Vec<String>) =
                self.assigned(row.values.iter(), dialect, stored).unzip();
            let sql = if columns.is_empty() && or_fail.is_empty() {
                dialect.insert_defaults(&table)
            } else if columns.is_empty() {
                format!("INSERT{or_fail} INTO {table} DEFAULT VALUES")
            } else {
                format!(
                    "INSERT{or_fail} INTO {table} ({})\nVALUES ({})",
                    columns.join(", "),
                    values.join(", ")
                )
            };
            statements.push(one_row(sql, Change::Insert(*id)));
        }
        Ok(statements)
    }

    /// Each column of `values`, quoted, and the SQL of its new value, for which `written` gets the column,
    /// its quoted name and the text.
    fn assigned<'a>(
        &'a self,
        values: impl Iterator<Item = (&'a usize, &'a NewValue)> + 'a,
        dialect: &'a dyn Dialect,
        written: impl Fn(&QueryColumn, &str, &str) -> String + 'a,
    ) -> impl Iterator<Item = (String, String)> + 'a {
        values.map(move |(at, new)| {
            let column = &self.table.columns[*at];
            let name = dialect.quote_ident(&column.name);
            let value = match new {
                NewValue::Value(text) => written(column, &name, text),
                NewValue::Null => dialect.literal(None, column.class),
                NewValue::Default => match (dialect.default_value(), &self.table.defaults[*at]) {
                    (Some(word), _) => word.to_owned(),
                    (None, Some(expression)) => raw::wrapped(expression),
                    (None, None) => dialect.literal(None, column.class),
                },
                NewValue::Expr(sql) => raw::wrapped(sql.trim()),
            };
            (name, value)
        })
    }

    /// The condition that finds the row and requires what was read of it to be unchanged: every
    /// column of a deleted row but its key, and the columns an update writes. Once an earlier
    /// statement changed a key (`keys_moved`), the row found may be the one that took it, so an
    /// update checks the columns that tell rows apart too.
    fn conditions(
        &self,
        key: &RowKey,
        row: &Edited,
        keys_moved: bool,
        dialect: &dyn Dialect,
    ) -> Result<String, ChangeError> {
        let table = &self.table;
        let mut conditions = vec![table.identity.predicate(key, dialect)?];
        let written = row.edits.keys().filter(|at| row.read.get(**at).is_none());
        let mut columns: Vec<usize> = row.read.columns().chain(written.copied()).collect();
        columns.sort_unstable();
        for at in columns {
            let checked = row.writes(&[at])
                || ((row.deleted || table.checks_whole_rows) && !table.key.contains(&at))
                || (keys_moved && table.tells_rows_apart(at));
            if let Some(value) = row.held(at).filter(|_| checked) {
                conditions.push(table.columns[at].unchanged(value.as_deref(), dialect)?);
            }
        }
        Ok(conditions.join("\n  AND "))
    }
}

/// A statement that has to touch exactly one row.
fn one_row(sql: String, change: Change) -> Statement {
    Statement {
        sql,
        change,
        rows: Some(1),
    }
}
