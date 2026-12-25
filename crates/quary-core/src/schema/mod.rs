//! What a database holds, as its catalog describes it: schemas, the objects in each, and the full
//! structure of a table. Every name is exactly as the server stores it, never quoted or folded.
//!
//! A database with thousands of tables stays fast because nothing loads all at once: the schema
//! list, the objects of one schema and the structure of one table each load on their own, through
//! a [`SchemaCache`].

mod cache;
mod create;
mod ddl;
mod definition;

#[cfg(test)]
mod tests;

pub use self::cache::{Load, SchemaCache, Ticket};
pub use self::create::{
    ColumnSource, ColumnValue, ConstraintSource, CreateSource, SequenceOptions, SequenceSource, TriggerFiring,
    TriggerSource, create_sql,
};
pub use self::ddl::changes_schema;
pub use self::definition::{Created, DefinitionTarget, EditableDefinition, created, creates_another, drops};

use crate::object::{DbObject, ObjectKind, ObjectRef};
use crate::type_class::TypeClass;

/// One namespace of a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaInfo {
    pub name: String,
    pub owner: Option<String>,
    pub comment: Option<String>,
    /// Its place among the schemas a new session looks a name without one up in, counted from 1.
    /// `None` for a schema that has to be named.
    pub search_order: Option<u32>,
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
    /// What a function returns, as the server writes it. `None` for every other kind.
    pub returns: Option<String>,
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
    /// What the relation is now, when the driver tells: it can have been replaced by another kind
    /// since it was listed.
    pub kind: Option<ObjectKind>,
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
    /// tables](TableStructure::has_inheriting_tables) left out: the primary key, else the first unique key whose
    /// columns are all `NOT NULL`. `None` when the table has neither.
    pub fn row_key(&self) -> Option<&[String]> {
        if let Some(key) = &self.primary_key {
            return Some(&key.columns);
        }
        self.unique_keys
            .iter()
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
    /// The type as the server writes it, with its modifiers: `character varying(40)`, `mood[]`.
    pub type_name: String,
    pub type_class: TypeClass,
    /// The type a domain is over in the end, as the server writes it; `None` for every other type.
    pub base_type: Option<String>,
    /// Whether the server can tell two values of the column equal, through
    /// [`Dialect::comparable`](crate::dialect::Dialect::comparable) where it needs a cast: an array or a
    /// composite only when every type in it can be told equal.
    pub has_equality: bool,
    /// Whether `ORDER BY` can sort the column's values, through
    /// [`Dialect::comparable`](crate::dialect::Dialect::comparable) where it needs a cast: an
    /// array only when its element type can be sorted.
    pub orderable: bool,
    /// Whether `ORDER BY` leaves values in any order that are not the same, as it does with the text of a
    /// collation that takes `a` and `A` for one.
    pub ties_differ: bool,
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
        self.generated.is_none() && self.identity != Some(Identity::Always)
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub name: String,
    pub timing: TriggerTiming,
    pub events: Vec<TriggerEvent>,
    /// Whether it fires once per row rather than once per statement.
    pub for_each_row: bool,
    /// The function it runs.
    pub function: ObjectRef,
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
