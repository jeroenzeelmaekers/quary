//! Which database a target names, and what its sessions may reach.
//!
//! A path only ever opens a file that exists, so a typing error never leaves an empty database behind;
//! `?mode=rwc` is the choice to create one. A Parquet, CSV or TSV file opens as a view in a database in
//! memory.
//!
//! A file can hold views and macros that read other files or the network, written by whoever made it, so
//! SQL in it stays inside it unless `?external_access=true` says otherwise. `:memory:` holds nothing its
//! user did not write, and may read files from the start.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use quary_core::connection::parse_connection_url;
use quary_core::driver::{ConnectionTarget, DriverKind};
use quary_core::error::DbError;

const SCHEME: &str = "duckdb:";
const MEMORY: &str = ":memory:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub place: Place,
    pub access: Access,
    /// Whether SQL may read and write other files, and use the network.
    pub external: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    File(PathBuf),
    /// One database for every session of the process that gives the same name.
    Memory(String),
    /// A file of rows to query.
    Data(PathBuf, Format),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Parquet,
    /// Text whose separator DuckDB finds out itself.
    Csv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
    Create,
}

impl Format {
    fn of(path: &Path) -> Option<Format> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "parquet" => Some(Format::Parquet),
            "csv" | "tsv" => Some(Format::Csv),
            _ => None,
        }
    }

    /// The table function that reads the file.
    pub fn reader(self) -> &'static str {
        match self {
            Format::Parquet => "read_parquet",
            Format::Csv => "read_csv",
        }
    }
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

/// Reads a `duckdb:` URL or a path. No error repeats the value of an option.
pub fn parse(target: &str) -> Result<Target, DbError> {
    let is_url = target
        .get(..SCHEME.len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(SCHEME));
    if !is_url {
        return Ok(Target::at(place(target)?));
    }
    let parsed = parse_connection_url(target).map_err(|err| DbError::new(err.message))?;
    if parsed.config.driver != DriverKind::DuckDb {
        return Err(DbError::new("this is not the URL of a DuckDB database"));
    }
    let mut target = Target::at(place(parsed.config.database.as_deref().unwrap_or_default())?);
    for (option, value) in &parsed.config.options {
        match (option.as_str(), value.as_str(), &mut target.place) {
            ("name", name, Place::Memory(memory)) if is_name(name) => *memory = name.to_owned(),
            ("mode", "ro", Place::File(_)) => target.access = Access::ReadOnly,
            ("mode", "rw", Place::File(_)) => target.access = Access::ReadWrite,
            ("mode", "rwc", Place::File(_)) => target.access = Access::Create,
            ("external_access", "true" | "1", Place::File(_) | Place::Memory(_)) => target.external = true,
            ("external_access", "false" | "0", Place::File(_) | Place::Memory(_)) => target.external = false,
            ("mode", _, Place::File(_)) | ("external_access", _, Place::File(_) | Place::Memory(_)) => {
                return Err(DbError::new(format!(
                    "the option {option} has an unknown value; use mode=ro, mode=rw, mode=rwc or external_access=true"
                )));
            }
            _ => {
                return Err(DbError::new(format!(
                    "Quary does not know the option {option} for this database; a file takes mode and external_access"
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
    let path =
        std::path::absolute(&path).map_err(|err| DbError::new(format!("{} is not a path: {err}", path.display())))?;
    Ok(match Format::of(&path) {
        Some(format) => Place::Data(path, format),
        None => Place::File(path),
    })
}

impl Target {
    fn at(place: Place) -> Target {
        Target {
            external: matches!(place, Place::Memory(_)),
            access: Access::ReadWrite,
            place,
        }
    }

    /// What the database is called: its file, or `:memory:`.
    pub fn name(&self) -> String {
        match &self.place {
            Place::Memory(_) => MEMORY.to_owned(),
            Place::File(path) | Place::Data(path, _) => path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
        }
    }

    /// Refuses a path where there is nothing to open. It only asks about the file: closing a file that
    /// was opened next to DuckDB drops the lock that DuckDB holds on it.
    pub fn check_file(&self) -> Result<(), DbError> {
        let (Place::File(path) | Place::Data(path, _)) = &self.place else {
            return Ok(());
        };
        let shown = path.display();
        match std::fs::metadata(path) {
            Ok(file) if file.is_dir() => Err(DbError::new(format!("{shown} is a folder, not a DuckDB database"))),
            Ok(file) if !file.is_file() => Err(DbError::new(format!("{shown} is not a file"))),
            Ok(_) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound && self.access == Access::Create => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Err(DbError {
                hint: matches!(self.place, Place::File(_))
                    .then(|| "Quary only opens a file that exists. Add ?mode=rwc to its URL to create it.".to_owned()),
                ..DbError::new(format!("there is no file {shown}"))
            }),
            Err(err) => Err(DbError::new(format!("{shown} cannot be opened: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, access: Access, external: bool) -> Target {
        Target {
            place: Place::File(path.into()),
            access,
            external,
        }
    }

    #[test]
    fn a_url_or_a_path_names_a_file() {
        for (target, expected) in [
            ("/data/a b.duckdb", file("/data/a b.duckdb", Access::ReadWrite, false)),
            (
                "duckdb:///data/a%20b.db",
                file("/data/a b.db", Access::ReadWrite, false),
            ),
            (
                "duckdb:///data/a.duckdb?mode=ro",
                file("/data/a.duckdb", Access::ReadOnly, false),
            ),
            (
                "duckdb:///data/a.duckdb?mode=rwc&external_access=true",
                file("/data/a.duckdb", Access::Create, true),
            ),
        ] {
            assert_eq!(parse(target), Ok(expected), "{target}");
        }
    }

    #[test]
    fn a_file_of_rows_is_told_by_its_extension() {
        for (target, format) in [
            ("/data/sales.parquet", Format::Parquet),
            ("duckdb:///data/sales.CSV", Format::Csv),
            ("/data/sales.tsv", Format::Csv),
        ] {
            let parsed = parse(target).expect("a data file");
            assert!(
                matches!(parsed.place, Place::Data(_, found) if found == format),
                "{target}"
            );
            assert!(!parsed.external, "{target}");
        }
        assert!(parse("duckdb:///data/sales.csv?mode=rwc").is_err());
        assert!(parse("duckdb:///data/sales.csv?external_access=true").is_err());
    }

    #[test]
    fn memory_is_shared_by_its_name_and_may_read_files() {
        let name = |target: &str| parse(target).map(|target| target.place);
        assert_eq!(name("duckdb::memory:"), Ok(Place::Memory("memory".to_owned())));
        assert_eq!(name(":memory:"), name("duckdb::memory:"));
        let demo = shared_memory("demo-1");
        assert_eq!(name(demo.as_str()), Ok(Place::Memory("demo-1".to_owned())));
        assert!(check(&demo).is_ok());
        let external = |target: &str| parse(target).map(|target| target.external);
        assert_eq!(external("duckdb::memory:"), Ok(true));
        assert_eq!(external("duckdb::memory:?external_access=false"), Ok(false));
    }

    #[test]
    fn an_option_that_is_not_known_is_named_without_its_value() {
        for target in [
            "duckdb:///data/a.duckdb?mode=hunter2",
            "duckdb:///data/a.duckdb?external_access=hunter2",
            "duckdb:///data/a.duckdb?threads=hunter2",
            "duckdb:///data/a.duckdb?key=hunter2",
            "duckdb::memory:?mode=hunter2",
            "duckdb::memory:?name=hunter2/x",
        ] {
            let err = parse(target).expect_err("the option is refused");
            assert!(!format!("{err:?}").contains("hunter2"), "{err:?}");
        }
        for target in ["", "duckdb:", "a\0b"] {
            assert!(parse(target).is_err(), "{target:?}");
        }
    }

    #[test]
    fn a_file_that_is_not_there_is_only_made_when_asked() {
        let check = |target: &str| parse(target).and_then(|target| target.check_file());
        let missing = check("duckdb:///no/such/folder/a.duckdb").expect_err("no file");
        assert!(missing.hint.is_some_and(|hint| hint.contains("mode=rwc")));
        assert!(check("duckdb:///no/such/folder/a.duckdb?mode=rwc").is_ok());
        assert!(check("/no/such/folder/a.csv").expect_err("no file").hint.is_none());
        assert!(check("/").is_err());
        assert!(check(":memory:").is_ok());
    }
}
