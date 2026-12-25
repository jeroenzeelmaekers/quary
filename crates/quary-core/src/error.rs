//! What a database reports when a statement or a connection fails.

use std::fmt;

use crate::object::ObjectRef;

const PASSWORD_NOT_SENT: &str = "The server asks for a password, and Quary sent none";

/// `read_only_sql_transaction`, in the SQL standard.
const READ_ONLY: &str = "25006";

/// `undefined_column`, as Postgres has it.
const MISSING_COLUMN: &str = "42703";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbError {
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    /// Where in the statement the server points, as a character offset starting at 1.
    pub position: Option<u32>,
    /// The five-character SQLSTATE code, when the database has one.
    pub sqlstate: Option<String>,
    /// What else the server says the error is about, seldom anything. It is boxed so that a result
    /// with an error in it stays small.
    pub at: Option<Box<ErrorPlace>>,
}

/// What a server names beside the statement it refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorPlace {
    /// The place inside a query it ran on the statement's behalf, such as a function body, when
    /// [`DbError::position`] does not say.
    pub internal: Option<InternalPosition>,
    /// The table, which a trigger can make another than the one the statement wrote to.
    pub table: Option<ObjectRef>,
    pub column: Option<String>,
    /// The constraint that was broken.
    pub constraint: Option<String>,
    /// The line of the rows sent to a `COPY … FROM stdin` that the server failed on, counted from 1.
    pub copy_line: Option<u32>,
}

/// A position in a query the server ran on a statement's behalf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalPosition {
    /// A character offset into [`Self::query`], starting at 1.
    pub position: u32,
    pub query: String,
}

impl DbError {
    pub fn new(message: impl Into<String>) -> DbError {
        DbError {
            message: message.into(),
            ..DbError::default()
        }
    }

    /// The same error, which the server says is about `at`.
    pub fn with_place(self, at: ErrorPlace) -> DbError {
        DbError {
            at: (at != ErrorPlace::default()).then(|| Box::new(at)),
            ..self
        }
    }

    pub fn internal(&self) -> Option<&InternalPosition> {
        self.at.as_ref()?.internal.as_ref()
    }

    pub fn table(&self) -> Option<&ObjectRef> {
        self.at.as_ref()?.table.as_ref()
    }

    pub fn column(&self) -> Option<&str> {
        self.at.as_ref()?.column.as_deref()
    }

    pub fn constraint(&self) -> Option<&str> {
        self.at.as_ref()?.constraint.as_deref()
    }

    pub fn copy_line(&self) -> Option<u32> {
        self.at.as_ref()?.copy_line
    }

    /// The server asks for a password and the target it was reached with holds none.
    pub fn password_not_sent() -> DbError {
        DbError::new(PASSWORD_NOT_SENT)
    }

    /// Whether the server refused to change data because the statement ran read-only.
    pub fn is_read_only_refusal(&self) -> bool {
        self.sqlstate.as_deref() == Some(READ_ONLY)
    }

    /// Whether the statement names a column the server does not know, as one does that was written before
    /// the table changed.
    pub fn is_missing_column(&self) -> bool {
        self.sqlstate.as_deref() == Some(MISSING_COLUMN)
    }

    pub fn is_password_not_sent(&self) -> bool {
        self.message == PASSWORD_NOT_SENT
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DbError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_displays_as_its_message() {
        let err = DbError {
            detail: Some("Key (id)=(1) already exists.".into()),
            sqlstate: Some("23505".into()),
            ..DbError::new("duplicate key value violates unique constraint")
        };
        assert_eq!(err.to_string(), "duplicate key value violates unique constraint");
        assert_eq!(err.hint, None);
        assert_eq!(err.position, None);
    }

    #[test]
    fn an_error_says_what_it_is_about_only_when_the_server_did() {
        let plain = DbError::new("deadlock detected");
        assert_eq!(plain.clone().with_place(ErrorPlace::default()), plain);
        assert_eq!((plain.internal(), plain.table()), (None, None));
        assert_eq!((plain.column(), plain.constraint()), (None, None));
        let named = plain.with_place(ErrorPlace {
            column: Some("name".into()),
            ..ErrorPlace::default()
        });
        assert_eq!((named.column(), named.constraint()), (Some("name"), None));
    }

    #[test]
    fn an_error_is_small_enough_to_return() {
        assert!(size_of::<DbError>() < 128, "put what is seldom there in `ErrorPlace`");
    }

    #[test]
    fn a_password_that_was_not_sent_is_told_from_one_the_server_refused() {
        assert!(DbError::password_not_sent().is_password_not_sent());
        assert!(!DbError::new("password authentication failed for user \"app\"").is_password_not_sent());
    }
}
