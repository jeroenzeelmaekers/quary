//! Why a [`TableQuery`](super::TableQuery) could not be written as SQL.

use std::fmt;

use crate::query::filter::FilterOp;
use crate::query::raw::RawWhereError;
use crate::type_class::TypeClass;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryError {
    /// A filter or a sort names a column the query does not list.
    UnknownColumn(String),
    /// A table, schema or column name that is empty or holds a NUL character.
    InvalidName(String),
    /// "Any column" was asked for with an operator other than contains.
    AnyColumnNeedsContains(FilterOp),
    /// "Any column contains" on a query that lists no columns.
    NoColumnsToSearch,
    /// The operator was given the wrong number of values.
    WrongValues {
        column: String,
        op: FilterOp,
    },
    /// `IN` or `NOT IN` with nothing in the list.
    EmptyList {
        column: String,
    },
    /// A value the column's type cannot hold.
    InvalidValue {
        column: String,
        class: TypeClass,
        value: String,
    },
    /// A value holding a NUL character, which no SQL text can carry.
    NulInValue {
        column: String,
    },
    /// A row without a value in a column that addresses it.
    NullInRowKey {
        column: String,
    },
    /// A row key read for another identity than the one it is used with.
    WrongRowKey,
    /// An offset on a query without a limit.
    OffsetWithoutLimit,
    RawWhere(RawWhereError),
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryError::UnknownColumn(name) => write!(f, "there is no column \"{}\"", shortened(name)),
            QueryError::InvalidName(name) => write!(f, "\"{}\" is not a usable name", shortened(name)),
            QueryError::AnyColumnNeedsContains(op) => {
                write!(f, "any column can only be searched with contains, not {}", op.label())
            }
            QueryError::NoColumnsToSearch => f.write_str("there are no columns to search"),
            QueryError::WrongValues { column, op } => write!(
                f,
                "{} on \"{}\" needs {}",
                op.label(),
                shortened(column),
                op.operands().describe()
            ),
            QueryError::EmptyList { column } => {
                write!(f, "the list for \"{}\" is empty", shortened(column))
            }
            QueryError::InvalidValue { column, class, value } => write!(
                f,
                "\"{}\" is not {} for \"{}\"",
                shortened(value),
                expectation(*class),
                shortened(column)
            ),
            QueryError::NulInValue { column } => {
                write!(f, "the value for \"{}\" holds a NUL character", shortened(column))
            }
            QueryError::NullInRowKey { column } => {
                write!(f, "the row has no value in \"{}\" to find it by", shortened(column))
            }
            QueryError::WrongRowKey => f.write_str("the row's key does not fit the table's"),
            QueryError::OffsetWithoutLimit => f.write_str("an offset needs a limit"),
            QueryError::RawWhere(err) => write!(f, "the SQL filter {err}"),
        }
    }
}

impl std::error::Error for QueryError {}

impl From<RawWhereError> for QueryError {
    fn from(err: RawWhereError) -> QueryError {
        QueryError::RawWhere(err)
    }
}

fn expectation(class: TypeClass) -> &'static str {
    match class {
        TypeClass::Number => "a number",
        TypeClass::Bool => "true or false",
        TypeClass::Uuid => "a UUID",
        TypeClass::DateTime => "a date or time",
        TypeClass::Json => "JSON",
        _ => "a value",
    }
}

fn shortened(text: &str) -> String {
    const SHOWN: usize = 60;
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    if text.chars().count() <= SHOWN {
        text.chars().map(clean).collect()
    } else {
        text.chars().take(SHOWN).map(clean).chain(['…']).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_column_and_the_value() {
        let err = QueryError::InvalidValue {
            column: "id".into(),
            class: TypeClass::Number,
            value: "abc".into(),
        };
        assert_eq!(err.to_string(), "\"abc\" is not a number for \"id\"");
        assert_eq!(
            QueryError::UnknownColumn("nope".into()).to_string(),
            "there is no column \"nope\""
        );
        assert_eq!(
            QueryError::WrongValues {
                column: "id".into(),
                op: FilterOp::Between
            }
            .to_string(),
            "between on \"id\" needs two values"
        );
        assert_eq!(
            QueryError::RawWhere(RawWhereError::Comment).to_string(),
            "the SQL filter holds a comment"
        );
    }

    #[test]
    fn a_long_or_multi_line_value_is_shortened_in_the_message() {
        let err = QueryError::InvalidValue {
            column: "id".into(),
            class: TypeClass::Uuid,
            value: format!("line\nbreak{}", "x".repeat(10_000)),
        };
        let message = err.to_string();
        assert!(message.chars().count() < 120, "{message}");
        assert!(!message.contains('\n'));
        assert!(message.contains('…'));
    }
}
