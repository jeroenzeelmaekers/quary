//! A stand-in for a database server that restarts, drops connections and refuses new ones when a
//! test says so, and remembers the statements it ran.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use quary_core::capabilities::Capabilities;
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, TableStructure};
use quary_core::session::Stop;

use crate::demo::DemoDriver;
use crate::source::Source;

#[derive(Clone, Default)]
pub struct Server(Arc<State>);

/// What becomes of the connection of a statement that is stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Kept,
    /// The statement fails by itself before the request lands, and the driver lets go as below.
    Failed,
    /// The driver lets it go and opens another for the next statement.
    Replaced,
}

#[derive(Default)]
struct State {
    connects: AtomicUsize,
    /// The connections up to this number are dead, though nobody told them.
    dead: AtomicUsize,
    drops: AtomicUsize,
    refuses: AtomicBool,
    refuses_next: AtomicUsize,
    refusals: AtomicUsize,
    /// How the next statement is stopped, if it is, and the handle that stops its run.
    stop: Mutex<Option<(Stopped, Arc<Stop>)>>,
    /// Whether the connection ends right after the next statement.
    ends_after_next: AtomicBool,
    refuses_schemas: AtomicBool,
    schema_reads: AtomicUsize,
    ran: Mutex<Vec<String>>,
}

impl Server {
    pub fn source(&self) -> Source {
        Source::direct(Arc::new(self.clone()), ConnectionTarget::default(), "Shop")
    }

    /// Ends every connection open now.
    pub fn restart(&self) {
        self.0
            .dead
            .store(self.0.connects.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Drops the connection under each of the next `times` pieces of work.
    pub fn drop_next(&self, times: usize) {
        self.0.drops.store(times, Ordering::Relaxed);
    }

    pub fn refuse(&self, refuses: bool) {
        self.0.refuses.store(refuses, Ordering::Relaxed);
    }

    /// Refuses the next `times` connections.
    pub fn refuse_next(&self, times: usize) {
        self.0.refuses_next.store(times, Ordering::Relaxed);
    }

    /// Stops the run that `stop` belongs to while its next statement runs.
    pub fn stop_next(&self, how: Stopped, stop: &Arc<Stop>) {
        *self.0.stop.lock().unwrap_or_else(PoisonError::into_inner) = Some((how, stop.clone()));
    }

    /// Ends the connection right after the next statement, which still succeeds.
    pub fn end_after_next(&self) {
        self.0.ends_after_next.store(true, Ordering::Relaxed);
    }

    /// How many connections were refused.
    pub fn refusals(&self) -> usize {
        self.0.refusals.load(Ordering::Relaxed)
    }

    pub fn refuse_schemas(&self, refuses: bool) {
        self.0.refuses_schemas.store(refuses, Ordering::Relaxed);
    }

    pub fn connects(&self) -> usize {
        self.0.connects.load(Ordering::Relaxed)
    }

    /// How often the list of schemas was read.
    pub fn schema_reads(&self) -> usize {
        self.0.schema_reads.load(Ordering::Relaxed)
    }

    /// The statements that ran to their end, marked when they ran read-only.
    pub fn ran(&self) -> Vec<String> {
        self.0.ran.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Driver for Server {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    fn capabilities(&self) -> Capabilities {
        DemoDriver.capabilities()
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        let next = self.0.refuses_next.load(Ordering::Relaxed);
        self.0.refuses_next.store(next.saturating_sub(1), Ordering::Relaxed);
        if next > 0 || self.0.refuses.load(Ordering::Relaxed) {
            self.0.refusals.fetch_add(1, Ordering::Relaxed);
            return Err(DbError::new("connection refused"));
        }
        Ok(Box::new(Connection {
            number: self.0.connects.fetch_add(1, Ordering::Relaxed) + 1,
            server: self.0.clone(),
            closed: false,
            let_go: false,
        }))
    }
}

struct Connection {
    number: usize,
    server: Arc<State>,
    closed: bool,
    /// Given up after a stop; the next statement opens another.
    let_go: bool,
}

impl Connection {
    fn alive(&mut self) -> Result<(), DbError> {
        self.closed |= self.number <= self.server.dead.load(Ordering::Relaxed);
        if self.closed {
            return Err(DbError::new("connection closed"));
        }
        Ok(())
    }

    fn work(&mut self) -> Result<(), DbError> {
        self.alive()?;
        let drops = self.server.drops.load(Ordering::Relaxed);
        if drops > 0 {
            self.server.drops.store(drops - 1, Ordering::Relaxed);
            self.closed = true;
            return Err(DbError::new("connection closed"));
        }
        Ok(())
    }
}

impl Session for Connection {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.alive()?;
        Ok(ServerInfo {
            database: "shop".to_owned(),
            ..ServerInfo::default()
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        self.work()?;
        Ok(Vec::new())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.work()?;
        self.server.schema_reads.fetch_add(1, Ordering::Relaxed);
        if self.server.refuses_schemas.load(Ordering::Relaxed) {
            return Err(DbError::new("permission denied"));
        }
        Ok(Vec::new())
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.work()?;
        Err(DbError::new("no such table"))
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if std::mem::take(&mut self.let_go) {
            self.number = self.server.connects.fetch_add(1, Ordering::Relaxed) + 1;
        }
        self.work()?;
        let stopped = self.server.stop.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((how, stop)) = stopped {
            stop.request();
            self.let_go = how != Stopped::Kept;
            sink(Event::Transaction(Transaction::Idle));
            if how == Stopped::Failed {
                return Err(DbError::new("duplicate key"));
            }
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let marked = if options.read_only {
            format!("{sql} (read-only)")
        } else {
            sql.to_owned()
        };
        self.server
            .ran
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(marked);
        if sql == "BEGIN" {
            sink(Event::Transaction(Transaction::Open));
        }
        if sql == "COMMIT" {
            sink(Event::Transaction(Transaction::Idle));
        }
        sink(Event::Finished(Finish::Changed(0, Duration::ZERO)));
        self.let_go = self.server.ends_after_next.swap(false, Ordering::Relaxed);
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(Ignored)
    }

    fn is_closed(&self) -> bool {
        self.closed || self.let_go
    }

    fn was_ended(&mut self) -> bool {
        !self.let_go && self.alive().is_err()
    }
}

struct Ignored;

impl Cancel for Ignored {
    fn cancel(&self) {}
}
