//! Changes to the structure of a table, and the SQL they become.
//!
//! [`TableEdits`] holds the changes staged on one table next to the structure they were made on.
//! [`TableEdits::plan`] writes them as statements, each with the index of the change it is for, and
//! as [`Caution`]s: what a change locks, rewrites or loses. [`commit`] reads the structure again,
//! refuses when it is not the one the changes were made on, and runs the statements. When the server
//! does not confirm it, [`compare`] asks what became of it.
//! [`TableDraft`] is a table that does not exist yet.
//!
//! # Names
//!
//! A change to a column, and one that drops something, names it as it was read. A new key, index or
//! check, and any SQL typed by the user, names columns as they will be called after the commit, as
//! the interface shows them.
//!
//! # Order
//!
//! What goes comes first, so that its name and what it holds are free: foreign keys, checks,
//! indexes, unique keys, the primary key, then columns, computed ones before those they read. Then
//! columns are renamed, a column that takes the name of another after it; names that are traded go by
//! way of a third one. `NOT NULL` is dropped before types change, since a conversion can give `NULL`,
//! and a default that is changed too goes before its type does, since the server would convert it.
//! All types change in one statement, so every conversion reads the row as it was.
//! Then come new columns, computed ones last, new defaults, `NOT NULL`, the places of moved columns,
//! keys, indexes, checks, foreign keys, comments, and the table's own new name.
//!
//! Two things this order cannot do. A `USING` expression cannot read a column the same commit drops:
//! the server refuses that, and the conversion has to be committed first. And a name can go from one
//! column to another, by a rename, a trade, or a drop and a rename. SQL typed before that may mean
//! the column that had the name, and would silently read the one that gets it. So a conversion, or
//! a value for the rows of a new column, that uses such a name is refused
//! ([`AlterError::MovedName`]); a check, an index, a default or a computed column, which can be
//! corrected without loss, gets a caution ([`Warning::MovedNames`]). The same goes for the table's own
//! name, which stands for the whole row, and for a name written with `U&"…"` escapes. A function that
//! reads the table by itself cannot be seen from here.
//!
//! # What is never written
//!
//! `CASCADE`: a change that views, other tables or computed columns depend on is refused by the
//! server and nothing is changed. Nor statements a transaction cannot hold, such as Postgres's
//! `CREATE INDEX CONCURRENTLY`: an index build holds up writes to the table, which its caution says.
//!
//! # What a database cannot do
//!
//! [`Dialect::alter`](crate::dialect::Dialect::alter) writes each [`Step`], or says that it is
//! [`Unsupported`], and then nothing is written at all. A database that commits at every statement
//! ([`Capabilities::transactional_ddl`](crate::capabilities::Capabilities) is `false`) can stop
//! halfway: [`CommitError::Failed`] says how many statements are done and stay.
//!
//! One that can only make some changes by making the table again says how in
//! [`Dialect::rebuild`](crate::dialect::Dialect::rebuild). Those statements come first, and the changes
//! they leave out follow in the usual order.

mod check;
mod commit;
mod compare;
mod create;
mod error;
mod plan;
mod rebuild;
mod spell;
#[cfg(test)]
mod tests;
mod warning;

use crate::capabilities::StructureChange;
use crate::object::ObjectRef;
use crate::schema::{ColumnInfo, Generated, Identity, ReferentialAction, TableStructure};

pub use commit::{CommitError, commit, commit_new, is_same};
pub use compare::{Lost, compare};
pub use create::TableDraft;
pub use error::AlterError;
pub use plan::{Plan, mentions};
pub use rebuild::{Proof, Rebuild, Setting};
pub use spell::{ColumnEdit, Cost, Move, Repeated, Retype, Step, Unsupported, Written, clause, common, enclosed};
pub use warning::{Caution, Warning};

/// One change to a table that exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alter {
    RenameTable(String),
    /// The table's comment, `None` to remove it.
    TableComment(Option<String>),
    AddColumn(NewColumn),
    DropColumn(String),
    RenameColumn {
        column: String,
        name: String,
    },
    SetType {
        column: String,
        type_name: String,
        /// How a value of the old type becomes one of the new, `None` for the server's own
        /// conversion.
        using: Option<String>,
    },
    /// The column's default expression, `None` to remove it.
    SetDefault {
        column: String,
        default: Option<String>,
    },
    SetNullable {
        column: String,
        nullable: bool,
    },
    SetComment {
        column: String,
        comment: Option<String>,
    },
    /// The columns that were read in another order, by the names they had. A dropped one can stand among
    /// them. The ones it leaves out come behind the others, as they were, and new columns behind them all:
    /// a new column can be moved once it is committed.
    OrderColumns(Vec<String>),
    AddPrimaryKey(NewKey),
    DropPrimaryKey,
    AddUnique(NewKey),
    /// By its [handle](crate::schema::Key::handle), as the foreign keys and checks to drop.
    DropUnique(String),
    AddForeignKey(NewForeignKey),
    DropForeignKey(String),
    AddCheck(NewCheck),
    DropCheck(String),
    AddIndex(NewIndex),
    DropIndex(String),
}

/// Where a column goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    First,
    /// Right behind this column.
    After(String),
}

/// A column to add.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewColumn {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub identity: Option<Identity>,
    pub generated: Option<Generated>,
    pub comment: Option<String>,
    /// The value the rows that exist get instead of the default, which a `NOT NULL` column without a
    /// default needs on a table with rows.
    pub fill: Option<String>,
    /// How a column that exists was written, `None` for a new one and where nobody needs it.
    pub kept: Option<Box<Kept>>,
}

/// A column that was read, for a statement that repeats it whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// What stood behind its name, from
    /// [`Dialect::written_columns`](crate::dialect::Dialect::written_columns).
    pub sql: String,
    /// What was read of it. What is the same here and in the new column is repeated as it is in `sql`.
    pub read: NewColumn,
}

impl From<&ColumnInfo> for NewColumn {
    fn from(column: &ColumnInfo) -> NewColumn {
        NewColumn {
            name: column.name.clone(),
            type_name: column.type_name.clone(),
            nullable: column.nullable,
            default: column.default.clone(),
            identity: column.identity,
            generated: column.generated.clone(),
            comment: column.comment.clone(),
            fill: None,
            kept: None,
        }
    }
}

/// A primary or unique key to add. Without a name the server gives it one, as for whatever else has an
/// optional name here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewForeignKey {
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub referenced_table: ObjectRef,
    /// Empty for the primary key of the referenced table.
    pub referenced_columns: Vec<String>,
    pub on_update: ReferentialAction,
    pub on_delete: ReferentialAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCheck {
    pub name: Option<String>,
    /// The condition, without `CHECK`.
    pub expression: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewIndex {
    pub name: Option<String>,
    pub parts: Vec<IndexPart>,
    pub unique: bool,
    /// The access method, `None` for the server's own choice.
    pub method: Option<String>,
    /// The condition of a partial index, without `WHERE`.
    pub predicate: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPart {
    pub on: IndexOn,
    pub descending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOn {
    Column(String),
    Expression(String),
}

impl IndexPart {
    pub fn column(name: impl Into<String>) -> IndexPart {
        IndexPart {
            on: IndexOn::Column(name.into()),
            descending: false,
        }
    }
}

impl Alter {
    /// What a database has to be able to change for it, as
    /// [`Capabilities::can_change`](crate::capabilities::Capabilities::can_change) tells.
    pub fn kind(&self) -> StructureChange {
        match self {
            Alter::RenameTable(_) => StructureChange::RenameTable,
            Alter::TableComment(_) | Alter::SetComment { .. } => StructureChange::Comment,
            Alter::AddColumn(_) => StructureChange::AddColumn,
            Alter::DropColumn(_) => StructureChange::DropColumn,
            Alter::RenameColumn { .. } => StructureChange::RenameColumn,
            Alter::SetType { .. } => StructureChange::ColumnType,
            Alter::SetDefault { .. } => StructureChange::ColumnDefault,
            Alter::SetNullable { .. } => StructureChange::ColumnNullability,
            Alter::OrderColumns(_) => StructureChange::ColumnOrder,
            Alter::AddPrimaryKey(_) | Alter::DropPrimaryKey => StructureChange::PrimaryKey,
            Alter::AddUnique(_) | Alter::DropUnique(_) => StructureChange::UniqueKey,
            Alter::AddForeignKey(_) | Alter::DropForeignKey(_) => StructureChange::ForeignKey,
            Alter::AddCheck(_) | Alter::DropCheck(_) => StructureChange::Check,
            Alter::AddIndex(_) | Alter::DropIndex(_) => StructureChange::Index,
        }
    }

    /// The column that was read which it changes or drops.
    pub fn column(&self) -> Option<&str> {
        match self {
            Alter::DropColumn(column)
            | Alter::RenameColumn { column, .. }
            | Alter::SetType { column, .. }
            | Alter::SetDefault { column, .. }
            | Alter::SetNullable { column, .. }
            | Alter::SetComment { column, .. } => Some(column),
            _ => None,
        }
    }

    /// Whether staging it takes the place of `earlier`: both set the same thing.
    fn replaces(&self, earlier: &Alter) -> bool {
        match (self, earlier) {
            (Alter::RenameTable(_), Alter::RenameTable(_))
            | (Alter::TableComment(_), Alter::TableComment(_))
            | (Alter::OrderColumns(_), Alter::OrderColumns(_)) => true,
            (Alter::RenameColumn { column: a, .. }, Alter::RenameColumn { column: b, .. })
            | (Alter::SetType { column: a, .. }, Alter::SetType { column: b, .. })
            | (Alter::SetDefault { column: a, .. }, Alter::SetDefault { column: b, .. })
            | (Alter::SetNullable { column: a, .. }, Alter::SetNullable { column: b, .. })
            | (Alter::SetComment { column: a, .. }, Alter::SetComment { column: b, .. }) => a == b,
            (
                Alter::DropColumn(_)
                | Alter::DropPrimaryKey
                | Alter::DropUnique(_)
                | Alter::DropForeignKey(_)
                | Alter::DropCheck(_)
                | Alter::DropIndex(_),
                _,
            ) => self == earlier,
            _ => false,
        }
    }

    /// Whether it leaves the table as it was read.
    fn changes_nothing(&self, table: &ObjectRef, read: &TableStructure) -> bool {
        let was = |column: &str, same: &dyn Fn(&ColumnInfo) -> bool| read.column(column).is_some_and(same);
        match self {
            Alter::RenameTable(name) => *name == table.name,
            Alter::TableComment(comment) => *comment == read.comment,
            Alter::RenameColumn { column, name } => column == name,
            Alter::OrderColumns(names) => {
                let as_read = read.columns.iter().map(|column| column.name.as_str());
                ordered(names, read).into_iter().eq(as_read)
            }
            Alter::SetType {
                column,
                type_name,
                using,
            } => using.is_none() && was(column, &|c| c.type_name == *type_name),
            Alter::SetDefault { column, default } => was(column, &|c| c.default == *default),
            Alter::SetNullable { column, nullable } => was(column, &|c| c.nullable == *nullable),
            Alter::SetComment { column, comment } => was(column, &|c| c.comment == *comment),
            _ => false,
        }
    }
}

/// The changes staged on one table. Cloning it is cheap enough to keep one per undo step.
///
/// Only a table or a partitioned table can be changed: [`TableEdits::plan`] refuses a view, a
/// materialized view and a foreign table, which Postgres cannot hold with `LOCK TABLE`.
#[derive(Clone, Debug, PartialEq)]
pub struct TableEdits {
    table: ObjectRef,
    read: TableStructure,
    changes: Vec<Alter>,
    /// What each of `changes` goes by for as long as it is staged.
    ids: Vec<u64>,
    /// How many ids were given.
    given: u64,
}

impl TableEdits {
    /// No changes yet on `table`, whose structure was `read`. Read it on the session that commits:
    /// Postgres writes types and expressions by the session's `search_path`, so another session can
    /// describe the same table in other words, which [`commit`] takes for a change.
    pub fn new(table: ObjectRef, read: TableStructure) -> TableEdits {
        TableEdits {
            table,
            read,
            changes: Vec::new(),
            ids: Vec::new(),
            given: 0,
        }
    }

    pub fn table(&self) -> &ObjectRef {
        &self.table
    }

    /// The structure the changes are made on.
    pub fn read(&self) -> &TableStructure {
        &self.read
    }

    /// The staged changes. A [`Caution`] and a [`Change::Alter`](crate::changes::Change::Alter) name
    /// one by its index here.
    pub fn changes(&self) -> &[Alter] {
        &self.changes
    }

    /// A number for each of the staged changes, in their order. A change keeps its own until it is taken
    /// out, also when another takes its place or the changes are staged on another structure with
    /// [`onto`](TableEdits::onto).
    pub fn ids(&self) -> &[u64] {
        &self.ids
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Stages `change`, in the place of one that sets the same thing. Setting something back to what
    /// was read takes the change out. The other changes of a column that is dropped stay staged but
    /// are not written, so they are back when the drop is removed.
    pub fn stage(&mut self, change: Alter) {
        self.given += 1;
        self.put(change, self.given);
    }

    /// [`stage`](TableEdits::stage), under `id` when it takes no other's place.
    fn put(&mut self, change: Alter, id: u64) {
        let at = self.changes.iter().position(|earlier| change.replaces(earlier));
        match (at, change.changes_nothing(&self.table, &self.read)) {
            (Some(at), true) => drop(self.remove(at)),
            (Some(at), false) => self.changes[at] = change,
            (None, true) => {}
            (None, false) => {
                self.changes.push(change);
                self.ids.push(id);
            }
        }
    }

    /// The columns that were read, by the names they had, in the order they will have. One that is
    /// dropped keeps its place here.
    pub fn order(&self) -> Result<Vec<&str>, AlterError> {
        let wanted = self.changes.iter().find_map(|change| match change {
            Alter::OrderColumns(names) => Some(names.as_slice()),
            _ => None,
        });
        let wanted = wanted.unwrap_or_default();
        plan::unique_names(wanted.iter().map(String::as_str))?;
        match wanted.iter().find(|name| self.read.column(name).is_none()) {
            Some(unknown) => Err(AlterError::UnknownColumn(unknown.clone())),
            None => Ok(ordered(wanted, &self.read)),
        }
    }

    /// Changes the staged change at `at`, such as the name of a new column.
    pub fn change_mut(&mut self, at: usize) -> Option<&mut Alter> {
        self.changes.get_mut(at)
    }

    pub fn remove(&mut self, at: usize) -> Option<Alter> {
        if at >= self.changes.len() {
            return None;
        }
        self.ids.remove(at);
        Some(self.changes.remove(at))
    }

    pub fn clear(&mut self) {
        self.changes.clear();
        self.ids.clear();
    }
}

/// `names` with the other columns of `read` behind them.
fn ordered<'a>(names: &'a [String], read: &'a TableStructure) -> Vec<&'a str> {
    let read = read.columns.iter().map(|column| &column.name);
    let others = read.filter(|name| !names.contains(name));
    names.iter().chain(others).map(String::as_str).collect()
}
