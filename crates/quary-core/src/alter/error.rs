//! Why changes to a structure cannot be written as SQL.

use std::fmt;

use crate::dialect::NameLimit;
use crate::query::RawWhereError;

use super::Unsupported;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlterError {
    /// The table has no such column, or will not have it any more.
    UnknownColumn(String),
    /// The table has no such key, check or index.
    Unknown(String),
    /// Two columns would have the same name.
    DuplicateColumn(String),
    /// A name that is empty or holds a NUL character.
    InvalidName(String),
    /// A longer name than the database keeps, which would cut or refuse it.
    NameTooLong {
        name: String,
        most: NameLimit,
    },
    /// A key, an index or a table without columns.
    NoColumns,
    /// A foreign key with another number of columns than it references.
    ReferencedColumns,
    /// The table already has a primary key that is not dropped.
    SecondPrimaryKey,
    /// The index belongs to a key, which has to be dropped instead.
    IndexOfKey(String),
    /// The server gives the column its values, so it cannot have what was asked: a default, or a
    /// conversion of a computed value.
    ServerValue(String),
    /// Something that is not the name of a type.
    Type {
        column: String,
        type_name: String,
    },
    EmptyExpression(String),
    /// SQL that would not stay one expression inside its statement. `what` it is for.
    Expression {
        what: String,
        error: RawWhereError,
    },
    /// A comment that holds a NUL character.
    NulInComment,
    /// SQL that computes values to keep, which uses a name that goes to another column in the same
    /// commit. `what` it is for.
    MovedName {
        what: String,
        name: String,
    },
    /// As [`AlterError::MovedName`], but the SQL uses `through`, which can read any column: the table's own
    /// name, or one written with escapes.
    MayUseMovedName {
        what: String,
        through: String,
    },
    /// SQL or a new column that uses the name of a column that is renamed in the same commit, where the
    /// database makes the table again before it renames. `what` it is.
    Renamed {
        what: String,
        name: String,
    },
    /// Something that goes, or is made again, while something else that cannot go along uses it, or may.
    StillUsed {
        what: String,
        by: String,
    },
    /// The statement that created the table holds something nobody here can read, so a table made again
    /// from it could lose that. `near` is where.
    NotUnderstood {
        near: String,
    },
    /// What was read is a view or a table of another server, whose structure is not changed here.
    NotATable,
    /// A table without a schema, on a database that has them: it would go by the search path.
    NoSchema(String),
    /// The database cannot make the staged change at `change`, `None` for a new table.
    Unsupported {
        change: Option<usize>,
        error: Unsupported,
    },
}

impl fmt::Display for AlterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AlterError::UnknownColumn(name) => write!(f, "there is no column \"{name}\""),
            AlterError::Unknown(name) => write!(f, "the table has no \"{name}\""),
            AlterError::DuplicateColumn(name) => write!(f, "two columns would be called \"{name}\""),
            AlterError::InvalidName(name) => write!(f, "\"{}\" is not a usable name", name.replace('\0', "")),
            AlterError::NameTooLong { name, most } => {
                write!(f, "\"{name}\" is too long: a name has at most {most}")
            }
            AlterError::NoColumns => f.write_str("choose at least one column"),
            AlterError::ReferencedColumns => f.write_str("a foreign key needs as many columns as it references"),
            AlterError::SecondPrimaryKey => f.write_str("the table already has a primary key; drop that one too"),
            AlterError::IndexOfKey(name) => write!(f, "the index \"{name}\" belongs to a key; drop the key instead"),
            AlterError::ServerValue(column) => {
                write!(
                    f,
                    "the server gives \"{column}\" its values, so they cannot be set here"
                )
            }
            AlterError::Type { column, type_name } => {
                write!(f, "\"{type_name}\" is not a type \"{column}\" can have")
            }
            AlterError::EmptyExpression(what) => write!(f, "{what} is empty"),
            AlterError::Expression { what, error } => write!(f, "{what} {error}"),
            AlterError::NulInComment => f.write_str("a comment cannot hold a NUL character"),
            AlterError::MovedName { what, name } => write!(
                f,
                "{what} uses the name \"{name}\", which goes to another column in the same commit; commit the new \
                 names first"
            ),
            AlterError::MayUseMovedName { what, through } => write!(
                f,
                "{what} uses {through}, which can read a name that goes to another column in the same commit; commit \
                 the new names first"
            ),
            AlterError::Renamed { what, name } => write!(
                f,
                "{what} uses the name \"{name}\" of a column that is renamed in the same commit; commit the new name \
                 first"
            ),
            AlterError::StillUsed { what, by } => write!(f, "{by} may use {what}, so drop or change it first"),
            AlterError::NotUnderstood { near } => write!(
                f,
                "the table has to be made again for this, but Quary does not understand its definition near {near}, \
                 so nothing is changed"
            ),
            AlterError::NotATable => {
                f.write_str("only the structure of a table can be changed here, not of a view or a foreign table")
            }
            AlterError::NoSchema(name) => write!(f, "say which schema \"{name}\" is in"),
            AlterError::Unsupported { error, .. } => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AlterError {}
