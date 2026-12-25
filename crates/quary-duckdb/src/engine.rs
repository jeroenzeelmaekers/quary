//! The DuckDB instances of this process.
//!
//! One process opens a file once, so the sessions on it share an instance, which closes with the last of
//! them. With the session this is the only code that knows the crate `duckdb-neo`.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use duckdb_neo::connection::Connection;
use duckdb_neo::environment::{Environment, StorageLocation};
use duckdb_neo::error::DuckDBError;
use duckdb_neo::instance::{AttachBuilder, Instance, InstanceBuilder};
use duckdb_neo::query_result::QueryResultStep;
use duckdb_neo::vector::Unknown;
use duckdb_neo::{Error, Parameters};

use quary_core::dialect::Dialect;
use quary_core::error::DbError;

use crate::dialect::DuckDbDialect;
use crate::error::{describe, is_fatal, not_opened};
use crate::target::{Access, Format, Place, Target};
use crate::value::text_literal;

/// DuckDB finds a schema before a catalog of the same name, so `"sales"."orders"` would be ambiguous.
const NAMED_LIKE_A_SCHEMA: &str = "SELECT current_database() FROM duckdb_schemas() \
    WHERE database_name = current_database() AND lower(schema_name) = lower(current_database())";

/// Fails when the session's own database is gone for good, and works when only an attached one is, whose
/// errors read the same.
const IS_ALIVE: &str = "SELECT current_database()";

static OPEN: Mutex<Engine> = Mutex::new(Engine {
    environment: None,
    instances: BTreeMap::new(),
});
static OPENED: AtomicU64 = AtomicU64::new(0);

struct Engine {
    /// It tells when a file is opened twice, for all instances it made.
    environment: Option<Environment>,
    instances: BTreeMap<Key, Shared>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    File(PathBuf),
    Memory(String),
    Data(PathBuf),
}

struct Shared {
    instance: Instance,
    /// The device and the number of the file on it, whatever it is called.
    file: Option<(u64, u64)>,
    is_dead: Arc<AtomicBool>,
    read_only: bool,
    external: bool,
    sessions: usize,
}

/// The hold of a session on its instance. The session's connection has to be gone before it is dropped,
/// or the file stays open for as long as the connection does.
pub struct Lease {
    key: Key,
    is_dead: Arc<AtomicBool>,
}

impl Lease {
    /// Looks whether `err`, which `conn` gave, ended the database for every session on it.
    pub fn look_at(&self, err: &Error, conn: &Connection) {
        if is_fatal(&err.message) && !is_alive(conn) {
            self.is_dead.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the database stopped for good, so that no statement works until all its sessions are gone
    /// and it is opened again.
    pub fn is_dead(&self) -> bool {
        self.is_dead.load(Ordering::SeqCst)
    }
}

/// A failed transaction and a stop say nothing about the database.
fn is_alive(conn: &Connection) -> bool {
    match read(conn, IS_ALIVE) {
        Ok(_) => true,
        Err(err) => matches!(
            err.code,
            DuckDBError::DatabaseTransaction | DuckDBError::RuntimeInterrupt
        ),
    }
}

impl Drop for Lease {
    /// Closes the instance under the lock, so that nobody opens the file while it closes.
    fn drop(&mut self) {
        let mut engine = engine();
        let Some(shared) = engine.instances.get_mut(&self.key) else {
            return;
        };
        shared.sessions -= 1;
        if shared.sessions == 0 {
            engine.instances.remove(&self.key);
        }
    }
}

fn engine() -> MutexGuard<'static, Engine> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn version() -> String {
    let version = duckdb_neo::library_version().unwrap_or_default();
    version.strip_prefix('v').unwrap_or(version).to_owned()
}

/// A connection to the database `target` names, on the instance that has it open already when there is one.
/// The lease comes first, so that a caller who takes them apart drops the connection before it.
pub fn connect(target: &Target) -> Result<(Lease, Connection), DbError> {
    target.check_file()?;
    let key = key(target);
    let read_only = target.access == Access::ReadOnly;
    let mut engine = engine();
    if let Some(shared) = engine.instances.get_mut(&key) {
        shared.fits(target, read_only)?;
        if shared.is_dead.load(Ordering::SeqCst) {
            return Err(stopped(target));
        }
        let conn = shared.instance.connect().map_err(|err| describe(&err.message, ""))?;
        if !is_alive(&conn) {
            shared.is_dead.store(true, Ordering::SeqCst);
            return Err(stopped(target));
        }
        shared.sessions += 1;
        let is_dead = shared.is_dead.clone();
        return Ok((Lease { key, is_dead }, conn));
    }
    engine.refuse_another_name(target)?;
    let environment = match engine.environment.take() {
        Some(environment) => environment,
        None => Environment::new().map_err(|err| describe(&err.message, ""))?,
    };
    let opened = open(&environment, target, read_only);
    engine.environment = Some(environment);
    let instance = opened?;
    let conn = instance.connect().map_err(|err| describe(&err.message, ""))?;
    let is_dead = Arc::new(AtomicBool::new(false));
    engine.instances.insert(
        key.clone(),
        Shared {
            instance,
            file: file_of(target),
            is_dead: is_dead.clone(),
            read_only,
            external: target.external,
            sessions: 1,
        },
    );
    Ok((Lease { key, is_dead }, conn))
}

fn stopped(target: &Target) -> DbError {
    DbError {
        hint: Some(
            "Close every tab and window that has it open, and open it again. What was committed is in the file."
                .to_owned(),
        ),
        ..DbError::new(format!(
            "{} stopped after an error that DuckDB cannot go on from, such as a full disk",
            target.name()
        ))
    }
}

/// Which file a database is in, asked without opening it.
fn file_of(target: &Target) -> Option<(u64, u64)> {
    let Place::File(path) = &target.place else {
        return None;
    };
    let file = std::fs::metadata(path).ok()?;
    Some((file.dev(), file.ino()))
}

impl Engine {
    /// Refuses a second name of a file that is open, a hard link: DuckDB would open it once more for
    /// writing, and rows would be lost.
    fn refuse_another_name(&self, target: &Target) -> Result<(), DbError> {
        let Some(file) = file_of(target) else {
            return Ok(());
        };
        let opened = self.instances.iter().find(|(_, shared)| shared.file == Some(file));
        let Some((Key::File(path), _)) = opened else {
            return Ok(());
        };
        Err(DbError {
            hint: Some("Open it by that name, or close the connections to it first.".to_owned()),
            ..DbError::new(format!(
                "{} is the same file as {}, which is open here",
                target.name(),
                path.display()
            ))
        })
    }
}

/// One name for a file, whichever way its path is written.
fn key(target: &Target) -> Key {
    let whole = |path: &Path| {
        let in_folder = || Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
        path.canonicalize()
            .ok()
            .or_else(in_folder)
            .unwrap_or_else(|| path.to_path_buf())
    };
    match &target.place {
        Place::File(path) => Key::File(whole(path)),
        Place::Memory(name) => Key::Memory(name.clone()),
        Place::Data(path, _) => Key::Data(whole(path)),
    }
}

impl Shared {
    /// The instance opened the file one way and has one set of rules, for all its sessions.
    fn fits(&self, target: &Target, read_only: bool) -> Result<(), DbError> {
        let (option, now) = match (self.read_only, self.external) {
            (true, _) if !read_only => ("mode", "for reading only"),
            (false, _) if read_only => ("mode", "for writing"),
            (_, true) if !target.external => ("external_access", "with access to other files"),
            (_, false) if target.external => ("external_access", "without access to other files"),
            _ => return Ok(()),
        };
        Err(DbError {
            hint: Some(format!(
                "Quary opens a DuckDB database one way at a time. Close the other connections to it first, or give \
                 this one the same {option}."
            )),
            ..DbError::new(format!("{} is already open here {now}", target.name()))
        })
    }
}

/// The settings that decide what SQL can reach are set before the database is opened, since a database can
/// run SQL of its own from then on. `temp_directory` comes before the one that closes off other files.
fn open(environment: &Environment, target: &Target, read_only: bool) -> Result<Instance, DbError> {
    let spill = std::env::temp_dir().join(format!(
        "quary-duckdb-{}-{}",
        std::process::id(),
        OPENED.fetch_add(1, Ordering::Relaxed)
    ));
    let mut builder = InstanceBuilder::new()
        .option("temp_directory", spill.to_string_lossy())
        .option("autoinstall_known_extensions", "false")
        .option("autoload_known_extensions", "false")
        .option("errors_as_json", "true");
    if !target.external && !matches!(target.place, Place::Data(..)) {
        builder = builder.option("enable_external_access", "false");
    }
    let instance = builder.build(environment).map_err(|err| describe(&err.message, ""))?;
    match &target.place {
        Place::Memory(_) => attach(&instance, AttachBuilder::new(StorageLocation::InMemory))?,
        Place::Data(path, format) => {
            attach(&instance, AttachBuilder::new(StorageLocation::InMemory))?;
            show_rows(&instance, path, *format)?;
        }
        Place::File(path) => attach_file(&instance, path, read_only)?,
    }
    Ok(instance)
}

fn attach(instance: &Instance, attachment: AttachBuilder) -> Result<(), DbError> {
    instance
        .attach(attachment.make_default())
        .map(|_| ())
        .map_err(|err| describe(&err.message, ""))
}

fn attach_file(instance: &Instance, path: &Path, read_only: bool) -> Result<(), DbError> {
    let written = path_text(path)?;
    let attachment = || {
        let location = StorageLocation::OnDisk(written.to_owned());
        AttachBuilder::new(location)
            .option("read_only", if read_only { "true" } else { "false" })
            .make_default()
    };
    let failed = |err: Error| not_opened(&err.message, path, &version());
    instance.attach(attachment()).map_err(failed)?;
    let clash = {
        let conn = instance.connect().map_err(failed)?;
        rows(&conn, NAMED_LIKE_A_SCHEMA)?
    };
    if let Some(catalog) = clash.into_iter().flatten().next().flatten() {
        instance.detach(&catalog).map_err(failed)?;
        instance
            .attach(attachment().alias(format!("{catalog}_db")))
            .map_err(failed)?;
    }
    Ok(())
}

/// `path` where a reader takes a pattern, so that it matches only itself.
fn as_pattern(path: &str) -> String {
    let mut pattern = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            '[' | '*' | '?' => pattern.extend(['[', c, ']']),
            _ => pattern.push(c),
        }
    }
    pattern
}

/// Makes a view on the file and then closes off every other one. The reader asks for the file both as the
/// pattern and as what it matched. A folder called `year=2024` would add a column of its own.
fn show_rows(instance: &Instance, path: &Path, format: Format) -> Result<(), DbError> {
    let conn = instance.connect().map_err(|err| describe(&err.message, ""))?;
    let written = path_text(path)?;
    let (file, pattern) = (text_literal(written), text_literal(&as_pattern(written)));
    let name = path.file_stem().unwrap_or(path.as_os_str()).to_string_lossy();
    let view = DuckDbDialect.quote_ident(&name);
    for sql in [
        format!("SET GLOBAL allowed_paths = [{file}, {pattern}]"),
        format!(
            "CREATE VIEW {view} AS FROM {}({pattern}, hive_partitioning = false)",
            format.reader()
        ),
        "SET GLOBAL enable_external_access = false".to_owned(),
    ] {
        conn.execute(sql, Parameters::None)
            .map_err(|err| describe(&err.message, ""))?;
    }
    Ok(())
}

fn path_text(path: &Path) -> Result<&str, DbError> {
    path.to_str()
        .ok_or_else(|| DbError::new(format!("{} is not a name DuckDB can read", path.display())))
}

/// The rows of one of the driver's own queries, whose values are all text.
pub fn rows(conn: &Connection, sql: &str) -> Result<Vec<Vec<Option<String>>>, DbError> {
    read(conn, sql).map_err(|err| describe(&err.message, sql))
}

pub fn read(conn: &Connection, sql: &str) -> duckdb_neo::Result<Vec<Vec<Option<String>>>> {
    let mut result = conn.query(sql, Parameters::None)?;
    let mut rows = Vec::new();
    loop {
        let chunk = match result.step()? {
            QueryResultStep::Waiting => {
                result.wait()?;
                continue;
            }
            QueryResultStep::Finished => return Ok(rows),
            QueryResultStep::Canceled => return Err(Error::api_error("the query was stopped")),
            QueryResultStep::Chunk(chunk) => chunk,
        };
        for at in 0..chunk.row_count()? {
            let mut row = Vec::with_capacity(chunk.col_count());
            for column in 0..chunk.col_count() {
                let value = chunk.get_vector_at::<Unknown>(column)?.get_value_slow(at)?;
                row.push(value.get::<String>()?);
            }
            rows.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_matches_only_itself_as_a_pattern() {
        assert_eq!(as_pattern("/data/a b.csv"), "/data/a b.csv");
        assert_eq!(as_pattern("/data/s[1]*.c?v"), "/data/s[[]1][*].c[?]v");
    }
}
