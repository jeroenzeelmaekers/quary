//! A staged row someone else changed: reading it again, what differs by now, and staging its edits
//! anew on the values it has.

use std::sync::Arc;

use crate::dialect::Dialect;
use crate::driver::{Event, RunOptions, Session};
use crate::error::DbError;
use crate::grid::{Ordinal, Row, SharedRow, Value};
use crate::query::{RowKey, table_name};

use super::staged::{Edit, Edited, NewValue, Staged};
use super::{ChangeError, ReadRow};

/// A column of a staged row that no longer holds the value it was read with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    pub column: String,
    pub was: Value,
    pub theirs: Value,
    /// What it is staged to become, `None` when it is not edited.
    pub mine: Option<NewValue>,
}

/// Runs `sql`, made by [`Staged::to_row_query`], and returns the row, `None` when it is gone.
pub fn read_again(session: &mut dyn Session, sql: &str) -> Result<Option<Row>, DbError> {
    let mut found = None;
    session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Rows(rows) = event {
            found = found.take().or(rows.into_iter().next());
        }
    })?;
    Ok(found)
}

impl Staged {
    /// Whether a row is still found once someone else changed it: not when only its place in the
    /// table addresses it, which every update changes.
    pub fn finds_changed_rows(&self) -> bool {
        !self.table.key.is_empty()
    }

    /// The query that reads every column of the row `key` again, for [`read_again`].
    pub fn to_row_query(&self, key: &RowKey, dialect: &dyn Dialect) -> Result<String, ChangeError> {
        let table = table_name(&self.table.object, dialect)?;
        let columns = self.table.columns.iter();
        let columns: Vec<String> = columns.map(|column| dialect.quote_ident(&column.name)).collect();
        let condition = self.table.identity.predicate(key, dialect)?;
        Ok(format!(
            "SELECT {}\nFROM {table}\nWHERE {condition}",
            columns.join(", ")
        ))
    }

    /// The row `key` as [`read_again`] returned it.
    pub fn row_read_again(&self, key: &RowKey, row: Row) -> Result<ReadRow, ChangeError> {
        let names = self.table.columns.iter().map(|column| column.name.as_str());
        let columns = self.columns_read(names.zip((0..).map(Ordinal::in_row)));
        self.share_row(key.clone(), SharedRow::from(row), &columns)
    }

    /// The columns of the staged row `now` that no longer hold what they were read with, the edited
    /// ones first.
    pub fn clashes(&self, now: &ReadRow) -> Vec<Clash> {
        let Some(staged) = self.rows.get(&*now.key) else {
            return Vec::new();
        };
        let differs = now.read.columns().filter_map(|at| {
            let (was, theirs) = (staged.held(at)?, now.read.get(at)?);
            (was != theirs).then(|| Clash {
                column: self.table.columns[at].name.clone(),
                was: was.clone(),
                theirs: theirs.clone(),
                mine: staged.edits.get(&at).map(|edit| edit.new.clone()),
            })
        });
        let (mut edited, others): (Vec<Clash>, Vec<Clash>) = differs.partition(|clash| clash.mine.is_some());
        edited.extend(others);
        edited
    }

    /// Stages what is staged on the row `now` anew on the values it has, which the statements then
    /// require it to hold. An edit to the value it already has is no longer one.
    pub fn rebase(&mut self, now: &ReadRow) {
        let Some((key, staged)) = self.rows.get_key_value(&*now.key) else {
            return;
        };
        let (key, mut staged) = (key.clone(), Edited::clone(staged));
        staged.read = now.read.clone();
        for (at, edit) in std::mem::take(&mut staged.edits) {
            let Some(theirs) = now.read.get(at) else {
                staged.edits.insert(at, edit);
                continue;
            };
            if !edit.new.is(theirs.as_deref(), self.table.columns[at].class) {
                let (new, was) = (edit.new.clone(), theirs.clone());
                staged.edits.insert(at, Arc::new(Edit { new, was }));
            }
        }
        self.change(&key, Some(staged).filter(|row| row.deleted || !row.edits.is_empty()));
    }
}
