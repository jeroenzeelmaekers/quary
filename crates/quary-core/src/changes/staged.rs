//! What is staged at one moment: the edited, deleted and inserted rows.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::dialect::bool_value;
use crate::grid::Value;
use crate::object::ObjectRef;
use crate::query::page::query_columns;
use crate::query::raw;
use crate::query::{QueryColumn, QueryError, RowIdentity, RowKey};
use crate::schema::{ColumnInfo, Identity, TableStructure};
use crate::type_class::TypeClass;

use super::ChangeError;

/// What a cell is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewValue {
    /// Text the server reads as the column's type, stored exactly as given. Empty text is a value.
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

    fn is(&self, read: Option<&str>, class: TypeClass) -> bool {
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

/// A row as the server sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadRow {
    pub key: RowKey,
    /// The value of each table column that was read, by the column's name. Names the table does not
    /// have are ignored.
    pub values: Vec<(String, Value)>,
}

/// A new row, for as long as it is staged.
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
    pub(super) inserted: Vec<Arc<Inserted>>,
    next: u64,
    place: Option<Place>,
}

/// What the statements need to know of the table. Columns are named by their index in it.
#[derive(Debug)]
pub(super) struct Table {
    pub(super) object: ObjectRef,
    pub(super) identity: RowIdentity,
    pub(super) columns: Vec<QueryColumn>,
    refused: Vec<Option<Refused>>,
    /// The columns of the identity, empty when rows are addressed by their place.
    pub(super) key: Vec<usize>,
    /// The columns of each primary key, unique key and unique index, the identity's included.
    pub(super) unique: Vec<Vec<usize>>,
    /// The foreign keys to the table itself: the columns that reference and the ones referenced.
    pub(super) self_references: Vec<(Vec<usize>, Vec<usize>)>,
    pub(super) checks_whole_rows: bool,
}

#[derive(Clone, Copy, Debug)]
enum Refused {
    Generated,
    AlwaysIdentity,
}

/// A row of the table with staged edits.
#[derive(Clone, Debug, Default)]
pub(super) struct Edited {
    /// Its place in the order the rows were first edited in.
    pub(super) staged_at: u64,
    pub(super) read: BTreeMap<usize, Value>,
    pub(super) edits: BTreeMap<usize, NewValue>,
    pub(super) deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Inserted {
    pub(super) id: InsertId,
    /// Without the columns left at their default.
    pub(super) values: BTreeMap<usize, NewValue>,
}

static DEFAULT: NewValue = NewValue::Default;

impl Table {
    fn new(object: ObjectRef, structure: &TableStructure, identity: RowIdentity, checks_whole_rows: bool) -> Table {
        let columns = query_columns(structure);
        let position = |name: &String| columns.iter().position(|column| column.name == *name);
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
        let self_references = structure
            .foreign_keys
            .iter()
            .filter(|foreign| foreign.referenced_table == object)
            .filter_map(|foreign| Some((positions(&foreign.columns)?, positions(&foreign.referenced_columns)?)))
            .collect();
        Table {
            refused: structure.columns.iter().map(refused).collect(),
            object,
            identity,
            columns,
            key,
            unique,
            self_references,
            checks_whole_rows,
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name == name)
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
    fn has_same_changes(&self, other: &Edited) -> bool {
        self.deleted == other.deleted && self.edits == other.edits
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
            inserted: Vec::new(),
            next: 0,
            place: None,
        }
    }

    /// Sets a cell of a row of the table. The value the row was first read with is the one the
    /// change is checked against, and setting the cell back to it removes the change.
    pub fn update(&mut self, row: &ReadRow, column: &str, new: NewValue) -> Result<(), ChangeError> {
        let at = self.table.writable(column)?;
        new.check(column)?;
        let mut edited = self.edited(row)?;
        if edited.deleted {
            return Err(ChangeError::RowDeleted);
        }
        let Some(read) = edited.read.get(&at) else {
            return Err(ChangeError::NotRead(column.to_owned()));
        };
        if new.is(read.as_deref(), self.table.columns[at].class) {
            edited.edits.remove(&at);
        } else {
            edited.edits.insert(at, new);
        }
        self.changing(RowRef::Read(row.key.clone()), Some(column));
        self.put(&row.key, edited);
        Ok(())
    }

    /// Stages a new row after the ones already staged. A column that is not given gets its default.
    pub fn insert<'a>(
        &mut self,
        values: impl IntoIterator<Item = (&'a str, NewValue)>,
    ) -> Result<InsertId, ChangeError> {
        let mut row = Inserted {
            id: InsertId(self.next),
            values: BTreeMap::new(),
        };
        for (column, new) in values {
            self.set(&mut row, column, new)?;
        }
        self.next += 1;
        let id = row.id;
        self.inserted.push(Arc::new(row));
        self.changing(RowRef::Inserted(id), None);
        Ok(id)
    }

    /// Sets a cell of a new row.
    pub fn update_inserted(&mut self, id: InsertId, column: &str, new: NewValue) -> Result<(), ChangeError> {
        let index = self.inserted_index(id).ok_or(ChangeError::NoSuchInsert)?;
        let mut row = Inserted::clone(&self.inserted[index]);
        self.set(&mut row, column, new)?;
        self.inserted[index] = Arc::new(row);
        self.changing(RowRef::Inserted(id), Some(column));
        Ok(())
    }

    /// Stages the deletion of a row of the table, which requires each value `row` holds to be
    /// unchanged. Edits of its cells are kept for [`restore`](Staged::restore) but not written.
    pub fn delete(&mut self, row: &ReadRow) -> Result<(), ChangeError> {
        let mut edited = self.edited(row)?;
        edited.deleted = true;
        self.changing(RowRef::Read(row.key.clone()), None);
        self.put(&row.key, edited);
        Ok(())
    }

    /// Removes a new row.
    pub fn remove_inserted(&mut self, id: InsertId) -> Result<(), ChangeError> {
        let index = self.inserted_index(id).ok_or(ChangeError::NoSuchInsert)?;
        self.inserted.remove(index);
        self.changing(RowRef::Inserted(id), None);
        Ok(())
    }

    /// Takes back the deletion of a row, whose edited cells are staged again.
    pub fn restore(&mut self, key: &RowKey) {
        if let Some(row) = self.rows.get(key).filter(|row| row.deleted) {
            let mut row = Edited::clone(row);
            row.deleted = false;
            self.changing(RowRef::Read(key.clone()), None);
            self.put(key, row);
        }
    }

    /// Takes back the change of one cell; a new row's cell returns to its default.
    pub fn revert_cell(&mut self, row: &RowRef, column: &str) -> Result<(), ChangeError> {
        let key = match row {
            RowRef::Read(key) => key,
            RowRef::Inserted(id) => return self.update_inserted(*id, column, NewValue::Default),
        };
        let at = self.table.known(column)?;
        if let Some(edited) = self.rows.get(key).filter(|edited| edited.edits.contains_key(&at)) {
            let mut edited = Edited::clone(edited);
            edited.edits.remove(&at);
            self.changing(row.clone(), Some(column));
            self.put(key, edited);
        }
        Ok(())
    }

    /// Takes back everything staged on a row; a new row is removed.
    pub fn revert_row(&mut self, row: &RowRef) -> Result<(), ChangeError> {
        match row {
            RowRef::Inserted(id) => self.remove_inserted(*id),
            RowRef::Read(key) => {
                if self.rows.remove(key).is_some() {
                    self.changing(row.clone(), None);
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
            RowRef::Inserted(id) => match self.inserted_index(*id) {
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
            RowRef::Read(key) => self.rows.get(key)?.edits.get(&at),
            RowRef::Inserted(id) => {
                let row = self.inserted.get(self.inserted_index(*id)?)?;
                Some(row.values.get(&at).unwrap_or(&DEFAULT))
            }
        }
    }

    /// The value a cell of an edited row was read with, `None` when the row has no edits or the
    /// column was not read.
    pub fn original(&self, key: &RowKey, column: &str) -> Option<&Value> {
        self.rows.get(key)?.read.get(&self.table.position(column)?)
    }

    /// The new rows, in the order they were added.
    pub fn inserted(&self) -> impl Iterator<Item = InsertId> + '_ {
        self.inserted.iter().map(|row| row.id)
    }

    pub fn counts(&self) -> Counts {
        let deleted = self.rows.values().filter(|row| row.deleted).count();
        Counts {
            updated: self.rows.len() - deleted,
            inserted: self.inserted.len(),
            deleted,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.inserted.is_empty()
    }

    pub(super) fn has_same_changes(&self, other: &Staged) -> bool {
        self.inserted == other.inserted
            && self.rows.len() == other.rows.len()
            && self.rows.iter().all(|(key, row)| {
                other
                    .rows
                    .get(key)
                    .is_some_and(|other| Arc::ptr_eq(row, other) || row.has_same_changes(other))
            })
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.inserted.clear();
        self.place = None;
    }

    pub(super) fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    pub(super) fn forget_place(&mut self) {
        self.place = None;
    }

    fn changing(&mut self, row: RowRef, column: Option<&str>) {
        if self.place.is_none() {
            self.place = Some(Place {
                row,
                column: column.map(str::to_owned),
            });
        }
    }

    fn inserted_index(&self, id: InsertId) -> Option<usize> {
        self.inserted.binary_search_by_key(&id, |row| row.id).ok()
    }

    fn set(&self, row: &mut Inserted, column: &str, new: NewValue) -> Result<(), ChangeError> {
        if new == NewValue::Default {
            let at = self.table.known(column)?;
            row.values.remove(&at);
            return Ok(());
        }
        let at = self.table.writable(column)?;
        new.check(column)?;
        row.values.insert(at, new);
        Ok(())
    }

    /// What is staged on `row`, with the values it was read with. Those staged before stay, and
    /// the columns only `row` has are added.
    fn edited(&self, row: &ReadRow) -> Result<Edited, ChangeError> {
        let mut edited = match self.rows.get(&row.key) {
            Some(edited) => Edited::clone(edited),
            None => Edited {
                staged_at: self.next,
                ..Edited::default()
            },
        };
        for (name, value) in &row.values {
            if let Some(at) = self.table.position(name) {
                edited.read.entry(at).or_insert_with(|| value.clone());
            }
        }
        if let RowIdentity::Key(columns) = &self.table.identity {
            if columns.len() != row.key.values().len() {
                return Err(QueryError::WrongRowKey.into());
            }
            for (at, value) in self.table.key.iter().zip(row.key.values()) {
                edited.read.entry(*at).or_insert_with(|| Some(value.clone()));
            }
        }
        Ok(edited)
    }

    fn put(&mut self, key: &RowKey, edited: Edited) {
        if edited.edits.is_empty() && !edited.deleted {
            self.rows.remove(key);
            return;
        }
        if edited.staged_at == self.next {
            self.next += 1;
        }
        self.rows.insert(Arc::new(key.clone()), Arc::new(edited));
    }
}
