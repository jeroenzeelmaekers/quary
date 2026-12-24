//! The edits staged on one table and the SQL they become.
//!
//! A [`ChangeSet`] records changed cells, inserted rows and deleted rows without touching the
//! server. It keeps every edited row's values as they were read, so a cell set back to its value is
//! no change, and the history of its steps, for undo and redo. [`Staged`], which it dereferences to,
//! answers what the grid paints and writes the statements ([`Staged::to_statements`]); [`apply`]
//! runs them in one transaction.
//!
//! # Someone else's changes
//!
//! An `UPDATE` finds its row by the [identity](crate::query::identity) and also requires every
//! column it writes to hold the value it was read with. A `DELETE` requires that of every column
//! that was read. A row someone else changed or deleted is then not touched, and [`apply`] rolls
//! everything back when a statement did not touch exactly one row.
//!
//! # Order
//!
//! Deletes come first, then updates, then inserts, so a key or unique value a row gives up is free
//! for the next. Each kind keeps the order it was staged in, except that:
//!
//! - a deleted row comes before the deleted row it references in the same table;
//! - an updated row that gives up a unique value comes before the one that takes it, as when a
//!   list of positions moves up by one;
//! - otherwise rows whose key changes come after those whose key does not, so no statement finds a
//!   row under a key another row had when it was read.
//!
//! Rows that trade unique values have no such order, so the server refuses their statements unless
//! the constraint is deferred. Quary does not park a value in between: a
//! trigger would see it, and `ON UPDATE CASCADE` would carry it to other tables. Rows that trade the
//! key they are found by are refused with [`ChangeError::KeysTraded`], since the second statement
//! could find the wrong row.
//!
//! Values are compared as text, so a value typed in another spelling than the server prints (`02`
//! for `2`) is not recognised as one another row gives up, nor is the result of an expression.

mod apply;
mod error;
mod order;
mod staged;
mod statements;
#[cfg(test)]
mod tests;

use std::ops::Deref;

use crate::object::ObjectRef;
use crate::query::RowIdentity;
use crate::schema::TableStructure;

pub use apply::{ApplyError, apply};
pub use error::ChangeError;
pub use staged::{Counts, InsertId, NewValue, Place, ReadRow, RowRef, RowState, Staged};
pub use statements::{Change, Statement};

/// The staged edits of one table, with their undo history.
#[derive(Clone, Debug)]
pub struct ChangeSet {
    staged: Staged,
    past: Vec<Snapshot>,
    future: Vec<Snapshot>,
}

/// One entry of the undo history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// What the menu calls it: `Edit Cell`, `Delete 3 Rows`.
    pub name: String,
    /// The first cell or row the step changed.
    pub place: Option<Place>,
}

#[derive(Clone, Debug)]
struct Snapshot {
    step: Step,
    staged: Staged,
}

impl ChangeSet {
    /// No edits yet on `table`, whose rows are addressed by `identity`.
    pub fn new(table: ObjectRef, structure: &TableStructure, identity: RowIdentity) -> ChangeSet {
        ChangeSet {
            staged: Staged::new(table, structure, identity, false),
            past: Vec::new(),
            future: Vec::new(),
        }
    }

    /// [`ChangeSet::new`], but an update requires every column that was read to be unchanged, not
    /// only the ones it writes. The result of a query on a table without a key needs it; see
    /// [`query::identity`](crate::query::identity).
    pub fn checking_whole_rows(table: ObjectRef, structure: &TableStructure, identity: RowIdentity) -> ChangeSet {
        ChangeSet {
            staged: Staged::new(table, structure, identity, true),
            past: Vec::new(),
            future: Vec::new(),
        }
    }

    /// Makes the edits `edit` stages one entry of the undo history, called `name`. When it fails,
    /// none of them are staged; when they change nothing, no entry is added.
    pub fn step<T>(
        &mut self,
        name: impl Into<String>,
        edit: impl FnOnce(&mut Staged) -> Result<T, ChangeError>,
    ) -> Result<T, ChangeError> {
        let before = self.staged.clone();
        self.staged.forget_place();
        let edited = edit(&mut self.staged);
        if edited.is_err() || self.staged.has_same_changes(&before) {
            self.staged = before;
            return edited;
        }
        self.past.push(Snapshot {
            step: Step {
                name: name.into(),
                place: self.staged.place().cloned(),
            },
            staged: before,
        });
        self.future.clear();
        edited
    }

    /// The step [`undo`](ChangeSet::undo) takes back next.
    pub fn next_undo(&self) -> Option<&Step> {
        self.past.last().map(|snapshot| &snapshot.step)
    }

    /// The step [`redo`](ChangeSet::redo) brings back next.
    pub fn next_redo(&self) -> Option<&Step> {
        self.future.last().map(|snapshot| &snapshot.step)
    }

    /// Takes back the last step and returns it, `None` when there is none.
    pub fn undo(&mut self) -> Option<&Step> {
        let undone = self.past.pop()?;
        let staged = std::mem::replace(&mut self.staged, undone.staged);
        self.future.push(Snapshot {
            step: undone.step,
            staged,
        });
        self.next_redo()
    }

    /// Brings back the last step undone and returns it, `None` when there is none.
    pub fn redo(&mut self) -> Option<&Step> {
        let redone = self.future.pop()?;
        let staged = std::mem::replace(&mut self.staged, redone.staged);
        self.past.push(Snapshot {
            step: redone.step,
            staged,
        });
        self.next_undo()
    }

    /// Drops every edit and the history, after a commit or a discard.
    pub fn clear(&mut self) {
        self.staged.clear();
        self.past.clear();
        self.future.clear();
    }
}

impl Deref for ChangeSet {
    type Target = Staged;

    fn deref(&self) -> &Staged {
        &self.staged
    }
}
