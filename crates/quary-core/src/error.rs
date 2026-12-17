//! What a database reports when a statement or a connection fails.

use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DbError {
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    /// Where in the statement the server points, as a character offset starting at 1.
    pub position: Option<u32>,
    /// The five-character SQLSTATE code, when the database has one.
    pub sqlstate: Option<String>,
}

impl DbError {
    pub fn new(message: impl Into<String>) -> DbError {
        DbError {
            message: message.into(),
            ..DbError::default()
        }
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
}
