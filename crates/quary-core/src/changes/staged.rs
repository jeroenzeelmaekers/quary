//! What is staged at one moment: the edited, deleted and inserted rows.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::dialect::bool_value;
use crate::grid::Value;
use crate::object::ObjectRef;
use crate::query::page::query_columns;
use crate::query::raw;
use crate::query::{QueryColumn, QueryError, RowIdentity, RowKey};
use crate::schema::{ColumnInfo, Identity, ReferentialAction, TableStructure};
use crate::type_class::TypeClass;

use super::ChangeError;
use super::read::{Held, ReadRow};

/// The most characters of a key value a message about its row shows.
const NAMED_CHARS: usize = 40;

/// What a cell is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewValue {
    /// Text given to the server unaltered, which reads it as the column's type and rounds or cuts it
    /// to the column as it always does. Empty text is a value.
    Value(Box<str>),
    Null,
    /// The column's default, which is `NULL` when it has none.
    Default,
    /// An SQL expression, such as `now()`.
    Expr(Box<str>),
}

impl NewValue {
    pub fn value(text: impl Into<Box<str>>) -> NewValue {
        NewValue::Value(text.into())
    }

    pub fn expr(sql: impl Into<Box<str>>) -> NewValue {
        NewValue::Expr(sql.into())
    }

    pub(super) fn is(&self, read: Option<&str>, class: TypeClass) -> bool {
        match (self, read) {
            (NewValue::Null, None) => true,
            (NewValue::Value(new), Some(read)) => {
                **new == *read
                    || (class == TypeClass::Bool && bool_value(new).is_some() && bool_value(new) == bool_value(read))
            }
            _ => false,
        }
    }

    fn check(&self, column: &str) -> Result<(), ChangeError> {
        match self {
            NewValue::Value(text) if text.contains('\0') => Err(QueryError::NulInValue {
                column: column.to_owned(),
            }
            .into()),
            NewValue::Expr(sql) => match raw::contained(sql) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(ChangeError::EmptyExpression(column.to_owned())),
                Err(error) => Err(ChangeError::Expression {
                    column: column.to_owned(),
                    error,
                }),
            },
            NewValue::Value(_) | NewValue::Null | NewValue::Default => Ok(()),
        }
    }
}

/// A new row. An id is never given to another row of the same change set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InsertId(u64);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowRef {
    /// A row of the table.
    Read(RowKey),
    /// A row staged to be inserted.
    Inserted(InsertId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowState {
    #[default]
    Unchanged,
    Modified,
    Inserted,
    /// Staged to be deleted, whether or not its cells were edited before.
    Deleted,
}

/// A row, or one cell of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub row: RowRef,
    pub column: Option<String>,
}

/// How many rows are staged. A row both edited and deleted counts as deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub updated: usize,
    pub inserted: usize,
    pub deleted: usize,
}

impl Counts {
    pub fn total(self) -> usize {
        self.updated + self.inserted + self.deleted
    }
}

/// The edits staged at one moment. A [`ChangeSet`](super::ChangeSet) hands it out to change in
/// [`step`](super::ChangeSet::step).
#[derive(Clone, Debug)]
pub struct Staged {
    pub(super) table: Arc<Table>,
    pub(super) rows: HashMap<Arc<RowKey>, Arc<Edited>>,
    pub(super) inserted: BTreeMap<InsertId, Arc<Inserted>>,
    /// How many of `rows` are deleted.
    deleted: usize,
    next: u64,
    touched: Touched,
}

/// The rows a step touched, each as it was before, `None` when it had nothing staged.
#[derive(Clone, Debug, Default)]
pub(super) struct Touched {
    rows: HashMap<Arc<RowKey>, Option<Arc<Edited>>>,
    inserted: BTreeMap<InsertId, Option<Arc<Inserted>>>,
    pub(super) place: Option<Place>,
}

impl Touched {
    pub(super) fn len(&self) -> usize {
        self.rows.len() + self.inserted.len()
    }
}

/// What the statements need to know of the table. Columns are named by their index in it.
#[derive(Debug)]
pub(super) struct Table {
    pub(super) object: ObjectRef,
    pub(super) identity: RowIdentity,
    pub(super) columns: Vec<QueryColumn>,
    positions: HashMap<String, usize>,
    refused: Vec<Option<Refused>>,
    /// The columns of the identity, empty when rows are addressed by their place.
    pub(super) key: Vec<usize>,
    /// The columns of each primary key, unique key and unique index, the identity's included.
    pub(super) unique: Vec<Vec<usize>>,
    pub(super) self_references: Vec<SelfReference>,
    /// Whether deleting a row can delete or change others of the table, through a reference of its
    /// own or through another table.
    pub(super) deletes_spread: bool,
    pub(super) checks_whole_rows: bool,
}

#[derive(Clone, Copy, Debug)]
enum Refused {
    Generated,
    AlwaysIdentity,
}

/// A foreign key of the table that can point at its own rows.
#[derive(Debug)]
pub(super) struct SelfReference {
    /// Those of its columns the table has.
    pub(super) columns: Vec<usize>,
    /// Those of the referenced columns the table has.
    pub(super) referenced: Vec<usize>,
    /// Whether the table has every column of both. A key an inheriting table holds can name columns
    /// of its own, and then values do not tell which row references which.
    pub(super) is_complete: bool,
    /// Whether the server changes `columns` when a referenced row is changed or deleted.
    follows: bool,
    /// Whether the server gives `columns` up when a referenced key changes.
    pub(super) clears: bool,
}

/// A row of the table with staged edits.
#[derive(Clone, Debug)]
pub(super) struct Edited {
    /// Its place in the order the rows were first edited in.
    pub(super) staged_at: u64,
    /// The values it was last read with.
    pub(super) read: Held,
    /// Shared with the history, so a step copies none of the texts.
    pub(super) edits: BTreeMap<usize, Arc<Edit>>,
    pub(super) deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edit {
    pub(super) new: NewValue,
    /// The value the cell had when it was first edited, which the update requires it to have still.
    pub(super) was: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Inserted {
    /// Without the columns left at their default.
    pub(super) values: BTreeMap<usize, NewValue>,
}

static DEFAULT: NewValue = NewValue::Default;

impl Table {
    fn new(object: ObjectRef, structure: &TableStructure, identity: RowIdentity, checks_whole_rows: bool) -> Table {
        let columns = query_columns(structure);
        let by_name: HashMap<String, usize> = columns
            .iter()
            .enumerate()
            .map(|(at, column)| (column.name.clone(), at))
            .collect();
        let position = |name: &String| by_name.get(name).copied();
        let positions = |names: &[String]| -> Option<Vec<usize>> {
            let found: Option<Vec<usize>> = names.iter().map(position).collect();
            found.filter(|found| !found.is_empty())
        };
        let key = match &identity {
            RowIdentity::Key(key) => key
                .iter()
                .map(|column| position(&column.name))
                .collect::<Option<Vec<usize>>>()
                .unwrap_or_default(),
            RowIdentity::Locator(_) => Vec::new(),
        };
        let keys = structure.primary_key.iter().chain(&structure.unique_keys);
        let indexes = structure.indexes.iter().filter(|index| index.unique);
        let mut unique: Vec<Vec<usize>> = Vec::new();
        let listed = keys
            .map(|key| &key.columns)
            .chain(indexes.map(|index| &index.columns))
            .filter_map(|names| positions(names));
        for columns in listed.chain(Some(key.clone()).filter(|key| !key.is_empty())) {
            if !unique.contains(&columns) {
                unique.push(columns);
            }
        }
        let own = structure.foreign_keys.iter().filter(|foreign| {
            foreign.referenced_table == object
                || structure.partition_of.contains(&foreign.referenced_table)
                || structure.referenced_by.contains(foreign)
        });
        let parts: HashSet<&ObjectRef> = structure.parts.iter().collect();
        let of_parts = structure
            .referenced_by
            .iter()
            .filter(|foreign| parts.contains(&foreign.table));
        let to_itself = own.chain(of_parts);
        let deletes_spread = to_itself
            .clone()
            .chain(&structure.referenced_by)
            .any(|foreign| acts(foreign.on_delete));
        let known = |names: &[String]| -> Vec<usize> { names.iter().filter_map(position).collect() };
        let self_references = to_itself
            .map(|foreign| SelfReference {
                columns: known(&foreign.columns),
                referenced: known(&foreign.referenced_columns),
                is_complete: positions(&foreign.columns).is_some() && positions(&foreign.referenced_columns).is_some(),
                follows: acts(foreign.on_update) || clears(foreign.on_delete),
                clears: clears(foreign.on_update),
            })
            .collect();
        Table {
            refused: structure.columns.iter().map(refused).collect(),
            object,
            identity,
            columns,
            positions: by_name,
            key,
            unique,
            self_references,
            deletes_spread,
            checks_whole_rows,
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.positions.get(name).copied()
    }

    fn known(&self, name: &str) -> Result<usize, ChangeError> {
        self.position(name)
            .ok_or_else(|| QueryError::UnknownColumn(name.to_owned()).into())
    }

    fn writable(&self, name: &str) -> Result<usize, ChangeError> {
        let at = self.known(name)?;
        match self.refused.get(at).copied().flatten() {
            Some(Refused::Generated) => Err(ChangeError::Generated(name.to_owned())),
            Some(Refused::AlwaysIdentity) => Err(ChangeError::AlwaysIdentity(name.to_owned())),
            None => Ok(at),
        }
    }

    /// Whether a value of the column that is not what was read shows that a row is another one. The
    /// server may have changed a column that references the same table, and what is generated from
    /// it, for an earlier statement of the commit.
    pub(super) fn tells_rows_apart(&self, at: usize) -> bool {
        let follows = |reference: &SelfReference| reference.follows && reference.columns.contains(&at);
        let generated = matches!(self.refused.get(at), Some(Some(Refused::Generated)));
        !generated && !self.key.contains(&at) && !self.self_references.iter().any(follows)
    }
}

/// Whether the server changes or deletes the referencing rows, rather than refuse the statement.
fn acts(action: ReferentialAction) -> bool {
    !matches!(action, ReferentialAction::NoAction | ReferentialAction::Restrict)
}

fn clears(action: ReferentialAction) -> bool {
    matches!(action, ReferentialAction::SetNull | ReferentialAction::SetDefault)
}

fn refused(column: &ColumnInfo) -> Option<Refused> {
    if column.generated.is_some() {
        Some(Refused::Generated)
    } else if column.identity == Some(Identity::Always) {
        Some(Refused::AlwaysIdentity)
    } else {
        None
    }
}

impl Edited {
    /// The value a column was read with: when it was first edited, else the last time.
    pub(super) fn held(&self, at: usize) -> Option<&Value> {
        match self.edits.get(&at) {
            Some(edit) => Some(&edit.was),
            None => self.read.get(at),
        }
    }

    /// Whether the row is updated in any of `columns`.
    pub(super) fn writes(&self, columns: &[usize]) -> bool {
        !self.deleted && columns.iter().any(|at| self.edits.contains_key(at))
    }

    /// Whether the row is updated to reference another through `columns`, which it does not when one
    /// of them is `NULL`.
    pub(super) fn references_anew(&self, columns: &[usize]) -> bool {
        self.writes(columns)
            && columns.iter().all(|at| match self.edits.get(at) {
                Some(edit) => edit.new != NewValue::Null,
                None => self.read.get(*at) != Some(&None),
            })
    }

    fn has_same_changes(&self, other: &Edited) -> bool {
        self.deleted == other.deleted && self.edits == other.edits && self.read.is_same(&other.read)
    }
}

impl Staged {
    pub(super) fn new(
        table: ObjectRef,
        structure: &TableStructure,
        identity: RowIdentity,
        checks_whole_rows: bool,
    ) -> Staged {
        Staged {
            table: Arc::new(Table::new(table, structure, identity, checks_whole_rows)),
            rows: HashMap::new(),
            inserted: BTreeMap::new(),
            deleted: 0,
            next: 0,
            touched: Touched::default(),
        }
    }

    /// Sets a cell of a row of the table. A cell set to the value `row` holds is no change. Any
    /// other is checked against the value the cell had when it was first edited, even when the row
    /// was read again since.
    pub fn update(&mut self, row: &ReadRow, column: &str, new: NewValue) -> Result<(), ChangeError> {
        let at = self.table.writable(column)?;
        new.check(column)?;
        let staged = self.rows.get(&*row.key);
        if staged.is_some_and(|staged| staged.deleted) {
            return Err(ChangeError::RowDeleted);
        }
        let edit = staged.and_then(|staged| staged.edits.get(&at));
        let Some(read) = row.read.get(at).or(edit.map(|edit| &edit.was)) else {
            return Err(ChangeError::NotRead(column.to_owned()));
        };
        let unchanged = new.is(read.as_deref(), self.table.columns[at].class);
        let already = match edit {
            Some(edit) => !unchanged && edit.new == new,
            None => unchanged,
        };
        if already {
            return Ok(());
        }
        let was = edit.map_or(read, |edit| &edit.was).clone();
        self.touch(&row.key);
        self.touched_at(|| (RowRef::Read(RowKey::clone(&row.key)), Some(column.to_owned())));
        let next = &mut self.next;
        let staged = self.rows.entry(row.key.clone()).or_insert_with(|| {
            *next += 1;
            Arc::new(Edited {
                staged_at: *next,
                read: row.read.clone(),
                edits: BTreeMap::new(),
                deleted: false,
            })
        });
        let staged = Arc::make_mut(staged);
        staged.read = row.read.clone();
        if unchanged {
            staged.edits.remove(&at);
            if staged.edits.is_empty() {
                self.rows.remove(&*row.key);
            }
        } else {
            staged.edits.insert(at, Arc::new(Edit { new, was }));
        }
        Ok(())
    }

    /// Stages a new row after the ones already staged. A column that is not given gets its default.
    pub fn insert<'a>(
        &mut self,
        values: impl IntoIterator<Item = (&'a str, NewValue)>,
    ) -> Result<InsertId, ChangeError> {
        let mut row = Inserted::default();
        for (column, new) in values {
            match self.settable(column, &new)? {
                (at, true) => row.values.remove(&at),
                (at, false) => row.values.insert(at, new),
            };
        }
        self.next += 1;
        let id = InsertId(self.next);
        self.touched.inserted.insert(id, None);
        self.touched_at(|| (RowRef::Inserted(id), None));
        self.inserted.insert(id, Arc::new(row));
        Ok(id)
    }

    /// Sets a cell of a new row.
    pub fn update_inserted(&mut self, id: InsertId, column: &str, new: NewValue) -> Result<(), ChangeError> {
        let (at, to_default) = self.settable(column, &new)?;
        let row = self.inserted.get(&id).ok_or(ChangeError::NoSuchInsert)?;
        if *row.values.get(&at).unwrap_or(&DEFAULT) == new {
            return Ok(());
        }
        self.touched.inserted.entry(id).or_insert_with(|| Some(row.clone()));
        self.touched_at(|| (RowRef::Inserted(id), Some(column.to_owned())));
        if let Some(row) = self.inserted.get_mut(&id) {
            let row = Arc::make_mut(row);
            if to_default {
                row.values.remove(&at);
            } else {
                row.values.insert(at, new);
            }
        }
        Ok(())
    }

    /// Stages the deletion of a row of the table, which requires each value `row` holds to be
    /// unchanged. Edits of its cells are kept for [`restore`](Staged::restore) but not written.
    pub fn delete(&mut self, row: &ReadRow) {
        let staged = match self.rows.get(&*row.key) {
            Some(staged) if staged.deleted => return,
            Some(staged) => Edited {
                read: row.read.clone(),
                deleted: true,
                ..Edited::clone(staged)
            },
            None => {
                self.next += 1;
                Edited {
                    staged_at: self.next,
                    read: row.read.clone(),
                    edits: BTreeMap::new(),
                    deleted: true,
                }
            }
        };
        self.change(&row.key, Some(staged));
    }

    /// Removes a new row.
    pub fn remove_inserted(&mut self, id: InsertId) -> Result<(), ChangeError> {
        let row = self.inserted.remove(&id).ok_or(ChangeError::NoSuchInsert)?;
        self.touched.inserted.entry(id).or_insert(Some(row));
        self.touched_at(|| (RowRef::Inserted(id), None));
        Ok(())
    }

    /// Takes back the deletion of a row, whose edited cells are staged again.
    pub fn restore(&mut self, key: &RowKey) {
        let Some((key, staged)) = self.rows.get_key_value(key).filter(|(_, staged)| staged.deleted) else {
            return;
        };
        let staged = Edited {
            deleted: false,
            ..Edited::clone(staged)
        };
        self.change(&key.clone(), Some(staged).filter(|staged| !staged.edits.is_empty()));
    }

    /// Takes back the change of one cell; a new row's cell returns to its default.
    pub fn revert_cell(&mut self, row: &RowRef, column: &str) -> Result<(), ChangeError> {
        let key = match row {
            RowRef::Read(key) => key,
            RowRef::Inserted(id) => return self.update_inserted(*id, column, NewValue::Default),
        };
        let at = self.table.known(column)?;
        let Some((key, staged)) = self
            .rows
            .get_key_value(key)
            .filter(|(_, staged)| staged.edits.contains_key(&at))
        else {
            return Ok(());
        };
        let (key, mut staged) = (key.clone(), Edited::clone(staged));
        staged.edits.remove(&at);
        self.touched_at(|| (row.clone(), Some(column.to_owned())));
        self.change(
            &key,
            Some(staged).filter(|staged| staged.deleted || !staged.edits.is_empty()),
        );
        Ok(())
    }

    /// Takes back everything staged on a row; a new row is removed.
    pub fn revert_row(&mut self, row: &RowRef) -> Result<(), ChangeError> {
        match row {
            RowRef::Inserted(id) => self.remove_inserted(*id),
            RowRef::Read(key) => {
                if let Some((key, _)) = self.rows.get_key_value(key) {
                    self.change(&key.clone(), None);
                }
                Ok(())
            }
        }
    }

    /// Why a column cannot be edited, whatever the row.
    pub fn check_writable(&self, column: &str) -> Result<(), ChangeError> {
        self.table.writable(column).map(|_| ())
    }

    pub fn row_state(&self, row: &RowRef) -> RowState {
        match row {
            RowRef::Read(key) => match self.rows.get(key) {
                None => RowState::Unchanged,
                Some(row) if row.deleted => RowState::Deleted,
                Some(_) => RowState::Modified,
            },
            RowRef::Inserted(id) => match self.inserted.get(id) {
                Some(_) => RowState::Inserted,
                None => RowState::Unchanged,
            },
        }
    }

    /// What a cell is staged to become, `None` when it is unchanged. Every cell of a new row has a
    /// value, [`NewValue::Default`] until it is set.
    pub fn cell(&self, row: &RowRef, column: &str) -> Option<&NewValue> {
        let at = self.table.position(column)?;
        match row {
            RowRef::Read(key) => self.rows.get(key)?.edits.get(&at).map(|edit| &edit.new),
            RowRef::Inserted(id) => {
                let row = self.inserted.get(id)?;
                Some(row.values.get(&at).unwrap_or(&DEFAULT))
            }
        }
    }

    /// The columns of a row with a staged edit, in the order of the table. For a new row, those that
    /// were set.
    pub fn edited_columns(&self, row: &RowRef) -> impl Iterator<Item = &str> {
        let (read, inserted) = match row {
            RowRef::Read(key) => (self.rows.get(key), None),
            RowRef::Inserted(id) => (None, self.inserted.get(id)),
        };
        let columns = read.into_iter().flat_map(|row| row.edits.keys());
        columns
            .chain(inserted.into_iter().flat_map(|row| row.values.keys()))
            .map(|&at| self.table.columns[at].name.as_str())
    }

    /// The value a cell of a staged row had when it was first edited, or was last read with when it
    /// is not edited. `None` when nothing is staged on the row or the column was not read.
    pub fn original(&self, key: &RowKey, column: &str) -> Option<&Value> {
        self.rows.get(key)?.held(self.table.position(column)?)
    }

    /// A number no other staged row has, now or later.
    pub fn number_of(&self, row: &RowRef) -> Option<u64> {
        match row {
            RowRef::Read(key) => self.rows.get(key).map(|row| row.staged_at),
            RowRef::Inserted(id) => self.inserted.contains_key(id).then_some(id.0),
        }
    }

    /// What tells the row `key` apart, for a message: `id 42`. `None` when only its place does.
    pub fn name_of(&self, key: &RowKey) -> Option<String> {
        let RowIdentity::Key(columns) = &self.table.identity else {
            return None;
        };
        let parts = columns.iter().zip(key.values()).map(|(column, value)| {
            let shown: String = value.chars().take(NAMED_CHARS).collect();
            let cut = if shown.len() < value.len() { "…" } else { "" };
            format!("{} {shown}{cut}", column.name)
        });
        Some(parts.collect::<Vec<_>>().join(", "))
    }

    /// The rows with something staged: those of the table as they were first edited, then the new ones.
    pub fn staged_rows(&self) -> Vec<RowRef> {
        let mut read: Vec<(&Arc<RowKey>, &Arc<Edited>)> = self.rows.iter().collect();
        read.sort_by_key(|(_, row)| row.staged_at);
        let read = read.into_iter().map(|(key, _)| RowRef::Read(RowKey::clone(key)));
        read.chain(self.inserted().map(RowRef::Inserted)).collect()
    }

    /// The new rows, in the order they were added.
    pub fn inserted(&self) -> impl Iterator<Item = InsertId> + '_ {
        self.inserted.keys().copied()
    }

    pub fn counts(&self) -> Counts {
        Counts {
            updated: self.rows.len() - self.deleted,
            inserted: self.inserted.len(),
            deleted: self.deleted,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.inserted.is_empty()
    }

    /// Starts noting which rows a step touches.
    pub(super) fn begin_step(&mut self) {
        self.touched = Touched::default();
    }

    /// The rows the step changed, or `None` when it left everything as it was.
    pub(super) fn end_step(&mut self) -> Option<Touched> {
        let mut touched = std::mem::take(&mut self.touched);
        let changed_row = touched.rows.iter().any(|(key, before)| self.is_changed(key, before));
        let changed_insert = touched
            .inserted
            .iter()
            .any(|(id, before)| self.inserted.get(id) != before.as_ref());
        if !changed_row && !changed_insert {
            self.swap(touched);
            return None;
        }
        touched.rows.retain(|key, before| self.is_changed(key, before));
        touched
            .inserted
            .retain(|id, before| self.inserted.get(id) != before.as_ref());
        Some(touched)
    }

    /// Takes back what the step did so far.
    pub(super) fn abandon_step(&mut self) {
        let touched = std::mem::take(&mut self.touched);
        self.swap(touched);
    }

    /// Puts the rows of `touched` back as they were, and returns them as they are now.
    pub(super) fn swap(&mut self, touched: Touched) -> Touched {
        let rows = touched
            .rows
            .into_iter()
            .map(|(key, before)| {
                let now = self.put(&key, before);
                (key, now)
            })
            .collect();
        let inserted = touched
            .inserted
            .into_iter()
            .map(|(id, before)| {
                let now = match before {
                    Some(row) => self.inserted.insert(id, row),
                    None => self.inserted.remove(&id),
                };
                (id, now)
            })
            .collect();
        Touched {
            rows,
            inserted,
            place: touched.place,
        }
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.inserted.clear();
        self.deleted = 0;
        self.touched = Touched::default();
    }

    fn is_changed(&self, key: &Arc<RowKey>, before: &Option<Arc<Edited>>) -> bool {
        match (self.rows.get(key), before) {
            (None, None) => false,
            (Some(now), Some(before)) => !now.has_same_changes(before),
            _ => true,
        }
    }

    /// Notes how a row is staged before the step changes it.
    fn touch(&mut self, key: &Arc<RowKey>) {
        self.touched
            .rows
            .entry(key.clone())
            .or_insert_with(|| self.rows.get(key).cloned());
    }

    fn touched_at(&mut self, place: impl FnOnce() -> (RowRef, Option<String>)) {
        if self.touched.place.is_none() {
            let (row, column) = place();
            self.touched.place = Some(Place { row, column });
        }
    }

    pub(super) fn change(&mut self, key: &Arc<RowKey>, staged: Option<Edited>) {
        self.touch(key);
        self.touched_at(|| (RowRef::Read(RowKey::clone(key)), None));
        self.put(key, staged.map(Arc::new));
    }

    fn put(&mut self, key: &Arc<RowKey>, staged: Option<Arc<Edited>>) -> Option<Arc<Edited>> {
        self.deleted += usize::from(staged.as_ref().is_some_and(|staged| staged.deleted));
        let before = match staged {
            Some(staged) => self.rows.insert(key.clone(), staged),
            None => self.rows.remove(key),
        };
        self.deleted -= usize::from(before.as_ref().is_some_and(|before| before.deleted));
        before
    }

    /// The column to set in a new row, and whether that sets it to its default, which even a column
    /// only the server writes can have.
    fn settable(&self, column: &str, new: &NewValue) -> Result<(usize, bool), ChangeError> {
        if *new == NewValue::Default {
            return Ok((self.table.known(column)?, true));
        }
        let at = self.table.writable(column)?;
        new.check(column)?;
        Ok((at, false))
    }
}
