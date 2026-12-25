//! A database in a temporary folder that is gone after the test.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use quary_core::driver::{ConnectionTarget, Driver, Event, RunOptions, Session};
use quary_core::script::{OnError, Script, run_script};
use quary_core::split::{Flavor, split};
use quary_duckdb::DuckDbDriver;

const FIXTURE: &str = include_str!("../../../../fixtures/duckdb/01-schema.sql");

static NEXT: AtomicUsize = AtomicUsize::new(0);

pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Folder {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("quary-duckdb-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("the temporary folder is made");
        Folder(path)
    }

    pub fn path(&self, file: &str) -> PathBuf {
        self.0.join(file)
    }

    /// The URL of `file`, whose name needs no escapes, with `options`.
    pub fn url(&self, file: &str, options: &str) -> ConnectionTarget {
        ConnectionTarget::new(format!("duckdb://{}{options}", self.path(file).display()))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn open(target: &ConnectionTarget) -> Box<dyn Session> {
    match DuckDbDriver.connect(target) {
        Ok(session) => session,
        Err(err) => panic!("the database does not open: {err}"),
    }
}

/// Runs a whole script, each statement of which has to succeed.
pub fn play(session: &mut dyn Session, sql: &str) {
    let statements: Vec<_> = split(sql, Flavor::DuckDb)
        .into_iter()
        .map(|statement| statement.range)
        .collect();
    let script = Script {
        sql,
        statements: &statements,
        cut: None,
    };
    let mut failure = None;
    let ended = run_script(
        session,
        &script,
        &RunOptions::default(),
        OnError::Stop,
        &|| false,
        &mut |event| {
            if let Event::Failed(err) = event {
                failure = Some(err);
            }
        },
    );
    assert_eq!((ended, failure), (Ok(()), None), "{sql}");
}

/// Loads `fixtures/duckdb/` into the empty database at `target`, and returns the session that did.
pub fn load(target: &ConnectionTarget) -> Box<dyn Session> {
    let mut session = open(target);
    play(&mut *session, FIXTURE);
    session
}
