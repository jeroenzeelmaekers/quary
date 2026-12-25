//! A table opened the way a table tab does, with a change set to stage edits on.

use quary_core::changes::{ApplyError, ChangeError, ChangeSet, NewValue, ReadRow, apply};
use quary_core::dialect::Dialect;
use quary_core::driver::{Event, RunOptions, Session};
use quary_core::grid::{Ordinal, Row, Value};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{query_columns, stable_order};
use quary_core::query::{RowIdentity, TableQuery};
use quary_core::schema::TableStructure;

/// A table as a tab reads it, and the edits staged on it.
pub struct Opened {
    pub object: ObjectRef,
    pub names: Vec<String>,
    pub values: Vec<Vec<Value>>,
    pub rows: Vec<ReadRow>,
    pub changes: ChangeSet,
}

impl Opened {
    /// Stages `new` for the cell of the row at `row`.
    pub fn update(&mut self, row: usize, column: &str, new: NewValue) {
        let read = &self.rows[row];
        staged(
            self.changes
                .step("Edit Cell", |staged| staged.update(read, column, new)),
        );
    }

    pub fn delete(&mut self, row: usize) {
        let read = &self.rows[row];
        staged(self.changes.step("Delete Row", |staged| {
            staged.delete(read);
            Ok(())
        }));
    }

    pub fn insert(&mut self, values: &[(&str, NewValue)]) {
        let values = values.iter().map(|(name, value)| (*name, value.clone()));
        staged(self.changes.step("Add Row", |staged| staged.insert(values)));
    }
}

/// What staging an edit gave.
///
/// # Panics
/// When the edit was refused.
pub fn staged<T>(result: Result<T, ChangeError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("the edit was refused: {error}"),
    }
}

/// Reads every row of the table `object` in its stable order, with nothing staged.
///
/// # Panics
/// When the table cannot be read or its rows cannot be edited.
pub fn open(session: &mut dyn Session, dialect: &dyn Dialect, object: ObjectRef) -> Opened {
    open_as(session, dialect, object, ChangeSet::new)
}

/// [`open`] with the constructor of the change set.
///
/// # Panics
/// As [`open`] does.
pub fn open_as(
    session: &mut dyn Session,
    dialect: &dyn Dialect,
    object: ObjectRef,
    changes: fn(ObjectRef, &TableStructure, RowIdentity) -> ChangeSet,
) -> Opened {
    let structure = match session.table_structure(&object) {
        Ok(structure) => structure,
        Err(err) => panic!("the structure of {} could not be read: {err}", object.name),
    };
    let identity = match RowIdentity::resolve(&structure, ObjectKind::Table, dialect) {
        Ok(identity) => identity,
        Err(reason) => panic!("{}: {reason}", object.name),
    };
    let order = stable_order(&structure, ObjectKind::Table, dialect);
    let query = TableQuery {
        identity: Some(identity.clone()),
        sort: order.sort,
        tiebreak: order.tiebreak,
        ..TableQuery::new(object.clone(), query_columns(&structure))
    };
    let sql = match query.to_sql(dialect) {
        Ok(sql) => sql,
        Err(err) => panic!("the query could not be written: {err}"),
    };
    let mut names: Vec<String> = Vec::new();
    let mut read: Vec<Row> = Vec::new();
    let outcome = session.run(&sql, &RunOptions::default(), &mut |event| match event {
        Event::Begin(columns) => names = columns.into_iter().map(|column| column.name).collect(),
        Event::Rows(batch) => read.extend(batch),
        _ => {}
    });
    if let Err(err) = outcome {
        panic!("{sql} failed: {err}");
    }
    let reader = match identity.locate(|name| names.iter().position(|n| n == name).map(Ordinal::in_row)) {
        Ok(reader) => reader,
        Err(reason) => panic!("{sql}: {reason}"),
    };
    names.truncate(structure.columns.len());
    let changes = changes(object.clone(), &structure, identity);
    let rows = read
        .iter()
        .map(|row| {
            let key = match reader.key(row) {
                Ok(key) => key,
                Err(err) => panic!("a row has no key: {err}"),
            };
            staged(changes.read_row(key, names.iter().map(String::as_str).zip(row.iter().cloned())))
        })
        .collect();
    let values = read.iter().map(|row| row[..names.len()].to_vec()).collect();
    Opened {
        object,
        names,
        values,
        rows,
        changes,
    }
}

/// Writes what is staged and commits it.
///
/// # Panics
/// When the edits cannot be written as SQL.
pub fn commit(session: &mut dyn Session, dialect: &dyn Dialect, changes: &ChangeSet) -> Result<(), ApplyError> {
    let statements = staged(changes.to_statements(dialect));
    apply(session, &statements, &|| false, &mut |_| {})
}
