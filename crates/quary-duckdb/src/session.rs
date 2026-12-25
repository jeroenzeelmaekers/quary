//! One connection to a DuckDB database. Every call blocks and is meant for a worker thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use duckdb_neo::connection::{Connection, InterruptHandle};
use duckdb_neo::data_chunk::DataChunk;
use duckdb_neo::enums::LogicalTypeID;
use duckdb_neo::error::DuckDBError;
use duckdb_neo::logical_type::LogicalType;
use duckdb_neo::query_result::{QueryResult, QueryResultStep, ResultType, StatementType};
use duckdb_neo::statement::Statement;
use duckdb_neo::value::Value;
use duckdb_neo::vector::Unknown;
use duckdb_neo::{Error, Parameters};

use quary_core::driver::{
    Cancel, ConnectionTarget, DISCONNECT_LIMIT, Disconnected, Event, Finish, OnDisconnected, RunOptions, ServerInfo,
    Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, split};
use quary_core::sql::{TransactionEnd, transaction_end};

use crate::engine::{self, Lease};
use crate::error::{describe, in_a_file_of_rows};
use crate::target::Place;
use crate::types::type_class;
use crate::value::{UnionValue, bounded};
use crate::{introspect, target};

/// The same number twice inside a transaction, and another one for each statement outside.
const TRANSACTION_ID: &str = "SELECT CAST(txid_current() AS VARCHAR)";

/// Lets DuckDB refuse what the text of a statement does not show, such as `SELECT nextval('s')`.
const BEGIN_READ_ONLY: &str = "BEGIN TRANSACTION READ ONLY";
const END_READ_ONLY: &str = "ROLLBACK";

/// The fields drop in this order: what belongs to the connection, the connection, and then its hold on the
/// database, which closes with the last one.
pub struct DuckDbSession {
    text: LogicalType,
    conn: Connection,
    runs: Arc<Runs>,
    transaction: Transaction,
    database: String,
    /// Whether the session reads a Parquet or CSV file.
    is_of_rows: bool,
    lease: Lease,
}

/// Why a run stopped, and whether a cancel did it.
struct Stopped {
    error: DbError,
    by_cancel: bool,
}

impl Stopped {
    fn at(err: &Error, script: &str) -> Stopped {
        Stopped {
            error: describe(&err.message, script),
            by_cancel: err.code == DuckDBError::RuntimeInterrupt,
        }
    }

    fn refused(why: &str) -> Stopped {
        Stopped {
            error: DbError::new(why),
            by_cancel: false,
        }
    }
}

impl DuckDbSession {
    pub fn connect(target: &ConnectionTarget) -> Result<DuckDbSession, DbError> {
        let target = target::parse(target.as_str())?;
        let (lease, conn) = engine::connect(&target)?;
        let text = LogicalType::create_from_id(&conn, LogicalTypeID::Varchar, Parameters::None)
            .map_err(|err| describe(&err.message, ""))?;
        Ok(DuckDbSession {
            text,
            conn,
            runs: Arc::new(Runs::default()),
            transaction: Transaction::Idle,
            database: target.name(),
            is_of_rows: matches!(target.place, Place::Data(..)),
            lease,
        })
    }

    fn rows(&self, sql: &str) -> Result<Vec<Vec<Option<String>>>, DbError> {
        engine::read(&self.conn, sql).map_err(|err| self.reworded(self.stopped(&err, sql).error))
    }

    /// Why DuckDB stopped, which can end the session as well.
    fn stopped(&self, err: &Error, script: &str) -> Stopped {
        self.lease.look_at(err, &self.conn);
        Stopped::at(err, script)
    }

    fn reworded(&self, err: DbError) -> DbError {
        if self.is_of_rows { in_a_file_of_rows(err) } else { err }
    }

    /// Runs each statement of `script`, which each send their own events.
    fn script(&mut self, script: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), Stopped> {
        let statements = self.conn.parse(script).map_err(|err| self.stopped(&err, script))?;
        let mut any = false;
        for parsed in statements {
            let prepared = parsed.and_then(|statement| Ok((statement.get_type()?, statement)));
            let (kind, statement) = match prepared {
                Ok(prepared) => prepared,
                Err(err) => {
                    self.settle(None, false);
                    return Err(self.stopped(&err, script));
                }
            };
            any = true;
            if self.runs.is_cancelled() {
                self.finish(Finish::Cancelled, sink);
                return Ok(());
            }
            let had_failed = self.transaction == Transaction::Failed;
            let saves = statement
                .get_text()
                .is_ok_and(|sql| transaction_end(sql, Flavor::DuckDb) == Some(TransactionEnd::Saves));
            let ran = if options.read_only {
                self.read_only(&statement, kind, options, script, sink)
            } else {
                self.statement(&statement, kind, options, script, sink)
            };
            drop(statement);
            self.settle(Some(kind), matches!(&ran, Ok(finish) if *finish != Finish::Cancelled));
            let finish = match ran? {
                Finish::Changed(_, took) if had_failed && saves => Finish::RolledBack(took),
                finish => finish,
            };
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
        sink(Event::Transaction(self.transaction));
        sink(Event::Finished(finish));
    }

    /// Finds out where the transaction stands after a statement that can have changed it: one that begins
    /// or ends a transaction, or can hold such a one, and any that failed inside a transaction.
    fn settle(&mut self, kind: Option<StatementType>, went_well: bool) {
        let can_hold_one = matches!(
            kind,
            Some(
                StatementType::Transaction
                    | StatementType::Multi
                    | StatementType::Execute
                    | StatementType::Pragma
                    | StatementType::Call
            )
        );
        if can_hold_one || (!went_well && self.transaction != Transaction::Idle) {
            self.runs.hold_interrupts(true);
            self.transaction = transaction(&self.conn);
            self.runs.hold_interrupts(false);
        }
    }

    /// Runs the statement in a read-only transaction. One in a transaction that may write is refused.
    fn read_only(
        &self,
        statement: &Statement<'static>,
        kind: StatementType,
        options: &RunOptions,
        script: &str,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Finish, Stopped> {
        if self.transaction != Transaction::Idle {
            return Err(Stopped::refused(
                "this run is read-only, and a transaction is open that is not",
            ));
        }
        self.aside(BEGIN_READ_ONLY)?;
        let ran = self.statement(statement, kind, options, script, sink);
        let ended = self.aside(END_READ_ONLY);
        let finish = ran?;
        ended?;
        Ok(finish)
    }

    /// Runs a statement of the driver's own, which no stop interrupts.
    fn aside(&self, sql: &str) -> Result<(), Stopped> {
        self.runs.hold_interrupts(true);
        let ran = self.conn.execute(sql, Parameters::None);
        self.runs.hold_interrupts(false);
        ran.map(drop).map_err(|err| self.stopped(&err, ""))
    }

    /// A statement that changes something is run to its end, whose error is the only word of changes that
    /// were not saved, and it was cancelled only when DuckDB says so.
    fn statement(
        &self,
        statement: &Statement<'static>,
        kind: StatementType,
        options: &RunOptions,
        script: &str,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Finish, Stopped> {
        let failed = |err: Error| self.stopped(&err, script);
        let sql = statement.get_text().map_err(failed)?;
        let writes = !matches!(kind, StatementType::Select | StatementType::Explain)
            || split(sql, Flavor::DuckDb).iter().any(|part| part.modifies_data);
        if options.read_only && writes {
            return Err(Stopped::refused(
                "this run is read-only, and the statement can change data",
            ));
        }
        if kind != StatementType::Prepare && statement.parameter_count().map_err(failed)? > 0 {
            return Err(Stopped::refused(
                "the statement has parameters, and nothing gives them a value",
            ));
        }
        let started = Instant::now();
        let mut result = statement.query(&self.conn, Parameters::None).map_err(failed)?;
        if self.runs.is_cancelled() {
            self.conn.interrupt_query().map_err(failed)?;
        }
        let mut outbox = Outbox::new(options, sink);
        let read = self.read(&mut result, writes, &mut outbox);
        outbox.flush();
        Ok(match read.map_err(failed)? {
            Read::All => Finish::Done(started.elapsed()),
            Read::Capped => Finish::Capped(started.elapsed()),
            Read::Changed(rows) => Finish::Changed(rows, started.elapsed()),
            Read::Cancelled => Finish::Cancelled,
        })
    }

    fn read(&self, result: &mut QueryResult<'_>, writes: bool, outbox: &mut Outbox<'_>) -> duckdb_neo::Result<Read> {
        let mut shape = None;
        let mut changed = 0;
        loop {
            if !writes && self.runs.is_cancelled() {
                return Ok(Read::Cancelled);
            }
            let chunk = match result.step()? {
                QueryResultStep::Waiting => {
                    result.wait()?;
                    continue;
                }
                QueryResultStep::Canceled => return Ok(Read::Cancelled),
                QueryResultStep::Finished => None,
                QueryResultStep::Chunk(chunk) => Some(chunk),
            };
            let current = match shape.take() {
                Some(shape) => shape,
                None => Shape::of(result, outbox)?,
            };
            match (chunk, &current) {
                (Some(chunk), Shape::Rows(readings)) => {
                    let whole = self.send(&chunk, readings, outbox)?;
                    if !whole && !writes {
                        return Ok(Read::Capped);
                    }
                }
                (Some(chunk), Shape::Changes) => {
                    if chunk.row_count()? > 0 {
                        let count = chunk.get_vector_at::<Unknown>(0)?.get_value_slow(0)?.get::<i64>()?;
                        changed += count.and_then(|count| u64::try_from(count).ok()).unwrap_or(0);
                    }
                }
                (None, Shape::Rows(_)) if outbox.is_full => return Ok(Read::Capped),
                (None, Shape::Rows(_)) => return Ok(Read::All),
                (None, Shape::Changes) => return Ok(Read::Changed(changed)),
            }
            shape = Some(current);
        }
    }

    /// Sends the rows of a chunk up to the cap, and tells whether that was all of them.
    fn send(&self, chunk: &DataChunk<'_>, readings: &[Reading], outbox: &mut Outbox<'_>) -> duckdb_neo::Result<bool> {
        for at in 0..chunk.row_count()? {
            if outbox.left == Some(0) {
                outbox.is_full = true;
            }
            if outbox.is_full {
                return Ok(false);
            }
            let mut row = Vec::with_capacity(readings.len());
            for (column, reading) in readings.iter().enumerate() {
                let value = chunk.get_vector_at::<Unknown>(column)?.get_value_slow(at)?;
                row.push(self.print(&value, reading)?.map(bounded));
            }
            outbox.push(row.into_boxed_slice());
        }
        Ok(true)
    }

    fn print(&self, value: &Value, reading: &Reading) -> duckdb_neo::Result<Option<String>> {
        match reading {
            Reading::Text => value.get::<String>(),
            Reading::Integer => Ok(value.get::<i32>()?.map(|number| number.to_string())),
            Reading::BigInteger => Ok(value.get::<i64>()?.map(|number| number.to_string())),
            Reading::Cast => self.cast(value),
            Reading::Union(members) => {
                if value.is_null()? {
                    return Ok(None);
                }
                let parts = value.children()?;
                let member = match parts.first() {
                    Some(tag) => tag.get::<u8>()?.and_then(|tag| members.get(usize::from(tag))),
                    None => None,
                };
                let (Some(member), Some(held)) = (member, parts.get(1)) else {
                    return self.cast(value);
                };
                let union = UnionValue {
                    member: member.clone(),
                    text: self.cast(held)?,
                };
                Ok(Some(union.printed()))
            }
        }
    }

    /// The text DuckDB casts the value to, which it casts back to the same value.
    fn cast(&self, value: &Value) -> duckdb_neo::Result<Option<String>> {
        if value.is_null()? {
            return Ok(None);
        }
        value.cast(&self.conn, &self.text)?.get::<String>()
    }
}

fn transaction(conn: &Connection) -> Transaction {
    let id = || engine::read(conn, TRANSACTION_ID);
    match id().and_then(|first| Ok(first == id()?)) {
        Ok(true) => Transaction::Open,
        Ok(false) => Transaction::Idle,
        Err(err) if err.code == DuckDBError::DatabaseTransaction => Transaction::Failed,
        Err(_) => Transaction::Idle,
    }
}

/// How far the result of a statement was read.
enum Read {
    All,
    Capped,
    Changed(u64),
    Cancelled,
}

/// What a result holds, which some statements only tell once they ran.
enum Shape {
    Rows(Vec<Reading>),
    Changes,
}

/// How a column's values become text.
enum Reading {
    Text,
    Integer,
    BigInteger,
    /// With the names of the members.
    Union(Vec<String>),
    Cast,
}

impl Shape {
    /// Announces the columns when there are any.
    fn of(result: &QueryResult<'_>, outbox: &mut Outbox<'_>) -> duckdb_neo::Result<Shape> {
        if result.result_type()? != ResultType::QueryResult {
            return Ok(Shape::Changes);
        }
        let fields = result.schema()?.get_all()?;
        if fields.is_empty() {
            return Ok(Shape::Changes);
        }
        let mut columns = Vec::with_capacity(fields.len());
        let mut readings = Vec::with_capacity(fields.len());
        for (at, (name, ty)) in fields.iter().enumerate() {
            let type_name = match ty.id()? {
                LogicalTypeID::SqlNull => "NULL".to_owned(),
                _ => ty.to_text()?,
            };
            columns.push(Column::new(at, name, &type_name, type_class(&type_name)));
            readings.push(Reading::of(ty)?);
        }
        (outbox.sink)(Event::Begin(columns));
        Ok(Shape::Rows(readings))
    }
}

impl Reading {
    fn of(ty: &LogicalType) -> duckdb_neo::Result<Reading> {
        Ok(match ty.id()? {
            LogicalTypeID::Varchar => Reading::Text,
            LogicalTypeID::Integer => Reading::Integer,
            LogicalTypeID::BigInt => Reading::BigInteger,
            LogicalTypeID::Union => Reading::Union(ty.get_params()?.into_iter().map(|(name, _)| name).collect()),
            _ => Reading::Cast,
        })
    }
}

/// The rows on their way to the sink, in batches and up to the cap.
struct Outbox<'a> {
    sink: &'a mut dyn FnMut(Event),
    batch: Vec<Row>,
    size: usize,
    later: usize,
    left: Option<usize>,
    /// Whether there are more rows than the cap lets through.
    is_full: bool,
}

impl<'a> Outbox<'a> {
    fn new(options: &RunOptions, sink: &'a mut dyn FnMut(Event)) -> Outbox<'a> {
        Outbox {
            sink,
            batch: Vec::new(),
            size: options.first_batch.max(1),
            later: options.batch.max(1),
            left: options.row_cap,
            is_full: false,
        }
    }

    fn push(&mut self, row: Row) {
        self.left = self.left.map(|left| left - 1);
        self.batch.push(row);
        if self.batch.len() >= self.size {
            self.flush();
            self.size = self.later;
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            (self.sink)(Event::Rows(std::mem::take(&mut self.batch)));
        }
    }
}

impl Session for DuckDbSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo {
            database: self.database.clone(),
            version: engine::version(),
            profile: None,
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(vec![self.database.clone()])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        introspect::objects(&|sql| self.rows(sql))
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        introspect::schemas(&|sql| self.rows(sql))
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        introspect::schema_objects(&|sql| self.rows(sql), schema.unwrap_or(introspect::MAIN))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        introspect::table_structure(&|sql| self.rows(sql), table)?
            .ok_or_else(|| DbError::new(format!("no such table: {}", table.name)))
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::definition(&|sql| self.rows(sql), object)?
            .ok_or_else(|| DbError::new(format!("no such object: {}", object.object.name)))
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::create_statement(&|sql| self.rows(sql), &object.object)?
            .ok_or_else(|| DbError::new(format!("no such object: {}", object.object.name)))
    }

    /// A statement that was stopped inside a transaction fails the transaction, which the event says.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if let Some(at) = sql.find('\0') {
            sink(Event::Transaction(self.transaction));
            return Err(DbError {
                position: u32::try_from(sql[..at].chars().count() + 1).ok(),
                ..DbError::new("the statement holds a NUL character, where DuckDB would stop reading it")
            });
        }
        if !self.runs.start() {
            return Err(DbError::new("the session was disconnected"));
        }
        let ran = self.script(sql, options, sink);
        let cancelled = self.runs.end();
        match ran {
            Ok(()) => Ok(()),
            Err(stopped) if cancelled && stopped.by_cancel => {
                self.finish(Finish::Cancelled, sink);
                Ok(())
            }
            Err(stopped) => {
                sink(Event::Transaction(self.transaction));
                Err(self.reworded(stopped.error))
            }
        }
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(DuckDbCancel {
            runs: self.runs.clone(),
            interrupt: self.conn.interrupt_handle(),
        })
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }

    fn is_closed(&self) -> bool {
        self.lease.is_dead()
    }
}

/// The run in flight, so that a cancel reaches only the one it was asked for.
#[derive(Default)]
struct Runs {
    state: Mutex<RunState>,
    /// Told when a run ends.
    over: Condvar,
    /// Looked at when a statement started and between its chunks: an interrupt that comes between two
    /// statements is lost.
    cancelled: AtomicBool,
}

#[derive(Default)]
struct RunState {
    running: bool,
    disconnected: bool,
    /// Whether the driver asks a question of its own, which an interrupt would answer wrongly, or whose
    /// interruption would fail an open transaction.
    held: bool,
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

    fn hold_interrupts(&self, held: bool) {
        self.state().held = held;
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

struct DuckDbCancel {
    runs: Arc<Runs>,
    interrupt: InterruptHandle,
}

impl Cancel for DuckDbCancel {
    fn cancel(&self) {
        let state = self.runs.state();
        if state.running {
            self.runs.cancelled.store(true, Ordering::SeqCst);
            if !state.held {
                let _ = self.interrupt.interrupt();
            }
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
            .name("quary.duckdb.cancel".into())
            .spawn(move || heard.say(runs.wait_until_over(DISCONNECT_LIMIT)));
    }
}
