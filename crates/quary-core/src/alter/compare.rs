//! What became of a commit the server did not confirm, and what is left of staged changes on a table
//! that is no longer as it was read.

use crate::changes::Standing;
use crate::changes::apply::{begin, roll_back, run};
use crate::driver::{Driver, Session};
use crate::error::DbError;
use crate::object::ObjectRef;
use crate::schema::{Check, ColumnInfo, ForeignKey, Index, Key, TableStructure};

use super::commit::{Connected, connected, is_busy, is_same, limit_waits, with_settings};
use super::{Alter, CommitError, IndexOn, NewIndex, TableEdits, ordered};

/// Why a staged change has nothing left to change on a table that was read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// Its column, key, check or index is gone.
    Gone,
    /// Its column goes by another name now, and another column has the old one.
    Taken,
    /// Its column goes by another name now.
    Renamed,
    /// It renames its column, which has that name already.
    Made,
    /// The key, check or index of that name is another than the one that was read.
    Replaced,
    /// The type of its column was changed, so converting the values again could change them twice.
    Converted,
    /// It uses a column that is gone, or whose name belongs to another now, or one that another staged
    /// change was to make or rename, which is lost too.
    Uses,
    /// The columns are others than were read, and nothing tells which of them is which.
    Untold,
}

/// What a look at the table gave.
enum Look {
    Seen {
        now: Box<TableStructure>,
        /// Whether nobody could change it meanwhile, a commit that is still on its way included.
        is_held: bool,
    },
    Busy,
}

/// Asks the server how the table of a commit it did not confirm stands now, in a transaction of its
/// own that is rolled back. It changes nothing. [`Standing::Mixed`] counts staged changes instead of
/// rows: those that do not show in the table, of those that would. A session that holds a transaction is
/// left as it is.
///
/// The table is held for it where the database can: a commit the server is still busy with holds a
/// lock that keeps this one out, and then the answer is [`Standing::Busy`]. Without that, a table
/// that is as it was read proves nothing. Where every statement is saved on its own a part of the commit
/// may be, so [`Standing::Changed`] then takes every staged change, and [`Standing::Unknown`] can be
/// followed by another answer. What a commit sets in the session is set here too, such as a limit for
/// waits, and put back.
pub fn compare(session: &mut dyn Session, driver: &dyn Driver, edits: &TableEdits) -> Result<Standing, DbError> {
    let server = connected(session, driver).map_err(|error| told(&error))?;
    let settings = server.dialect.structure_settings(&[]);
    let seen = with_settings(session, &settings, |session| {
        Ok(look_under_both_names(session, &server, edits))
    });
    Ok(match seen.map_err(|error| told(&error))?? {
        Look::Busy => Standing::Busy,
        Look::Seen { now, is_held } => standing(edits, &now, is_held, server.capabilities.transactional_ddl),
    })
}

/// Looks for the table under the name it has once it was renamed when there is none under the other.
fn look_under_both_names(session: &mut dyn Session, server: &Connected, edits: &TableEdits) -> Result<Look, DbError> {
    let renamed = edits.changes().iter().find_map(|change| match change {
        Alter::RenameTable(name) => Some(ObjectRef {
            name: name.clone(),
            ..edits.table().clone()
        }),
        _ => None,
    });
    match (look(session, server, edits.table(), edits.read()), renamed) {
        (Err(error), Some(renamed)) => look(session, server, &renamed, edits.read()).map_err(|_| error),
        (seen, _) => seen,
    }
}

fn look(
    session: &mut dyn Session,
    server: &Connected,
    table: &ObjectRef,
    read: &TableStructure,
) -> Result<Look, DbError> {
    begin(session).map_err(|error| told(&error.into()))?;
    let seen = hold_and_read(session, server, table, read);
    roll_back(session);
    match seen {
        Err(error) if is_busy(&error) => Ok(Look::Busy),
        seen => seen,
    }
}

fn hold_and_read(
    session: &mut dyn Session,
    server: &Connected,
    table: &ObjectRef,
    read: &TableStructure,
) -> Result<Look, DbError> {
    limit_waits(session, server.dialect).map_err(|error| told(&error))?;
    let hold = server.dialect.hold_structure(table, read);
    if let Some(hold) = &hold {
        run(session, hold, &mut |_| {})?;
    }
    Ok(Look::Seen {
        now: Box::new(session.table_structure(table)?),
        is_held: hold.is_some(),
    })
}

fn told(error: &CommitError) -> DbError {
    if let CommitError::NotPutBack { setting, value, .. } = error {
        return DbError::new(format!(
            "connect again, since {setting} could not be put back to {value}"
        ));
    }
    match error.server_error() {
        Some(error) => error.clone(),
        None => DbError::new(error.to_string()),
    }
}

/// `is_whole`: the commit was saved as a whole or not at all.
fn standing(edits: &TableEdits, now: &TableStructure, is_held: bool, is_whole: bool) -> Standing {
    if now.id != edits.read().id {
        return Standing::Unknown;
    }
    if is_same(now, edits.read()) {
        return if is_held && edits.would_show(is_whole) {
            Standing::AsRead
        } else {
            Standing::Unknown
        };
    }
    let see = |change: &Alter| {
        if is_whole {
            edits.shows(change, now)
        } else {
            edits.shows_done(change, now)
        }
    };
    let written = edits.changes().iter().filter(|change| edits.is_written(change));
    let seen: Vec<Option<bool>> = written.map(see).collect();
    let shown: Vec<bool> = seen.iter().copied().flatten().collect();
    let missing = shown.iter().filter(|shows| !**shows).count();
    match (shown.len(), missing) {
        (0, _) => Standing::Unknown,
        (known, 0) if !is_whole && known < seen.len() => Standing::Unknown,
        (_, 0) => Standing::Changed,
        (all, missing) => Standing::Mixed {
            as_read: missing as u64,
            rows: all as u64,
        },
    }
}

/// The one that goes by `handle`, as [`Key::handle`] tells it.
fn found_in<'a, T>(list: &'a [T], of: fn(&T) -> String, handle: &str) -> Option<&'a T> {
    list.iter().find(|item| of(item) == handle)
}

/// Whether what is added as `name` is there `now`, `None` when another had that name.
fn added<T>(read: &[T], now: &[T], of: fn(&T) -> String, name: &str) -> Option<bool> {
    let is_free = found_in(read, of, name).is_none();
    is_free.then(|| found_in(now, of, name).is_some())
}

fn dropped<T: PartialEq>(read: &[T], now: &[T], of: fn(&T) -> String, handle: &str, again: bool) -> Option<bool> {
    is_gone(found_in(read, of, handle)?, found_in(now, of, handle), again)
}

/// Whether what `was` there is dropped by `now`, `None` when that is another, or when one like it may
/// be added `again` in the same commit.
fn is_gone<T: PartialEq>(was: &T, now: Option<&T>, again: bool) -> Option<bool> {
    match now {
        None => Some(true),
        Some(now) => (!again && now == was).then_some(false),
    }
}

impl TableEdits {
    /// Whether committing them again does no harm on a table that is as it was read: either it would
    /// look different after them, or doing them twice comes to the same. A conversion between two
    /// types the server prints alike changes values and leaves no trace, and neither does a column that
    /// takes the place of its like where columns have no number, or two equal ones there that trade both their
    /// names and their places. Unless the commit `is_whole`, such a
    /// conversion can be done while the changes that would show are not.
    fn would_show(&self, is_whole: bool) -> bool {
        let is_unseen = |change: &Alter| match change {
            Alter::DropColumn(name) => {
                let is_numbered = self.read.column(name).is_some_and(|column| column.number.is_some());
                !is_numbered && (self.adds(name) || self.renames().any(|(_, to)| to == name))
            }
            Alter::OrderColumns(_) => {
                let is_numbered = self.read.columns.iter().all(|column| column.number.is_some());
                !is_numbered && self.renames().next().is_some()
            }
            _ => false,
        };
        if self.changes.iter().any(is_unseen) {
            return false;
        }
        let is_harmful = |change: &Alter| match change {
            Alter::SetType { using: Some(_), .. } => true,
            Alter::DropColumn(name) => self.adds(name),
            _ => false,
        };
        !self.changes.iter().any(is_harmful)
            || is_whole && self.changes.iter().any(|change| self.leaves_a_trace(change))
    }

    /// Whether the table cannot look as before once `change` is made with the others.
    fn leaves_a_trace(&self, change: &Alter) -> bool {
        let is_numbered = |name: &str| self.read.column(name).is_some_and(|column| column.number.is_some());
        match change {
            Alter::RenameColumn { column, .. } | Alter::SetNullable { column, .. } => !self.drops(column),
            Alter::DropColumn(name) => !self.adds(name) || is_numbered(name),
            Alter::AddColumn(new) => self.read.column(&new.name).is_none() || is_numbered(&new.name),
            Alter::OrderColumns(names) => self.moves(names),
            _ => false,
        }
    }

    /// Whether a commit writes `change`: those to a column that is dropped it leaves out, and an order in
    /// which the others stand already.
    fn is_written(&self, change: &Alter) -> bool {
        match change {
            Alter::DropColumn(_) => true,
            Alter::OrderColumns(names) => self.moves(names),
            _ => !change.column().is_some_and(|column| self.drops(column)),
        }
    }

    /// Whether `names` puts the columns that stay in another order than was read.
    fn moves(&self, names: &[String]) -> bool {
        let read = self.read.columns.iter().map(|column| column.name.as_str());
        !self
            .staying(names)
            .into_iter()
            .eq(read.filter(|name| !self.drops(name)))
    }

    /// The columns that were read and stay, in the order of `names`.
    fn staying<'a>(&'a self, names: &'a [String]) -> Vec<&'a str> {
        let mut staying = ordered(names, &self.read);
        staying.retain(|name| !self.drops(name));
        staying
    }

    /// [`shows`](TableEdits::shows) for a commit that may have stopped halfway: a new default can take a
    /// step that only drops the old one.
    fn shows_done(&self, change: &Alter, now: &TableStructure) -> Option<bool> {
        match change {
            Alter::SetDefault {
                column,
                default: Some(sql),
            } if self.found(column, now)??.default.is_none() => {
                (!sql.trim().eq_ignore_ascii_case("null")).then_some(false)
            }
            _ => self.shows(change, now),
        }
    }

    /// The column that was read as `name`, if `now` has it still. `None` when it was not read, or is
    /// dropped.
    fn found<'a>(&self, name: &str, now: &'a TableStructure) -> Option<Option<&'a ColumnInfo>> {
        let read = self.read.column(name).filter(|_| !self.drops(name))?;
        Some(match numbered(read, now) {
            Some(found) => found,
            None => now.column(self.name_after(name)),
        })
    }

    /// Whether `now` shows that `change` was made, `None` when it cannot tell: the change was not
    /// written, its name went to something else, or the server may have written it in other words.
    fn shows(&self, change: &Alter, now: &TableStructure) -> Option<bool> {
        let was = |name: &str| self.read.column(name);
        let column = |name: &str| self.found(name, now);
        match change {
            Alter::DropColumn(name) => {
                if let Some(found) = numbered(was(name)?, now) {
                    return Some(found.is_none());
                }
                let is_taken = self.adds(name) || self.renames().any(|(_, to)| to == name);
                (!is_taken).then(|| now.column(name).is_none())
            }
            Alter::AddColumn(new) => match now.column(&new.name) {
                None => Some(false),
                Some(found) if found.number.is_some() => {
                    let is_found = |read: &ColumnInfo| read.number == found.number;
                    Some(!self.read.columns.iter().any(is_found))
                }
                Some(_) => was(&new.name).is_none().then_some(true),
            },
            Alter::RenameColumn { column: from, name } => {
                let found = column(from)?;
                if was(from)?.number.is_some() {
                    return Some(found.is_some_and(|now| now.name == *name));
                }
                was(name).is_none().then(|| now.column(name).is_some())
            }
            Alter::SetNullable { column: name, nullable } => {
                column(name).map(|now| now.is_some_and(|now| now.nullable == *nullable))
            }
            Alter::SetComment { column: name, comment } => {
                let comment = comment.as_deref().filter(|text| !text.is_empty());
                column(name).map(|now| now.is_some_and(|now| now.comment.as_deref() == comment))
            }
            Alter::TableComment(comment) => {
                let comment = comment.as_deref().filter(|text| !text.is_empty());
                Some(now.comment.as_deref() == comment)
            }
            Alter::OrderColumns(names) => {
                let place = |name: &str| {
                    let found = &column(name)??.name;
                    now.columns.iter().position(|column| column.name == *found)
                };
                let places: Vec<usize> = self.staying(names).into_iter().map(place).collect::<Option<_>>()?;
                Some(places.is_sorted())
            }
            Alter::SetType { column: name, .. } => {
                let now = column(name)??;
                (now.type_name != was(name)?.type_name).then_some(true)
            }
            Alter::SetDefault { column: name, default } => {
                let now = column(name)??;
                match default {
                    None => Some(now.default.is_none()),
                    Some(_) => (now.default != was(name)?.default).then_some(true),
                }
            }
            _ => self.part_shows(change, now),
        }
    }

    /// [`shows`](TableEdits::shows) for the keys, checks and indexes. The server makes up a name where
    /// none was given, so such a one does not tell, and takes the name of one dropped with it when that
    /// is free.
    fn part_shows(&self, change: &Alter, now: &TableStructure) -> Option<bool> {
        let read = &self.read;
        let index: fn(&Index) -> String = |index| index.name.clone();
        let takes = |name: &str, given: &Option<String>| given.as_deref().is_none_or(|given| given == name);
        let is_replaced = |by: &dyn Fn(&Alter) -> bool| self.changes.iter().any(by);
        match change {
            Alter::AddPrimaryKey(_) => read.primary_key.is_none().then_some(now.primary_key.is_some()),
            Alter::AddUnique(new) => added(&read.unique_keys, &now.unique_keys, Key::handle, new.name.as_deref()?),
            Alter::AddForeignKey(new) => added(
                &read.foreign_keys,
                &now.foreign_keys,
                ForeignKey::handle,
                new.name.as_deref()?,
            ),
            Alter::AddCheck(new) => added(&read.checks, &now.checks, Check::handle, new.name.as_deref()?),
            Alter::AddIndex(new) => added(&read.indexes, &now.indexes, index, new.name.as_deref()?),
            Alter::DropPrimaryKey => {
                let again = is_replaced(&|change| matches!(change, Alter::AddPrimaryKey(_)));
                is_gone(read.primary_key.as_ref()?, now.primary_key.as_ref(), again)
            }
            Alter::DropUnique(name) => {
                let again = is_replaced(&|change| matches!(change, Alter::AddUnique(new) if takes(name, &new.name)));
                dropped(&read.unique_keys, &now.unique_keys, Key::handle, name, again)
            }
            Alter::DropForeignKey(name) => {
                let again =
                    is_replaced(&|change| matches!(change, Alter::AddForeignKey(new) if takes(name, &new.name)));
                dropped(&read.foreign_keys, &now.foreign_keys, ForeignKey::handle, name, again)
            }
            Alter::DropCheck(name) => {
                let again = is_replaced(&|change| matches!(change, Alter::AddCheck(new) if takes(name, &new.name)));
                dropped(&read.checks, &now.checks, Check::handle, name, again)
            }
            Alter::DropIndex(name) => {
                let again = is_replaced(&|change| matches!(change, Alter::AddIndex(new) if takes(name, &new.name)));
                dropped(&read.indexes, &now.indexes, index, name, again)
            }
            _ => None,
        }
    }

    /// What the column called `name` when it was read is called after the commit.
    fn name_after<'a>(&'a self, name: &'a str) -> &'a str {
        self.renames()
            .find(|(from, _)| *from == name)
            .map_or(name, |(_, to)| to)
    }

    fn renames(&self) -> impl Iterator<Item = (&str, &str)> {
        self.changes.iter().filter_map(move |change| match change {
            Alter::RenameColumn { column, name } if !self.drops(column) => Some((column.as_str(), name.as_str())),
            _ => None,
        })
    }

    fn drops(&self, column: &str) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change, Alter::DropColumn(name) if name == column))
    }

    fn adds(&self, column: &str) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change, Alter::AddColumn(new) if new.name == column))
    }

    /// The same changes on the table as it is `now`, and those that have nothing left to change, with
    /// why. A change to a column stays with that column and never goes to another that took its name.
    /// Where columns have no number, any difference in them takes the changes to columns along. A change
    /// `now` has already is in neither.
    pub fn onto(&self, now: TableStructure) -> (TableEdits, Vec<(Alter, Lost)>) {
        let mut edits = TableEdits::new(self.table.clone(), now);
        edits.given = self.given;
        let mut lost = Vec::new();
        for ((change, id), why) in self.changes.iter().zip(&self.ids).zip(self.all_lost(&edits.read)) {
            match why {
                None => edits.put(change.clone(), *id),
                Some(why) => lost.push((change.clone(), why)),
            }
        }
        (edits, lost)
    }

    /// For each change why it is lost on `now`, when it is. One that goes takes along what uses the name
    /// it was to give a column: that may be the name of another by now.
    fn all_lost(&self, now: &TableStructure) -> Vec<Option<Lost>> {
        let mut lost: Vec<Option<Lost>> = self.changes.iter().map(|change| self.lost(change, now)).collect();
        loop {
            let names: Vec<&str> = self
                .changes
                .iter()
                .zip(&lost)
                .filter(|(_, why)| why.is_some_and(|why| why != Lost::Made))
                .filter_map(|(change, _)| match change {
                    Alter::RenameColumn { name, .. } => Some(name.as_str()),
                    Alter::AddColumn(new) => Some(new.name.as_str()),
                    _ => None,
                })
                .collect();
            let mut is_done = true;
            for (change, why) in self.changes.iter().zip(&mut lost) {
                if why.is_none() && self.uses(change, &names) {
                    *why = Some(Lost::Uses);
                    is_done = false;
                }
            }
            if is_done {
                return lost;
            }
        }
    }

    /// Whether `change` uses one of `names`, which columns were to have after the commit. Typed SQL can
    /// use any.
    fn uses(&self, change: &Alter, names: &[&str]) -> bool {
        let is_one = |name: &String| names.contains(&name.as_str());
        !names.is_empty()
            && match change {
                Alter::SetType { using: Some(_), .. } | Alter::AddCheck(_) => true,
                Alter::AddColumn(new) => new.generated.is_some() || new.fill.is_some(),
                Alter::AddPrimaryKey(key) | Alter::AddUnique(key) => key.columns.iter().any(is_one),
                Alter::AddForeignKey(foreign) => {
                    let is_own = foreign.referenced_table == self.table;
                    foreign.columns.iter().any(is_one) || is_own && foreign.referenced_columns.iter().any(is_one)
                }
                Alter::AddIndex(index) => has_sql(index) || named(index).any(is_one),
                _ => false,
            }
    }

    fn lost(&self, change: &Alter, now: &TableStructure) -> Option<Lost> {
        match change {
            Alter::RenameColumn { column, name } if self.is_now(column, name, now) => Some(Lost::Made),
            Alter::DropColumn(column)
            | Alter::RenameColumn { column, .. }
            | Alter::SetDefault { column, .. }
            | Alter::SetNullable { column, .. }
            | Alter::SetComment { column, .. } => self.lost_column(column, now),
            Alter::SetType {
                column,
                type_name,
                using,
            } => self.lost_column(column, now).or_else(|| {
                let (was, is) = (self.read.column(column)?, now.column(column)?);
                let is_made = using.is_none() && is.type_name == *type_name;
                if was.type_name != is.type_name && !is_made {
                    Some(Lost::Converted)
                } else {
                    using.as_ref().and_then(|_| self.lost_in_sql(now))
                }
            }),
            Alter::DropPrimaryKey => self.replaced(now, |table| table.primary_key.clone()),
            Alter::DropUnique(name) => {
                self.replaced(now, |table| found_in(&table.unique_keys, Key::handle, name).cloned())
            }
            Alter::DropForeignKey(name) => self.replaced(now, |table| {
                found_in(&table.foreign_keys, ForeignKey::handle, name).cloned()
            }),
            Alter::DropCheck(name) => self.replaced(now, |table| found_in(&table.checks, Check::handle, name).cloned()),
            Alter::DropIndex(name) => self.replaced(now, |table| {
                let index = table.indexes.iter().find(|index| index.name == *name)?;
                Some(Index {
                    valid: true,
                    ..index.clone()
                })
            }),
            Alter::AddPrimaryKey(key) | Alter::AddUnique(key) => self.lost_in_names(&key.columns, now),
            Alter::AddForeignKey(foreign) => {
                let is_own = foreign.referenced_table == self.table;
                let referenced = foreign.referenced_columns.iter().filter(|_| is_own);
                self.lost_in_names(foreign.columns.iter().chain(referenced), now)
            }
            Alter::AddCheck(_) => self.lost_in_sql(now),
            Alter::AddIndex(index) => self
                .lost_in_names(named(index), now)
                .or_else(|| has_sql(index).then(|| self.lost_in_sql(now)).flatten()),
            Alter::AddColumn(new) if new.generated.is_some() || new.fill.is_some() => self.lost_in_sql(now),
            Alter::OrderColumns(names) => names.iter().find_map(|name| self.lost_column(name, now)),
            Alter::AddColumn(_) | Alter::RenameTable(_) | Alter::TableComment(_) => None,
        }
    }

    /// Whether the column that was read as `column` is called `name` now.
    fn is_now(&self, column: &str, name: &str, now: &TableStructure) -> bool {
        let read = self.read.column(column).filter(|_| now.id == self.read.id);
        let found = read.and_then(|read| numbered(read, now)).flatten();
        found.is_some_and(|found| found.name == name)
    }

    /// Why the drop of what `find` gives cannot be made on `now`: it is gone, or another by that name.
    fn replaced<T: PartialEq>(
        &self,
        now: &TableStructure,
        find: impl Fn(&TableStructure) -> Option<T>,
    ) -> Option<Lost> {
        if now.id != self.read.id {
            return Some(Lost::Untold);
        }
        match find(now) {
            None => Some(Lost::Gone),
            found => (find(&self.read) != found).then_some(Lost::Replaced),
        }
    }

    /// Why a change to the column that was read as `name` cannot be made on `now`.
    fn lost_column(&self, name: &str, now: &TableStructure) -> Option<Lost> {
        let read = self.read.column(name)?;
        if now.id != self.read.id {
            return Some(Lost::Untold);
        }
        match now.column(name) {
            Some(found) => match read.is_same_column(found) {
                Some(true) => None,
                Some(false) => Some(Lost::Taken),
                None => (now.columns != self.read.columns).then_some(Lost::Untold),
            },
            None if matches!(numbered(read, now), Some(Some(_))) => Some(Lost::Renamed),
            None => Some(Lost::Gone),
        }
    }

    /// The same for a key or an index on `names`, which are those the columns have after the commit.
    fn lost_in_names<'a>(&self, names: impl IntoIterator<Item = &'a String>, now: &TableStructure) -> Option<Lost> {
        names.into_iter().find_map(|name| {
            let renamed = self.renames().find(|(_, to)| to == name).map(|(from, _)| from);
            let is_of_new = renamed.is_none() && self.adds(name);
            if renamed.is_some_and(|from| self.is_now(from, name, now)) {
                return None;
            }
            let read = renamed.unwrap_or(name);
            let lost = self.lost_column(read, now).filter(|_| !is_of_new)?;
            Some(match lost {
                Lost::Untold => Lost::Untold,
                _ => Lost::Uses,
            })
        })
    }

    /// The same for typed SQL, which can use any column: as soon as one of their names belongs to
    /// another column, it may mean the wrong one.
    fn lost_in_sql(&self, now: &TableStructure) -> Option<Lost> {
        let lost = |column: &ColumnInfo| self.lost_column(&column.name, now);
        self.read.columns.iter().filter_map(lost).find_map(|lost| match lost {
            Lost::Taken => Some(Lost::Uses),
            Lost::Untold => Some(Lost::Untold),
            _ => None,
        })
    }
}

/// The columns `index` names, those its SQL uses left out.
fn named(index: &NewIndex) -> impl Iterator<Item = &String> {
    index.parts.iter().filter_map(|part| match &part.on {
        IndexOn::Column(name) => Some(name),
        IndexOn::Expression(_) => None,
    })
}

fn has_sql(index: &NewIndex) -> bool {
    let is_sql = |on: &IndexOn| matches!(on, IndexOn::Expression(_));
    index.predicate.is_some() || index.parts.iter().any(|part| is_sql(&part.on))
}

/// The column of `now` that has the number of `read`, or `None` when they have none to go by.
fn numbered<'a>(read: &ColumnInfo, now: &'a TableStructure) -> Option<Option<&'a ColumnInfo>> {
    read.number?;
    Some(now.columns.iter().find(|column| column.number == read.number))
}
