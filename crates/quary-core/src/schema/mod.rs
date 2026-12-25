//! What a database holds, as its catalog describes it: schemas, the objects in each, and the full
//! structure of a table. Every name is exactly as the server stores it, never quoted or folded.
//!
//! A database with thousands of tables stays fast because nothing loads all at once: the schema
//! list, the objects of one schema and the structure of one table each load on their own, through
//! a [`SchemaCache`].

mod cache;
mod create;
mod ddl;

#[cfg(test)]
mod tests;

pub use self::cache::{Load, SchemaCache, Ticket};
pub use self::create::{
    ColumnSource, ColumnValue, ConstraintSource, CreateSource, SequenceOptions, SequenceSource, TriggerFiring,
    TriggerSource, create_sql,
};
pub use self::ddl::changes_schema;

use crate::object::{DbObject, ObjectKind, ObjectRef};
use crate::type_class::TypeClass;

/// One namespace of a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaInfo {
    pub name: String,
    pub owner: Option<String>,
    pub comment: Option<String>,
}

/// One object a schema lists, cheap enough to read for thousands at once.
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaObject {
    pub object: ObjectRef,
    pub kind: ObjectKind,
    /// The server's row estimate for a table or materialized view, `None` when it has none yet.
    pub estimated_rows: Option<u64>,
    pub comment: Option<String>,
    /// A function's or procedure's argument types as the server lists them, which tell overloads
    /// of one name apart. `None` for every other kind.
    pub arguments: Option<String>,
}

impl SchemaObject {
    /// The object as the sidebar's list of tables and views knows it.
    pub fn to_db_object(&self) -> DbObject {
        DbObject {
            object: self.object.clone(),
            kind: self.kind,
            estimated_rows: self.estimated_rows,
        }
    }
}

impl ObjectKind {
    /// Whether the object holds rows that a table tab can show.
    pub fn has_rows(self) -> bool {
        matches!(
            self,
            ObjectKind::Table
                | ObjectKind::PartitionedTable
                | ObjectKind::ForeignTable
                | ObjectKind::View
                | ObjectKind::MaterializedView
        )
    }

    /// Whether [`TableStructure`] describes the object.
    pub fn has_structure(self) -> bool {
        self.has_rows()
    }

    /// Whether a session can write the statements that create the object again. How a
    /// partitioned table is partitioned and which server holds a foreign one are not read.
    pub fn has_create_statement(self) -> bool {
        matches!(
            self,
            ObjectKind::Table | ObjectKind::View | ObjectKind::MaterializedView
        )
    }

    /// Whether the server keeps the text that created the object, so a session can show it.
    pub fn has_definition(self) -> bool {
        matches!(
            self,
            ObjectKind::View | ObjectKind::MaterializedView | ObjectKind::Function | ObjectKind::Procedure
        )
    }
}

/// Everything about one table, view or materialized view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableStructure {
    /// The number the server knows the relation by, when it has one: a table that was dropped and
    /// created again under the same name has another.
    pub id: Option<u64>,
    /// What the relation is now, when the driver tells: it can have been replaced by another kind
    /// since it was listed.
    pub kind: Option<ObjectKind>,
    /// Who may change the structure, when the driver tells.
    pub owner: Option<Owner>,
    pub columns: Vec<ColumnInfo>,
    pub primary_key: Option<Key>,
    pub unique_keys: Vec<Key>,
    pub indexes: Vec<Index>,
    /// Keys this table holds that point at another table.
    pub foreign_keys: Vec<ForeignKey>,
    /// Every key that points at this table or at one of its partitions or inheriting tables, its own
    /// included. A driver has to list them all: [`changes`](crate::changes) takes a missing one to
    /// mean that deleting a row leaves the others alone.
    pub referenced_by: Vec<ForeignKey>,
    /// The partitioned tables this table is a partition of, at any depth. A key that points at one
    /// of them can point at a row of this table.
    pub partition_of: Vec<ObjectRef>,
    /// The partitions of this table and the tables that inherit from it, at any depth. Their rows are
    /// rows of this table too, so a key that one of them holds and that points at another, or at
    /// itself, can point from one row of this table at another.
    pub parts: Vec<ObjectRef>,
    pub checks: Vec<Check>,
    pub triggers: Vec<Trigger>,
    pub comment: Option<String>,
    pub estimated_rows: Option<u64>,
    /// Bytes on disk, indexes and out-of-line values included, when the server reports it.
    pub size_bytes: Option<u64>,
    /// Whether some of the rows a query on the table reads live on another server: one of its
    /// partitions or inheriting tables, at any depth, is a foreign table.
    pub has_foreign_parts: bool,
    /// Whether other tables inherit from this one, so a query on it reads their rows too. Its keys
    /// do not cover them: a parent's row and a child's can hold the same key.
    pub has_inheriting_tables: bool,
    /// Whether the dialect's [row locator](crate::dialect::Dialect::row_locator) does not reach all of
    /// the table's rows, as in SQLite for a virtual table and one made `WITHOUT ROWID`, and in
    /// TimescaleDB for a hypertable, whose compressed rows have no place of their own.
    pub has_no_locator: bool,
    /// Whether the keys are only a promise the server does not check, so two rows can share one.
    pub has_unchecked_keys: bool,
    /// Whether a constraint of the table says what happens to a row that breaks it, as in SQLite
    /// `UNIQUE ON CONFLICT REPLACE`, which deletes the other row.
    pub resolves_conflicts: bool,
    /// The statements behind the table, where a change to it can need them: see
    /// [`Dialect::rebuild`](crate::dialect::Dialect::rebuild).
    pub source: Option<TableSource>,
}

/// The text of a table and of what uses it, on a database that keeps the statements as they were
/// written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSource {
    pub create: String,
    /// In the order they were created.
    pub dependents: Vec<Dependent>,
    /// The ways to write to the table, or to one whose triggers name it, that fail already.
    pub failing: Vec<FailingWrite>,
}

/// A write that the database does not accept from this session, whatever the values: a trigger uses a
/// function that only another program brings along, or a table that is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailingWrite {
    pub table: ObjectRef,
    pub event: TriggerEvent,
    pub error: String,
}

/// An index or a trigger of a table, or a trigger or a view that names it, or that names such a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependent {
    pub kind: DependentKind,
    pub name: String,
    pub sql: String,
    /// The table or view it is on, itself for a view.
    pub table: ObjectRef,
    /// The columns of `table` that can be written, for a trigger.
    pub columns: Vec<String>,
    /// Whether it is on the table and goes with it, rather than naming it.
    pub own: bool,
    /// Whether it belongs to the session and not to the database.
    pub temporary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DependentKind {
    Index,
    Trigger,
    View,
}

/// The role a table belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub name: String,
    /// Whether the session acts as it, itself or as a member. `None` when the server does not tell,
    /// or lets others change its tables too.
    pub is_own: Option<bool>,
}

impl TableStructure {
    pub fn column(&self, name: &str) -> Option<&ColumnInfo> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// Whether the column `name` is part of the primary key.
    pub fn in_primary_key(&self, name: &str) -> bool {
        self.primary_key
            .as_ref()
            .is_some_and(|key| key.columns.iter().any(|c| c == name))
    }

    /// Whether the key called `constraint` holds the column `name`.
    pub fn constrains(&self, constraint: &str, name: &str) -> bool {
        let keys = self.primary_key.iter().chain(&self.unique_keys);
        let columns = keys.map(|key| (&key.name, &key.columns));
        let references = self.foreign_keys.iter().map(|key| (&key.name, &key.columns));
        columns
            .chain(references)
            .any(|(key, columns)| key == constraint && columns.iter().any(|c| c == name))
    }

    /// How many kinds of key the column `name` is part of, each marked in its header.
    pub fn keys_of(&self, name: &str) -> usize {
        usize::from(self.in_primary_key(name)) + usize::from(self.in_foreign_key(name))
    }

    /// Whether the column `name` is part of a key that points at another table.
    pub fn in_foreign_key(&self, name: &str) -> bool {
        self.foreign_keys
            .iter()
            .any(|key| key.columns.iter().any(|c| c == name))
    }

    /// The columns that address one row of this table itself, the rows of [inheriting
    /// tables](TableStructure::has_inheriting_tables) left out: the primary key, else the first unique
    /// key, whose columns are all `NOT NULL`. `None` when the table has neither. Only SQLite allows
    /// `NULL` in a primary key, and then several rows can hold it.
    pub fn row_key(&self) -> Option<&[String]> {
        if self.has_unchecked_keys {
            return None;
        }
        self.primary_key
            .iter()
            .chain(&self.unique_keys)
            .find(|key| {
                !key.columns.is_empty()
                    && key
                        .columns
                        .iter()
                        .all(|name| self.column(name).is_some_and(|c| !c.nullable))
            })
            .map(|key| key.columns.as_slice())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    /// What the database counts the column by for as long as it exists, whatever it is called: the
    /// `attnum` in Postgres. `None` where it keeps nothing of the kind.
    pub number: Option<i32>,
    /// The type as the server writes it, with its modifiers: `character varying(40)`, `mood[]`.
    pub type_name: String,
    pub type_class: TypeClass,
    /// Whether `ORDER BY` can sort the column's values, through
    /// [`Dialect::comparable`](crate::dialect::Dialect::comparable) where it needs a cast: an
    /// array only when its element type can be sorted.
    pub orderable: bool,
    /// Whether the text of a value does not say all of what it is, as of DuckDB's `VARIANT`: written
    /// back from that text, it would become a value of another type.
    pub loses_type: bool,
    pub nullable: bool,
    /// The default expression, as the server prints it. `None` for identity and generated columns.
    pub default: Option<String>,
    pub identity: Option<Identity>,
    pub generated: Option<Generated>,
    pub comment: Option<String>,
    /// The labels of an enum column, or of a domain over one, in their sort order.
    pub enum_values: Vec<String>,
}

impl ColumnInfo {
    /// Whether an insert may leave the column out and still get a value.
    pub fn has_default(&self) -> bool {
        self.default.is_some() || self.identity.is_some() || self.generated.is_some()
    }

    /// Whether an insert or update may write the column at all.
    pub fn is_writable(&self) -> bool {
        self.generated.is_none() && self.identity != Some(Identity::Always) && !self.loses_type
    }

    /// Whether both are readings of one column, `None` when a number is missing and nothing tells.
    pub fn is_same_column(&self, other: &ColumnInfo) -> Option<bool> {
        Some(self.number? == other.number?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    /// `GENERATED ALWAYS AS IDENTITY`: a value can only be written with an override.
    Always,
    /// `GENERATED BY DEFAULT AS IDENTITY`.
    ByDefault,
}

/// A column computed from others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generated {
    pub expression: String,
    /// Whether the value is written to disk; otherwise it is computed when read.
    pub stored: bool,
}

/// A primary or unique key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub columns: Vec<String>,
}

impl Key {
    /// What tells the key from the others of its table: its name, or its columns when it has none, as in
    /// SQLite.
    pub fn handle(&self) -> String {
        if self.name.is_empty() {
            format!("({})", self.columns.join(", "))
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    pub name: String,
    pub table: ObjectRef,
    pub columns: Vec<String>,
    pub referenced_table: ObjectRef,
    pub referenced_columns: Vec<String>,
    pub on_update: ReferentialAction,
    pub on_delete: ReferentialAction,
}

impl ForeignKey {
    /// As [`Key::handle`], with the table it points at.
    pub fn handle(&self) -> String {
        if self.name.is_empty() {
            format!("({}) → {}", self.columns.join(", "), self.referenced_table.name)
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReferentialAction {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl ReferentialAction {
    /// The words a `REFERENCES` clause uses for the action.
    pub fn sql(self) -> &'static str {
        match self {
            ReferentialAction::NoAction => "NO ACTION",
            ReferentialAction::Restrict => "RESTRICT",
            ReferentialAction::Cascade => "CASCADE",
            ReferentialAction::SetNull => "SET NULL",
            ReferentialAction::SetDefault => "SET DEFAULT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub name: String,
    /// Each key column's name, or the expression it indexes.
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    /// Whether queries may use the index. One whose concurrent build failed or has not finished
    /// is not valid, nor is a partitioned table's while a partition lacks its part of it, and a
    /// unique one then says nothing about which rows exist.
    pub valid: bool,
    /// The access method: `btree`, `gin`, `hash`.
    pub method: String,
    /// The `WHERE` condition of a partial index.
    pub predicate: Option<String>,
    /// The statement that creates the index, as the server writes it.
    pub definition: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    /// The constraint as the server writes it: `CHECK ((quantity > 0))`.
    pub definition: String,
}

impl Check {
    /// As [`Key::handle`], with the whole definition.
    pub fn handle(&self) -> String {
        if self.name.is_empty() {
            self.definition.clone()
        } else {
            self.name.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub name: String,
    pub timing: TriggerTiming,
    pub events: Vec<TriggerEvent>,
    /// Whether it fires once per row rather than once per statement.
    pub for_each_row: bool,
    /// The function it runs, `None` where its body is part of it.
    pub function: Option<ObjectRef>,
    pub enabled: bool,
    /// The statement that creates the trigger, as the server writes it.
    pub definition: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriggerTiming {
    Before,
    After,
    InsteadOf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriggerEvent {
    Insert,
    Update,
    Delete,
    Truncate,
}
