//! What DuckDB says went wrong, as the app shows it.
//!
//! An error is text that starts with its kind, `Binder Error: `. Errors of a statement go on with an
//! object in JSON, since the engine is told to write them so; errors of opening a file go on as text.

use std::path::Path;

use quary_core::error::DbError;

/// DuckDB has no SQLSTATE. A broken constraint gets the standard's class for it, which a commit reads to
/// say that another order of the changes may work.
const CONSTRAINT: &str = "23000";
const KIND_ENDS: &str = " Error: ";
const NOT_ALLOWED: &str = "Quary keeps SQL in this database away from other files and the network. Add \
                           ?external_access=true to its URL to allow it.";
const ROWS_ONLY: &str = "Quary opens a Parquet or CSV file away from other files and the network. Open :memory: to \
                         query several files.";

struct Reported {
    kind: String,
    message: String,
    /// The byte in the script that DuckDB points at, counted from 0.
    offset: Option<usize>,
}

fn read(text: &str) -> Reported {
    let (kind, rest) = text.split_once(KIND_ENDS).unwrap_or(("", text));
    let fields = serde_json::from_str::<serde_json::Value>(rest).ok();
    let field = |name: &str| fields.as_ref()?.get(name)?.as_str().map(str::to_owned);
    Reported {
        kind: kind.to_owned(),
        message: field("exception_message").unwrap_or_else(|| rest.to_owned()),
        offset: field("position").and_then(|offset| offset.parse().ok()),
    }
}

/// The error that `text` is, with its position counted in `script`.
pub fn describe(text: &str, script: &str) -> DbError {
    let Reported { kind, message, offset } = read(text);
    let position = offset
        .and_then(|offset| script.get(..offset))
        .and_then(|before| u32::try_from(before.chars().count() + 1).ok());
    DbError {
        position,
        hint: (kind == "Permission").then(|| NOT_ALLOWED.to_owned()),
        sqlstate: (kind == "Constraint").then(|| CONSTRAINT.to_owned()),
        ..DbError::new(message)
    }
}

/// `err` of a session on a file of rows, whose URL cannot allow more.
pub fn in_a_file_of_rows(err: DbError) -> DbError {
    match err.hint.as_deref() {
        Some(NOT_ALLOWED) => DbError {
            hint: Some(ROWS_ONLY.to_owned()),
            ..err
        },
        _ => err,
    }
}

/// Whether a database stopped for good: all that the engine has open, or one whose checkpoint failed.
pub fn is_fatal(text: &str) -> bool {
    let reported = read(text);
    reported.kind.eq_ignore_ascii_case("FATAL") || reported.message.contains("has been invalidated")
}

/// Why the file at `path` did not open. `version` is the DuckDB that tried.
pub fn not_opened(text: &str, path: &Path, version: &str) -> DbError {
    let message = read(text).message;
    let shown = path.display();
    let with_hint = |what: String, hint: String| DbError {
        detail: Some(message.clone()),
        hint: Some(hint),
        ..DbError::new(what)
    };
    if message.contains("Could not set lock") {
        let hint = if message.contains("read-only mode") {
            "The other program only reads it, so ?mode=ro in the URL opens it here too."
        } else {
            "While a program has a DuckDB file open for writing, no other can open it, also not to read it. Close it \
             there, or open it in every program for reading only, here with ?mode=ro in the URL."
        };
        return with_hint(format!("{shown} is in use by another program"), hint.to_owned());
    }
    if message.contains("storage version") {
        return with_hint(
            format!("{shown} was written by a version of DuckDB that this one cannot read"),
            format!(
                "Quary has DuckDB {version}. Open the file with the DuckDB that wrote it, and copy it to a file with an \
                 older format: ATTACH 'copy.duckdb' (STORAGE_VERSION 'v1.0.0')."
            ),
        );
    }
    if message.contains("not a valid DuckDB database file") {
        return DbError::new(format!("{shown} is not a DuckDB database"));
    }
    if message.contains("Permission denied") {
        return with_hint(
            format!("{shown} cannot be opened for writing"),
            "Add ?mode=ro to its URL to open it for reading only.".to_owned(),
        );
    }
    DbError::new(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_counts_characters_from_the_start_of_the_script() {
        let script = "SELECT 'ü'; SELECT nope";
        let text = "Binder Error: {\"exception_type\":\"Binder\",\"exception_message\":\"Referenced column \\\"nope\\\" \
                    not found\",\"position\":\"20\"}";
        let err = describe(text, script);
        assert_eq!(err.message, "Referenced column \"nope\" not found");
        assert_eq!(err.position, Some(20));
        assert_eq!((err.sqlstate, err.hint), (None, None));
        assert_eq!(describe(text, "short").position, None);
    }

    #[test]
    fn a_broken_constraint_and_a_refused_file_say_what_they_are() {
        let taken = "Constraint Error: {\"exception_type\":\"Constraint\",\"exception_message\":\"Duplicate key\"}";
        assert_eq!(describe(taken, "").sqlstate.as_deref(), Some("23000"));
        let refused =
            "Permission Error: {\"exception_type\":\"Permission\",\"exception_message\":\"Cannot access file\"}";
        let refused = describe(refused, "");
        assert_eq!(refused.message, "Cannot access file");
        assert!(
            refused
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains("external_access"))
        );
        let of_rows = in_a_file_of_rows(refused).hint.unwrap_or_default();
        assert!(
            of_rows.contains(":memory:") && !of_rows.contains("external_access"),
            "{of_rows}"
        );
        assert_eq!(in_a_file_of_rows(describe(taken, "")), describe(taken, ""));
    }

    #[test]
    fn text_that_is_no_json_is_the_message() {
        assert_eq!(describe("IO Error: no space left", "").message, "no space left");
        assert_eq!(describe("something else", "").message, "something else");
        assert!(is_fatal("FATAL Error: {\"exception_message\":\"invalidated\"}"));
        assert!(!is_fatal("Binder Error: {}"));
        assert!(is_fatal(
            "IO Error: {\"exception_message\":\"Checkpoint failed for database \\\"shop\\\". The database has been \
             invalidated. Original error: No space left on device\"}"
        ));
    }

    #[test]
    fn a_file_that_does_not_open_says_why_and_what_to_do() {
        let path = Path::new("/data/shop.duckdb");
        let writer = "IO Error: Could not set lock on file \"/data/shop.duckdb\": Conflicting lock is held in duckdb \
                      (PID 42). See also https://duckdb.org/docs/current/connect/concurrency";
        let locked = not_opened(writer, path, "2.0.1");
        assert_eq!(locked.message, "/data/shop.duckdb is in use by another program");
        assert!(locked.detail.is_some_and(|detail| detail.contains("PID 42")));
        assert!(locked.hint.is_some_and(|hint| hint.contains("no other can open it")));

        let reader = "IO Error: Could not set lock on file \"/data/shop.duckdb\": Conflicting lock is held in duckdb \
                      (PID 42). However, you would be able to open this database in read-only mode, e.g. by using the \
                      -readonly parameter in the CLI";
        let hint = not_opened(reader, path, "2.0.1").hint;
        assert!(hint.is_some_and(|hint| hint.contains("only reads it")));

        for newer in [
            "IO Error: Trying to read a database file with storage version number 999, but we can only read storage \
             versions between 64 and 70.",
            "Invalid Input Error: Error opening \"/data/shop.duckdb\": file was written with a storage version greater \
             than the latest version supported by this DuckDB instance.",
        ] {
            let newer = not_opened(newer, path, "2.0.1");
            assert!(newer.message.contains("cannot read"), "{newer:?}");
            assert!(newer.hint.is_some_and(|hint| hint.contains("DuckDB 2.0.1")));
        }

        let other = "IO Error: The file \"/data/shop.duckdb\" exists, but it is not a valid DuckDB database file!";
        assert_eq!(
            not_opened(other, path, "2.0.1").message,
            "/data/shop.duckdb is not a DuckDB database"
        );
        let denied = "IO Error: Cannot open file \"/data/shop.duckdb\": Permission denied";
        assert!(
            not_opened(denied, path, "2.0.1")
                .hint
                .is_some_and(|hint| hint.contains("?mode=ro"))
        );
    }
}
