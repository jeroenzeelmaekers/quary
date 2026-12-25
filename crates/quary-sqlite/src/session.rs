//! One connection to a SQLite database. Every call blocks and is meant for a worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::types::ValueRef;
use rusqlite::{Batch, Connection, ErrorCode, InterruptHandle, Rows, Statement};

use quary_core::driver::{
    Cancel, ConnectionTarget, DISCONNECT_LIMIT, Disconnected, Event, Finish, OnDisconnected, RunOptions, ServerInfo,
    Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::type_class::TypeClass;

use crate::affinity::type_class;
use crate::error::{code, describe, is_busy, located};
use crate::{introspect, target, value};

/// How long a statement waits for another connection to let go of the database.
const BUSY: Duration = Duration::from_secs(5);
const BUSY_POLL: Duration = Duration::from_millis(10);
/// How many steps of a statement run between two looks at whether it was cancelled.
const STEPS: i32 = 10_000;

pub struct SqliteSession {
    conn: Connection,
    runs: Arc<Runs>,
    database: String,
}

/// Why a run stopped, and whether a cancel can have done it.
struct Stopped {
    error: DbError,
    by_cancel: bool,
}

impl Stopped {
    fn at(err: &rusqlite::Error, script: &str) -> Stopped {
        Stopped {
            error: located(err, script),
            by_cancel: code(err) == Some(ErrorCode::OperationInterrupted) || is_busy(err),
        }
    }
}

impl From<DbError> for Stopped {
    fn from(error: DbError) -> Stopped {
        Stopped {
            error,
            by_cancel: false,
        }
    }
}

impl SqliteSession {
    pub fn connect(target: &ConnectionTarget) -> Result<SqliteSession, DbError> {
        let target = target::parse(target.as_str())?;
        let mut conn = target.open()?;
        let runs = Arc::new(Runs::default());
        let running = runs.clone();
        conn.progress_handler(STEPS, Some(move || running.is_cancelled()))
            .map_err(|err| describe(&err))?;
        let mut session = SqliteSession {
            conn,
            runs,
            database: target.name(),
        };
        session.wait_for_locks().map_err(|err| describe(&err))?;
        target.check_open(&session.conn)?;
        Ok(session)
    }

    /// Waits for a lock for as long as [`BUSY`] and until the run is cancelled. A `PRAGMA busy_timeout`
    /// takes the place of this, so each run ends with it.
    fn wait_for_locks(&mut self) -> rusqlite::Result<()> {
        let waiting = self.runs.clone();
        let mut since = Instant::now();
        self.conn.busy_handler(Some(move |tries: i32| {
            if tries == 0 {
                since = Instant::now();
            }
            if waiting.is_cancelled() || since.elapsed() >= BUSY {
                return false;
            }
            std::thread::sleep(BUSY_POLL);
            true
        }))
    }

    /// Runs each statement of `script`, which each send their own events.
    fn script(&self, script: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), Stopped> {
        let mut statements = Batch::new(&self.conn, script);
        let mut any = false;
        while let Some(statement) = statements.next().map_err(|err| Stopped::at(&err, script))? {
            any = true;
            if self.runs.is_cancelled() {
                self.finish(Finish::Cancelled, sink);
                return Ok(());
            }
            let finish = self.statement(statement, options, sink)?;
            let cancelled = finish == Finish::Cancelled;
            self.finish(finish, sink);
            if cancelled {
                return Ok(());
            }
        }
        if !any {
            self.finish(Finish::Changed(0, Duration::ZERO), sink);
        }
        Ok(())
    }

    fn finish(&self, finish: Finish, sink: &mut dyn FnMut(Event)) {
        sink(Event::Transaction(self.transaction_state()));
        sink(Event::Finished(finish));
    }

    fn statement(
        &self,
        mut statement: Statement<'_>,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Finish, Stopped> {
        if options.read_only && !statement.readonly() {
            return Err(DbError::new("this run is read-only, and the statement changes data").into());
        }
        if statement.parameter_count() > 0 {
            return Err(DbError::new("the statement has parameters, and nothing gives them a value").into());
        }
        let started = Instant::now();
        if statement.column_count() == 0 {
            let before = self.conn.total_changes();
            statement.raw_execute().map_err(|err| Stopped::at(&err, ""))?;
            let changed = if self.conn.total_changes() == before {
                0
            } else {
                self.conn.changes()
            };
            return Ok(Finish::Changed(changed, started.elapsed()));
        }
        let writes = !statement.readonly();
        let declared = described(&statement, &[]);
        let mut rows = statement.raw_query();
        let first = next_row(&mut rows)?;
        let (columns, first) = match first {
            Some(first) => {
                let columns = rows.as_ref().map(|statement| described(statement, &first.numbers));
                (columns.unwrap_or(declared), Some(first.values))
            }
            None => (declared, None),
        };
        sink(Event::Begin(columns));
        let read = self.stream(first, &mut rows, writes, options, sink)?;
        Ok(match read {
            Read::All => Finish::Done(started.elapsed()),
            Read::Capped => Finish::Capped(started.elapsed()),
            Read::Cancelled => Finish::Cancelled,
        })
    }

    /// Sends the rows up to the cap. A statement that `writes` is run to its end all the same, whose
    /// error is the only word of changes that were not saved, and a cancel counts for it only when it
    /// stopped the statement, which takes the changes back.
    fn stream(
        &self,
        first: Option<Row>,
        rows: &mut Rows<'_>,
        writes: bool,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Read, Stopped> {
        let mut size = options.first_batch.max(1);
        let mut left = options.row_cap;
        let mut batch: Vec<Row> = Vec::new();
        let mut next = Ok(first);
        let ended = loop {
            let row = match next {
                Ok(Some(row)) => row,
                Ok(None) => break Ok(Read::All),
                Err(stopped) => break Err(stopped),
            };
            if !writes && self.runs.is_cancelled() {
                break Ok(Read::Cancelled);
            }
            if left == Some(0) {
                break if writes { run_out(rows) } else { Ok(Read::Capped) };
            }
            left = left.map(|left| left - 1);
            batch.push(row);
            if batch.len() >= size {
                sink(Event::Rows(std::mem::take(&mut batch)));
                size = options.batch.max(1);
            }
            next = next_row(rows).map(|row| row.map(|row| row.values));
        };
        if !batch.is_empty() {
            sink(Event::Rows(batch));
        }
        ended
    }
}

/// How far the rows of a statement were read.
enum Read {
    All,
    Capped,
    Cancelled,
}

fn run_out(rows: &mut Rows<'_>) -> Result<Read, Stopped> {
    while rows.next().map_err(|err| Stopped::at(&err, ""))?.is_some() {}
    Ok(Read::Capped)
}

/// A row, and which of its values are numbers.
struct FetchedRow {
    values: Row,
    numbers: Vec<bool>,
}

fn next_row(rows: &mut Rows<'_>) -> Result<Option<FetchedRow>, Stopped> {
    let read = |rows: &mut Rows<'_>| -> rusqlite::Result<Option<FetchedRow>> {
        let Some(row) = rows.next()? else { return Ok(None) };
        let width = row.as_ref().column_count();
        let mut values = Vec::with_capacity(width);
        let mut numbers = Vec::with_capacity(width);
        for at in 0..width {
            let value = row.get_ref(at)?;
            numbers.push(matches!(value, ValueRef::Integer(_) | ValueRef::Real(_)));
            values.push(value::print(value));
        }
        Ok(Some(FetchedRow {
            values: values.into_boxed_slice(),
            numbers,
        }))
    };
    read(rows).map_err(|err| Stopped::at(&err, ""))
}

/// The columns of a result. One that reads a table's column has its declared type; any other is a
/// number when the first row holds one there.
fn described(statement: &Statement<'_>, numbers: &[bool]) -> Vec<Column> {
    statement
        .columns()
        .enumerate()
        .map(|(at, column)| match column.decl_type() {
            Some(declared) => Column::new(at, column.name(), declared, type_class(declared)),
            None if numbers.get(at) == Some(&true) => Column::new(at, column.name(), "", TypeClass::Number),
            None => Column::new(at, column.name(), "", TypeClass::Other),
        })
        .collect()
}

impl Session for SqliteSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo {
            database: self.database.clone(),
            version: rusqlite::version().to_owned(),
            profile: None,
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(vec![self.database.clone()])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        introspect::objects(&self.conn).map_err(|err| describe(&err))
    }

    /// `main`, the databases a script attached on this session, and `temp` while it holds something.
    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        introspect::schemas(&self.conn).map_err(|err| describe(&err))
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        introspect::schema_objects(&self.conn, schema.unwrap_or(introspect::MAIN)).map_err(|err| describe(&err))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        introspect::table_structure(&self.conn, table)
            .map_err(|err| describe(&err))?
            .ok_or_else(|| DbError::new(format!("no such table: {}", table.name)))
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::definition(&self.conn, &object.object)
            .map_err(|err| describe(&err))?
            .ok_or_else(|| DbError::new(format!("no such object: {}", object.object.name)))
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::create_statement(&self.conn, &object.object)
            .map_err(|err| describe(&err))?
            .ok_or_else(|| DbError::new(format!("no such object: {}", object.object.name)))
    }

    /// A cancelled statement that was changing rows inside a transaction takes the whole transaction
    /// with it, which the event says.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if let Some(at) = sql.find('\0') {
            sink(Event::Transaction(self.transaction_state()));
            return Err(DbError {
                position: u32::try_from(sql[..at].chars().count() + 1).ok(),
                ..DbError::new("the statement holds a NUL character, where SQLite would stop reading it")
            });
        }
        if !self.runs.start() {
            return Err(DbError::new("the session was disconnected"));
        }
        let ran = self.script(sql, options, sink);
        let cancelled = self.runs.end();
        let _ = self.wait_for_locks();
        match ran {
            Ok(()) => Ok(()),
            Err(stopped) if cancelled && stopped.by_cancel => {
                self.finish(Finish::Cancelled, sink);
                Ok(())
            }
            Err(stopped) => {
                sink(Event::Transaction(self.transaction_state()));
                Err(stopped.error)
            }
        }
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(SqliteCancel {
            runs: self.runs.clone(),
            interrupt: self.conn.get_interrupt_handle(),
        })
    }

    fn transaction_state(&self) -> Transaction {
        if self.conn.is_autocommit() {
            Transaction::Idle
        } else {
            Transaction::Open
        }
    }
}

/// The run in flight, so that a cancel reaches only the one it was asked for.
#[derive(Default)]
struct Runs {
    state: Mutex<RunState>,
    /// Told when a run ends.
    over: Condvar,
    /// Looked at while a statement runs and while it waits for a lock: an interrupt that comes between
    /// two statements is lost.
    cancelled: AtomicBool,
}

#[derive(Default)]
struct RunState {
    running: bool,
    disconnected: bool,
}

impl Runs {
    /// Whether the run may start, which it may not once the session was disconnected.
    fn start(&self) -> bool {
        let mut state = self.state();
        state.running = !state.disconnected;
        state.running
    }

    /// Ends the run and tells whether it was cancelled.
    fn end(&self) -> bool {
        let mut state = self.state();
        state.running = false;
        self.over.notify_all();
        self.cancelled.swap(false, Ordering::SeqCst)
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn wait_until_over(&self, limit: Duration) -> Disconnected {
        let (state, _) = self
            .over
            .wait_timeout_while(self.state(), limit, |state| state.running)
            .unwrap_or_else(PoisonError::into_inner);
        if state.running {
            Disconnected::Unconfirmed
        } else {
            Disconnected::Ended
        }
    }

    fn state(&self) -> MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct SqliteCancel {
    runs: Arc<Runs>,
    interrupt: InterruptHandle,
}

impl Cancel for SqliteCancel {
    fn cancel(&self) {
        let state = self.runs.state();
        if state.running {
            self.runs.cancelled.store(true, Ordering::SeqCst);
            self.interrupt.interrupt();
        }
    }

    /// The database is in this process, so once nothing runs the session closes with its transaction.
    fn disconnect(&self, heard: OnDisconnected) {
        self.runs.state().disconnected = true;
        self.cancel();
        let running = self.runs.state().running;
        if !running {
            heard.say(Disconnected::Ended);
            return;
        }
        let runs = self.runs.clone();
        let _ = std::thread::Builder::new()
            .name("quary.sqlite.cancel".into())
            .spawn(move || heard.say(runs.wait_until_over(DISCONNECT_LIMIT)));
    }
}
