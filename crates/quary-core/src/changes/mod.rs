//! The edits staged on one table and the SQL they become.
//!
//! A [`ChangeSet`] records changed cells, inserted rows and deleted rows without touching the
//! server. It keeps every edited row's values as they were read, so a cell set back to its value is
//! no change, and the history of its steps, for undo and redo. [`Staged`], which it dereferences to,
//! answers what the grid paints and writes the statements ([`Staged::to_statements`]); [`apply`]
//! runs them in one transaction. Changes to the table's structure are kept apart from it, in
//! [`alter`](crate::alter).
//!
//! # Someone else's changes
//!
//! An `UPDATE` finds its row by the [identity](crate::query::identity) and also requires every
//! column it writes to hold the value it had when it was first edited. A `DELETE` requires every
//! column that was read to be unchanged, but for a key that only changed its spelling, which the
//! identity finds. A row someone else changed or deleted is then not touched, and [`apply`] rolls
//! everything back when a statement did not touch exactly one row.
//!
//! # Order
//!
//! Deletes come first, then updates, then inserts, so a key or unique value a row gives up is free
//! for the next. Each kind keeps the order it was staged in, updates that change their key come after
//! those that do not, and then:
//!
//! - a deleted row comes before the deleted row of the same table it references;
//! - a row moved from a deleted row of the same table to another comes before that deleted row, unless
//!   a delete can spread: when a foreign key of the table to itself, or of another table to it,
//!   deletes or changes the rows that reference a deleted one;
//! - a row that gives up a unique value comes before the one that takes it, as when a list of
//!   positions moves up by one.
//!
//! Where deletes spread, one that ran after an update could take the updated row along or clear its new
//! reference, and every statement would still report one row. Deletes then all come first, so moving a
//! row and deleting the one it referenced fails and is rolled back: the update misses its row, or the
//! server refuses the delete. The move has to be committed first. What a trigger does to other rows
//! is not known here, nor is a key that changes by way of another table.
//!
//! All this follows the foreign keys of the [`TableStructure`] the change set was made with. [`commit`]
//! reads it again first, since a key may have been altered after the table was opened, and sends
//! nothing when it differs.
//!
//! What has no such order is written as well as it can be, and the server decides:
//!
//! - rows that trade unique values are refused unless the constraint is deferred. Quary does not
//!   park a value in between: a trigger would see it, and `ON UPDATE CASCADE` would carry it to
//!   other tables;
//! - deleted rows that reference each other are refused, or under `ON DELETE SET NULL` the second one
//!   counts as changed;
//! - a row cannot start to reference one the same commit inserts, unless the constraint is deferred;
//! - a row that starts to reference one whose key the same commit changes follows that change as the
//!   foreign key says. Under `ON UPDATE CASCADE` it then holds the new key, also when another row
//!   takes the old one. Under `SET NULL` and `SET DEFAULT` the server would drop the new reference, so
//!   any changed key together with any new reference is refused with
//!   [`ChangeError::ReferenceCleared`], also within one row. Where one column is part of both, such as
//!   `tenant` in `(tenant, parent)` referencing `(tenant, id)`, changing it is both by itself: clear
//!   `parent` and commit that first, then change the key, then set `parent` again. A key that an
//!   inheriting table holds over columns this table does not have is judged by the others, so it can
//!   refuse a commit that would have lost nothing.
//!
//! # Changed keys
//!
//! Once a statement changed a key, a later one could find the renamed row under the key of a row that
//! is gone by then. A row that takes the key of another staged row therefore comes after it, or is
//! refused with [`ChangeError::KeysTraded`]. That compares text, and only the server knows that `02`
//! is `2` or what an expression gives, so every update after the first one that changes a key
//! requires all columns that were read to be unchanged. Columns that reference the same table are left
//! out when the server changes them along with a renamed or deleted row (`CASCADE` on update, `SET NULL`
//! and `SET DEFAULT` on either), since an earlier statement may have done that, and so are generated
//! ones. What remains is a renamed row that equals the missing one in every column checked.

pub(crate) mod apply;
mod blame;
mod clash;
mod commit;
mod error;
mod order;
mod read;
mod rows;
mod spread;
mod staged;
mod statements;
mod table;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::ops::Deref;

use crate::object::ObjectRef;
use crate::query::RowIdentity;
use crate::schema::TableStructure;

use staged::Touched;

pub use apply::{ApplyError, apply, commit_open};
pub use clash::{Clash, read_again};
pub use commit::{Check, Checks, Commit, CommitError, Standing, altered, commit, compare};
pub use error::ChangeError;
pub use read::{ReadColumns, ReadRow};
pub use rows::{AnyRow, CopyPlan};
pub use spread::Spread;
pub use staged::{Counts, InsertId, NewValue, Place, RowRef, RowState, Staged};
pub use statements::{Change, Statement, script};

/// The most steps the undo history keeps.
const MAX_STEPS: usize = 1_000;

/// The most rows the steps of the undo history hold together, unless the last step alone is larger.
const MAX_ROWS: usize = 1_000_000;

/// The staged edits of one table, with their undo history.
#[derive(Clone, Debug)]
pub struct ChangeSet {
    staged: Staged,
    past: VecDeque<Snapshot>,
    future: Vec<Snapshot>,
}

/// One entry of the undo history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// What the menu calls it: `Edit of "total"`, `Delete 3 Rows`.
    pub name: String,
    /// The first cell or row the step changed.
    pub place: Option<Place>,
    /// How many rows it changed.
    pub rows: usize,
    /// Whether `place` is a cell and nothing else was changed.
    pub is_one_cell: bool,
}

/// A step and the rows it touched, as they are on its other side.
#[derive(Clone, Debug)]
struct Snapshot {
    step: Step,
    touched: Touched,
}

impl ChangeSet {
    /// No edits yet on `table`, whose rows are addressed by `identity`. When that is a place a new row
    /// can take unnoticed ([`RowLocator::stays`](crate::dialect::RowLocator::stays)), this is
    /// [`ChangeSet::checking_whole_rows`].
    pub fn new(table: ObjectRef, structure: &TableStructure, identity: RowIdentity) -> ChangeSet {
        let reused = matches!(&identity, RowIdentity::Locator { place, .. } if place.stays);
        ChangeSet::of(Staged::new(table, structure, identity, reused))
    }

    /// [`ChangeSet::new`], but an update requires every column that was read to be unchanged, not
    /// only the ones it writes. The result of a query on a table without a key needs it; see
    /// [`query::identity`](crate::query::identity).
    pub fn checking_whole_rows(table: ObjectRef, structure: &TableStructure, identity: RowIdentity) -> ChangeSet {
        ChangeSet::of(Staged::new(table, structure, identity, true))
    }

    fn of(staged: Staged) -> ChangeSet {
        ChangeSet {
            staged,
            past: VecDeque::new(),
            future: Vec::new(),
        }
    }

    /// Makes the edits `edit` stages one entry of the undo history, called `name`. When it fails,
    /// none of them are staged; when they change nothing, no entry is added. The oldest entries go
    /// once there are too many.
    pub fn step<T>(
        &mut self,
        name: impl Into<String>,
        edit: impl FnOnce(&mut Staged) -> Result<T, ChangeError>,
    ) -> Result<T, ChangeError> {
        self.staged.begin_step();
        let edited = edit(&mut self.staged);
        if edited.is_err() {
            self.staged.abandon_step();
            return edited;
        }
        if let Some(touched) = self.staged.end_step() {
            self.past.push_back(Snapshot {
                step: Step {
                    name: name.into(),
                    place: touched.place.clone(),
                    rows: touched.len(),
                    is_one_cell: touched.places == 1
                        && touched.place.as_ref().is_some_and(|place| place.column.is_some()),
                },
                touched,
            });
            self.future.clear();
            self.forget_oldest(MAX_STEPS, MAX_ROWS);
        }
        edited
    }

    fn forget_oldest(&mut self, steps: usize, rows: usize) {
        let mut held: usize = self.past.iter().map(|snapshot| snapshot.touched.len()).sum();
        while self.past.len() > 1 && (self.past.len() > steps || held > rows) {
            if let Some(oldest) = self.past.pop_front() {
                held -= oldest.touched.len();
            }
        }
    }

    /// The step [`undo`](ChangeSet::undo) takes back next.
    pub fn next_undo(&self) -> Option<&Step> {
        self.past.back().map(|snapshot| &snapshot.step)
    }

    /// The step [`redo`](ChangeSet::redo) brings back next.
    pub fn next_redo(&self) -> Option<&Step> {
        self.future.last().map(|snapshot| &snapshot.step)
    }

    /// Whether [`undo`](ChangeSet::undo) changes `row` next.
    pub fn undo_changes(&self, row: &RowRef) -> bool {
        self.past.back().is_some_and(|snapshot| snapshot.touched.has(row))
    }

    /// Whether [`redo`](ChangeSet::redo) changes `row` next.
    pub fn redo_changes(&self, row: &RowRef) -> bool {
        self.future.last().is_some_and(|snapshot| snapshot.touched.has(row))
    }

    /// Takes back the last step and returns it, `None` when there is none.
    pub fn undo(&mut self) -> Option<&Step> {
        let Snapshot { step, touched } = self.past.pop_back()?;
        let touched = self.staged.swap(touched);
        self.future.push(Snapshot { step, touched });
        self.next_redo()
    }

    /// Brings back the last step undone and returns it, `None` when there is none.
    pub fn redo(&mut self) -> Option<&Step> {
        let Snapshot { step, touched } = self.future.pop()?;
        let touched = self.staged.swap(touched);
        self.past.push_back(Snapshot { step, touched });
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
