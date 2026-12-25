//! Which database a target names, and how to open it.
//!
//! A path only ever opens a file that exists, so a typing error never leaves an empty database behind;
//! `?mode=rwc` is the choice to create one. A file that cannot be written opens for reading.
//!
//! `:memory:` is one database for all sessions of the process, since a window has several, and it is
//! gone when the last of them closes. [`shared_memory`] names others.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rusqlite::ffi::SQLITE_ATTACH;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, ErrorCode, OpenFlags};

use quary_core::connection::parse_connection_url;
use quary_core::driver::{ConnectionTarget, DriverKind};
use quary_core::error::DbError;

use crate::error::{code, describe, is_busy};

const SCHEME: &str = "sqlite:";
const MEMORY: &str = ":memory:";
/// The VFS that keeps a database whose name starts with a slash for every connection that asks for it.
const MEMORY_VFS: &str = "memdb";
const COPY_WITH_LOG: &str = "Copy the file, with the -wal or -journal file beside it, to a folder you can write to, \
                             and open the copy.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    place: Place,
    access: Access,
    /// Read the file as if nothing ever changed it: without locks and without its write-ahead log.
    immutable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    File(PathBuf),
    Memory(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    ReadOnly,
    ReadWrite,
    Create,
}

/// A database in memory that every session with the same `name` shares, until the last one closes.
/// `name` is made of letters, digits, `-` and `_`.
pub fn shared_memory(name: &str) -> ConnectionTarget {
    ConnectionTarget::new(format!("{SCHEME}{MEMORY}?name={name}"))
}

/// Whether `target` can be read, without opening it.
pub fn check(target: &ConnectionTarget) -> Result<(), DbError> {
    parse(target.as_str()).map(|_| ())
}

/// Reads a `sqlite:` URL or a path. No error repeats the value of an option.
pub fn parse(target: &str) -> Result<Target, DbError> {
    let is_url = target
        .get(..SCHEME.len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(SCHEME));
    if !is_url {
        return Ok(Target {
            place: place(target)?,
            access: Access::ReadWrite,
            immutable: false,
        });
    }
    let parsed = parse_connection_url(target).map_err(|err| DbError::new(err.message))?;
    if parsed.config.driver != DriverKind::Sqlite {
        return Err(DbError::new("this is not the URL of a SQLite database"));
    }
    let mut target = Target {
        place: place(parsed.config.database.as_deref().unwrap_or_default())?,
        access: Access::ReadWrite,
        immutable: false,
    };
    for (option, value) in &parsed.config.options {
        match (option.as_str(), value.as_str(), &mut target.place) {
            ("name", name, Place::Memory(memory)) if is_name(name) => *memory = name.to_owned(),
            ("cache", "shared" | "private", _) => {}
            ("mode", "ro", Place::File(_)) => target.access = Access::ReadOnly,
            ("mode", "rw", Place::File(_)) => target.access = Access::ReadWrite,
            ("mode", "rwc", Place::File(_)) => target.access = Access::Create,
            ("immutable", "1" | "true", Place::File(_)) => target.immutable = true,
            ("immutable", "0" | "false", Place::File(_)) => target.immutable = false,
            ("mode" | "immutable", _, Place::File(_)) => {
                return Err(DbError::new(format!(
                    "the option {option} has an unknown value; use mode=ro, mode=rw, mode=rwc or immutable=1"
                )));
            }
            _ => {
                return Err(DbError::new(format!(
                    "Quary does not know the option {option} for this database; a file takes mode and immutable"
                )));
            }
        }
    }
    Ok(target)
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// `path` with `~` as the home folder and from the current folder when it is relative.
fn place(path: &str) -> Result<Place, DbError> {
    let path = path.trim();
    if path == MEMORY {
        return Ok(Place::Memory("memory".to_owned()));
    }
    if path.is_empty() {
        return Err(DbError::new("no database file is given"));
    }
    if path.contains('\0') {
        return Err(DbError::new("the path of the database file holds a NUL character"));
    }
    let under_home = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            std::env::home_dir().map(|home| home.join(rest.trim_start_matches('/')))
        }
        _ => None,
    };
    let path = under_home.unwrap_or_else(|| PathBuf::from(path));
    std::path::absolute(&path)
        .map(Place::File)
        .map_err(|err| DbError::new(format!("{} is not a path: {err}", path.display())))
}

impl Target {
    /// What the database is called: its file, or `:memory:`.
    pub fn name(&self) -> String {
        match &self.place {
            Place::Memory(_) => MEMORY.to_owned(),
            Place::File(path) => path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
        }
    }

    pub fn open(&self) -> Result<Connection, DbError> {
        match &self.place {
            Place::Memory(name) => open_memory(name).map_err(|err| describe(&err)),
            Place::File(path) => {
                self.check_file(path)?;
                if let Some(log) = log_beside(path).filter(|_| self.immutable) {
                    return Err(DbError {
                        hint: Some(COPY_WITH_LOG.to_owned()),
                        ..DbError::new(format!(
                            "{} was not opened with ?immutable=1: that would leave out the changes in {}",
                            path.display(),
                            log.display()
                        ))
                    });
                }
                if self.access == Access::Create {
                    make_file(path)?;
                }
                self.open_file(path).map_err(|err| match code(&err) {
                    Some(ErrorCode::CannotOpen) => DbError {
                        hint: Some("Check that you may read the file and write to its folder.".to_owned()),
                        ..DbError::new(format!("{} cannot be opened", path.display()))
                    },
                    _ => explain(path, &err),
                })
            }
        }
    }

    /// Never with the flag that lets SQLite make a file: an `ATTACH` on the session would inherit it.
    fn open_file(&self, path: &Path) -> rusqlite::Result<Connection> {
        let access = match self.access {
            Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
            _ if self.immutable => OpenFlags::SQLITE_OPEN_READ_ONLY,
            Access::ReadWrite | Access::Create => OpenFlags::SQLITE_OPEN_READ_WRITE,
        };
        let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        if self.immutable {
            return Connection::open_with_flags(immutable_uri(path), flags | OpenFlags::SQLITE_OPEN_URI);
        }
        Connection::open_with_flags(path, flags)
    }

    /// Refuses what SQLite would report as a database it cannot open, or would wait on. It only asks
    /// about the file: closing a file that was opened next to SQLite drops the locks of every session
    /// of this process that has it open.
    fn check_file(&self, path: &Path) -> Result<(), DbError> {
        let shown = path.display();
        match std::fs::metadata(path) {
            Ok(file) if file.is_dir() => Err(DbError::new(format!("{shown} is a folder, not a SQLite database"))),
            Ok(file) if !file.is_file() => Err(DbError::new(format!("{shown} is not a file"))),
            Ok(_) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound && self.access == Access::Create && !self.immutable => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Err(DbError {
                hint: Some("Quary only opens a file that exists. Add ?mode=rwc to its URL to create it.".to_owned()),
                ..DbError::new(format!("there is no file {shown}"))
            }),
            Err(err) => Err(DbError::new(format!("{shown} cannot be opened: {err}"))),
        }
    }

    /// Reads the first page, which opening does not do: a file that is no database, or one that is
    /// locked, only shows then.
    pub fn check_open(&self, conn: &Connection) -> Result<(), DbError> {
        conn.query_row("PRAGMA schema_version", (), |_| Ok(()))
            .map_err(|err| match &self.place {
                Place::File(path) => explain(path, &err),
                Place::Memory(_) => describe(&err),
            })
    }
}

/// The write-ahead log or the journal beside the file, which holds changes the file itself lacks or has
/// only in part. SQLite looks for it beside the file a link points at.
fn log_beside(path: &Path) -> Option<PathBuf> {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    ["-wal", "-journal"]
        .into_iter()
        .map(|suffix| {
            let mut name = path.clone().into_os_string();
            name.push(suffix);
            PathBuf::from(name)
        })
        .find(|log| std::fs::metadata(log).is_ok_and(|log| log.len() > 0))
}

/// `err` from the first read of the file at `path`.
fn explain(path: &Path, err: &rusqlite::Error) -> DbError {
    let shown = path.display();
    let described = describe(err);
    let (message, hint) = match code(err) {
        Some(ErrorCode::NotADatabase) => (
            format!("{shown} is not a SQLite database, or it is encrypted"),
            "Quary cannot open encrypted SQLite databases.",
        ),
        _ if is_busy(err) => (
            format!("{shown} is locked by another program"),
            "Try again when the other program is done with it.",
        ),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly) if log_beside(path).is_some() => (
            format!("{shown} cannot be opened: {}", described.message),
            COPY_WITH_LOG,
        ),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly) => (
            format!("{shown} cannot be opened: {}", described.message),
            "A database with a write-ahead log can only be read where SQLite may write next to it. When nothing \
             changes the file, add ?immutable=1 to its URL.",
        ),
        _ => return described,
    };
    DbError {
        hint: Some(hint.to_owned()),
        ..DbError::new(message)
    }
}

/// SQLite would look for the file of an `ATTACH` or a `VACUUM INTO` among the databases in memory too,
/// and find an empty one. Such a statement is refused unless it names the VFS that has the files.
fn open_memory(name: &str) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open_with_flags_and_vfs(
        format!("/quary-{name}"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        MEMORY_VFS,
    )?;
    conn.authorizer(Some(|context: AuthContext<'_>| match context.action {
        AuthAction::Attach { filename } if filename.is_empty() || filename == MEMORY || filename.contains("vfs=") => {
            Authorization::Allow
        }
        AuthAction::Attach { .. }
        | AuthAction::Unknown {
            code: SQLITE_ATTACH, ..
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))?;
    Ok(conn)
}

/// Makes an empty file, which SQLite takes for a new database, unless there is a file already.
fn make_file(path: &Path) -> Result<(), DbError> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(DbError::new(format!("{} cannot be created: {err}", path.display()))),
    }
}

/// The path as a URI, with every byte that means something in one written as its code.
fn immutable_uri(path: &Path) -> String {
    let mut uri = "file://".to_owned();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, access: Access, immutable: bool) -> Target {
        Target {
            place: Place::File(path.into()),
            access,
            immutable,
        }
    }

    #[test]
    fn a_url_or_a_path_names_a_file() {
        for (target, expected) in [
            ("/data/a b.db", file("/data/a b.db", Access::ReadWrite, false)),
            (
                "sqlite:///data/a%20b.db",
                file("/data/a b.db", Access::ReadWrite, false),
            ),
            (
                "sqlite:///data/a.db?mode=ro",
                file("/data/a.db", Access::ReadOnly, false),
            ),
            (
                "sqlite:///data/a.db?mode=rwc",
                file("/data/a.db", Access::Create, false),
            ),
            (
                "sqlite:///data/a.db?immutable=1&cache=shared",
                file("/data/a.db", Access::ReadWrite, true),
            ),
        ] {
            assert_eq!(parse(target), Ok(expected), "{target}");
        }
    }

    #[test]
    fn a_relative_path_and_the_home_folder_become_whole_paths() {
        for target in ["a.db", "~/a.db", "sqlite:a.db", "sqlite:~/a.db"] {
            let Ok(Target {
                place: Place::File(path),
                ..
            }) = parse(target)
            else {
                panic!("{target} is a file");
            };
            assert!(path.is_absolute() && path.ends_with("a.db"), "{}", path.display());
            assert!(!path.to_string_lossy().contains('~'), "{}", path.display());
        }
    }

    #[test]
    fn memory_is_shared_by_its_name() {
        let name = |target: &str| parse(target).map(|target| target.place);
        assert_eq!(name("sqlite::memory:"), Ok(Place::Memory("memory".to_owned())));
        assert_eq!(name(":memory:"), name("sqlite::memory:"));
        let demo = shared_memory("demo-1");
        assert_eq!(name(demo.as_str()), Ok(Place::Memory("demo-1".to_owned())));
        assert!(check(&demo).is_ok());
    }

    #[test]
    fn an_option_that_is_not_known_is_named_without_its_value() {
        for target in [
            "sqlite:///data/a.db?mode=hunter2",
            "sqlite:///data/a.db?vfs=hunter2",
            "sqlite:///data/a.db?key=hunter2",
            "sqlite::memory:?mode=hunter2",
            "sqlite::memory:?name=hunter2/x",
            "sqlite:///data/a.db?name=hunter2",
        ] {
            let err = parse(target).expect_err("the option is refused");
            assert!(!format!("{err:?}").contains("hunter2"), "{err:?}");
        }
        for target in ["", "sqlite:", "a\0b"] {
            assert!(parse(target).is_err(), "{target:?}");
        }
    }

    #[test]
    fn a_path_in_a_uri_keeps_its_question_marks_and_percent_signs() {
        assert_eq!(
            immutable_uri(Path::new("/data/50% é?.db")),
            "file:///data/50%25%20%C3%A9%3F.db?immutable=1"
        );
    }
}
