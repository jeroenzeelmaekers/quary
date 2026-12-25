//! Why an edit could not be staged or written as SQL.

use std::fmt;

use crate::query::{QueryError, RawWhereError, RowKey};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeError {
    /// The column is computed from others.
    Generated(String),
    /// The column is `GENERATED ALWAYS AS IDENTITY`.
    AlwaysIdentity(String),
    /// The text of the column's values does not say their type.
    LosesType(String),
    /// The column's value was not read, so a change of it could not be checked.
    NotRead(String),
    /// The row is staged to be deleted, so its cells cannot be edited.
    RowDeleted,
    /// The inserted row was removed.
    NoSuchInsert,
    EmptyExpression(String),
    /// SQL that would not stay one expression inside its statement.
    Expression {
        column: String,
        error: RawWhereError,
    },
    /// The row `taker` takes the key of `holder`, which can only change after it.
    KeysTraded {
        taker: RowKey,
        holder: RowKey,
    },
    /// The row `moved` starts to reference another of the table while the key of `renamed`, which may
    /// be the same row, changes, and the server clears references to a changed key.
    ReferenceCleared {
        moved: RowKey,
        renamed: RowKey,
    },
    /// A column that does not exist, a value or name SQL cannot carry, or a key of another identity.
    Query(QueryError),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangeError::Generated(column) => {
                write!(f, "\"{column}\" is computed by the server and cannot be edited")
            }
            ChangeError::AlwaysIdentity(column) => {
                write!(f, "\"{column}\" is always numbered by the server and cannot be edited")
            }
            ChangeError::LosesType(column) => write!(
                f,
                "\"{column}\" cannot be edited here: its text does not say the type of a value, which an edit would \
                 change; use SQL"
            ),
            ChangeError::NotRead(column) => write!(f, "the value of \"{column}\" is not loaded"),
            ChangeError::RowDeleted => f.write_str("the row is marked for deletion; restore it to edit it"),
            ChangeError::NoSuchInsert => f.write_str("the new row is no longer there"),
            ChangeError::EmptyExpression(column) => write!(f, "the expression for \"{column}\" is empty"),
            ChangeError::Expression { column, error } => write!(f, "the expression for \"{column}\" {error}"),
            ChangeError::KeysTraded { .. } => f.write_str(
                "a row takes the key of one that can only change after it; give one of them a free key and commit \
                     that first",
            ),
            ChangeError::ReferenceCleared { .. } => f.write_str(
                "this commit changes a key and sets a reference between rows of the table; the server clears \
                     references to a changed key, so commit the changed key first, then the reference",
            ),
            ChangeError::Query(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ChangeError {}

impl From<QueryError> for ChangeError {
    fn from(error: QueryError) -> ChangeError {
        ChangeError::Query(error)
    }
}
