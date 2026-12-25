//! What SQLite says went wrong, as the app shows it.

use rusqlite::{Error, ErrorCode};

use quary_core::error::DbError;

/// SQLite has no SQLSTATE. A broken constraint gets the standard's class for it, which a commit reads
/// to say that another order of the changes may work.
const CONSTRAINT: &str = "23000";
/// What Postgres gives for a lock that was waited for too long, which a commit of changes to a structure
/// reads to say that someone else is busy.
const LOCKED: &str = "55P03";
/// The standard's code for a statement that makes no sense here, as far as SQLite tells: a syntax error,
/// or a name of something that is not there.
const NOT_UNDERSTOOD: &str = "42000";

pub fn code(err: &Error) -> Option<ErrorCode> {
    match err {
        Error::SqliteFailure(cause, _) | Error::SqlInputError { error: cause, .. } => Some(cause.code),
        _ => None,
    }
}

pub fn is_busy(err: &Error) -> bool {
    matches!(code(err), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

/// Whether SQLite gives the error it has for a statement it makes no sense of.
pub fn is_not_understood(err: &Error) -> bool {
    match err {
        Error::SqliteFailure(cause, _) | Error::SqlInputError { error: cause, .. } => {
            cause.extended_code.get() & 0xFF == rusqlite::ffi::SQLITE_ERROR
        }
        _ => false,
    }
}

/// `err` without a position.
pub fn describe(err: &Error) -> DbError {
    let message = match err {
        Error::SqliteFailure(_, Some(message)) => message.clone(),
        Error::SqlInputError { msg, .. } => msg.clone(),
        other => other.to_string(),
    };
    let hint = match code(err) {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            Some("Another program, or another tab with an open transaction, is using the database.")
        }
        Some(ErrorCode::AuthorizationForStatementDenied) => Some(
            "A session on a database in memory names a file with its VFS: ATTACH 'file:/path/to/file.db?vfs=unix' AS other",
        ),
        Some(ErrorCode::ReadOnly) => Some("The file, or the folder it is in, can only be read."),
        _ => None,
    };
    let sqlstate = match code(err) {
        Some(ErrorCode::ConstraintViolation) => Some(CONSTRAINT),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Some(LOCKED),
        _ if is_not_understood(err) => Some(NOT_UNDERSTOOD),
        _ => None,
    };
    DbError {
        hint: hint.map(str::to_owned),
        sqlstate: sqlstate.map(str::to_owned),
        ..DbError::new(message)
    }
}

/// `err` with its position counted in `script`, of which SQLite was given the end.
pub fn located(err: &Error, script: &str) -> DbError {
    let position = match err {
        Error::SqlInputError { sql, offset, .. } => usize::try_from(*offset)
            .ok()
            .and_then(|offset| script.get(..script.len().checked_sub(sql.len())? + offset))
            .and_then(|before| u32::try_from(before.chars().count() + 1).ok()),
        _ => None,
    };
    DbError {
        position,
        ..describe(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: i32, message: &str) -> Error {
        Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(message.to_owned()))
    }

    #[test]
    fn a_position_counts_characters_from_the_start_of_the_script() {
        let script = "SELECT 'ü'; SELECT 'ü', nope";
        let rest = " SELECT 'ü', nope";
        let err = Error::SqlInputError {
            error: rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            msg: "no such column: nope".to_owned(),
            sql: rest.to_owned(),
            offset: 14,
        };
        let located = located(&err, script);
        assert_eq!(located.message, "no such column: nope");
        assert_eq!(located.position, Some(25));
    }

    #[test]
    fn a_lock_and_a_broken_constraint_say_what_they_are() {
        let busy = describe(&failure(rusqlite::ffi::SQLITE_BUSY, "database is locked"));
        assert_eq!(busy.message, "database is locked");
        assert!(busy.hint.is_some() && busy.sqlstate.as_deref() == Some("55P03"));
        let taken = describe(&failure(
            rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE,
            "UNIQUE constraint failed: t.id",
        ));
        assert_eq!(taken.sqlstate.as_deref(), Some("23000"));
        let unknown = describe(&failure(rusqlite::ffi::SQLITE_ERROR, "no such table: t"));
        assert_eq!(unknown.sqlstate.as_deref(), Some("42000"));
        let full = describe(&failure(rusqlite::ffi::SQLITE_FULL, "database or disk is full"));
        assert_eq!(full.sqlstate, None);
    }
}
