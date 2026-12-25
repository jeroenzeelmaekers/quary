//! The rows edits are staged on, as they were read. They are the ones a grid shows, so holding one
//! copies none of its values.

use std::collections::HashMap;
use std::sync::Arc;

use crate::grid::{Ordinal, Row, SharedRow, Value};
use crate::query::{QueryError, RowIdentity, RowKey};

use super::ChangeError;
use super::staged::Staged;
use super::table::Table;

/// Where the rows of a page hold the columns of the table. Make it once for all rows of the page.
#[derive(Clone, Debug)]
pub struct ReadColumns(Arc<[Option<Ordinal>]>);

/// The values of a row that were read. Columns are named by their index in the table.
#[derive(Clone, Debug)]
pub(super) struct Held {
    row: SharedRow,
    columns: ReadColumns,
}

impl Held {
    pub(super) fn get(&self, at: usize) -> Option<&Value> {
        let place = self.columns.0.get(at).copied().flatten()?;
        place.of(self.row.values())
    }

    /// The columns that were read, in the order of the table.
    pub(super) fn columns(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.columns.0.len()).filter(|&at| self.get(at).is_some())
    }

    /// Whether every column was read with the same value as in `other`.
    pub(super) fn is_same(&self, other: &Held) -> bool {
        let same_row = self.row.is(&other.row) && Arc::ptr_eq(&self.columns.0, &other.columns.0);
        same_row
            || (self.columns.0.len() == other.columns.0.len()
                && (0..self.columns.0.len()).all(|at| self.get(at) == other.get(at)))
    }

    #[cfg(test)]
    pub(super) fn is_shared_with(&self, other: &Held) -> bool {
        self.row.is(&other.row)
    }
}

/// A row as the server sent it, made by [`Staged::share_row`] or [`Staged::read_row`]. Cloning it
/// copies no values.
#[derive(Clone, Debug)]
pub struct ReadRow {
    pub(super) key: Arc<RowKey>,
    pub(super) read: Held,
}

impl ReadRow {
    pub fn key(&self) -> &RowKey {
        &self.key
    }
}

impl Staged {
    /// Where rows that hold the column of each name at its ordinal have those of this table. Names the
    /// table does not have are ignored, and of two that are the same the last counts.
    pub fn columns_read<'a>(&self, columns: impl IntoIterator<Item = (&'a str, Ordinal)>) -> ReadColumns {
        let places: HashMap<&str, Ordinal> = columns.into_iter().collect();
        let columns = self.table.columns.iter();
        ReadColumns(
            columns
                .map(|column| places.get(column.name.as_str()).copied())
                .collect(),
        )
    }

    /// A row of this table to stage edits of, from its key and the row it was read as, whose values
    /// are where `columns` says.
    pub fn share_row(&self, key: RowKey, row: SharedRow, columns: &ReadColumns) -> Result<ReadRow, ChangeError> {
        self.table.check_key(&key)?;
        let read = Held {
            row,
            columns: columns.clone(),
        };
        if let Some(&at) = self.table.key.iter().find(|&&at| read.get(at).is_none()) {
            return Err(ChangeError::NotRead(self.table.columns[at].name.clone()));
        }
        Ok(ReadRow {
            key: Arc::new(key),
            read,
        })
    }

    /// [`share_row`](Staged::share_row) for loose values, each with the name of its column. The
    /// columns of the key take their values from it when they are not given.
    pub fn read_row<'a>(
        &self,
        key: RowKey,
        values: impl IntoIterator<Item = (&'a str, Value)>,
    ) -> Result<ReadRow, ChangeError> {
        self.table.check_key(&key)?;
        let (mut names, mut row): (Vec<&str>, Vec<Value>) = values.into_iter().unzip();
        for (&at, value) in self.table.key.iter().zip(key.values()) {
            let name = self.table.columns[at].name.as_str();
            if !names.contains(&name) {
                names.push(name);
                row.push(Some(value.clone()));
            }
        }
        let ordinals = (0..names.len()).map(Ordinal::in_row);
        let columns = self.columns_read(names.iter().copied().zip(ordinals));
        self.share_row(key, SharedRow::from(Row::from(row)), &columns)
    }
}

impl Table {
    fn check_key(&self, key: &RowKey) -> Result<(), ChangeError> {
        match &self.identity {
            RowIdentity::Key(columns) if columns.len() != key.values().len() => Err(QueryError::WrongRowKey.into()),
            _ => Ok(()),
        }
    }
}
