//! What a database reports when a statement or a connection fails.

use std::fmt;

use crate::object::ObjectRef;

const PASSWORD_NOT_SENT: &str = "The server asks for a password, and Quary sent none";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbError {
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    /// Where in the statement the server points, as a character offset starting at 1.
    pub position: Option<u32>,
    /// Where the server points inside a query it ran on the statement's behalf, such as a
    /// function body, when [`Self::position`] does not say.
    pub internal: Option<Box<InternalPosition>>,
    /// The line of the rows sent to a `COPY … FROM stdin` that the server failed on, counted from 1.
    pub copy_line: Option<u32>,
    /// The five-character SQLSTATE code, when the database has one.
    pub sqlstate: Option<String>,
    /// The table the server says the error is about, which a trigger can make another than the one
    /// the statement wrote to.
    pub table: Option<ObjectRef>,
    /// The column the server says the error is about.
    pub column: Option<String>,
    /// The constraint a statement broke.
    pub constraint: Option<String>,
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

    /// The server asks for a password and the target it was reached with holds none.
    pub fn password_not_sent() -> DbError {
        DbError::new(PASSWORD_NOT_SENT)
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
    fn a_password_that_was_not_sent_is_told_from_one_the_server_refused() {
        assert!(DbError::password_not_sent().is_password_not_sent());
        assert!(!DbError::new("password authentication failed for user \"app\"").is_password_not_sent());
    }
}
