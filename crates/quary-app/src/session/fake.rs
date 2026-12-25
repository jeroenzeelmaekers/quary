//! A server behind the driver traits, for tests that need to know what reached it: it records the
//! statements it runs, holds `WAIT` until it is stopped, and drops a connection when told to.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quary_core::capabilities::Capabilities;
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{
    Cancel, ConnectionTarget, Disconnected, Driver, DriverKind, Event, Finish, OnDisconnected, RunOptions, ServerInfo,
    Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{ColumnInfo, Key, TableStructure};
use quary_core::type_class::TypeClass;

use crate::demo::{DemoDriver, clause};
use crate::source::Source;

/// A table of numbered rows with a name, for [`State::structure`].
pub fn items() -> TableStructure {
    let columns = [("id", "int4", TypeClass::Number), ("name", "text", TypeClass::Text)];
    let described = |(name, type_name, type_class): (&str, &str, TypeClass)| ColumnInfo {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        type_class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: name != "id",
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    };
    TableStructure {
        columns: columns.into_iter().map(described).collect(),
        primary_key: Some(Key {
            name: "items_pkey".to_owned(),
            columns: vec!["id".to_owned()],
        }),
        ..TableStructure::default()
    }
}

#[derive(Default)]
pub struct Server {
    state: Mutex<State>,
    changed: Condvar,
}

/// How a statement goes wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The server refuses it, which fails the transaction.
    Refused,
    /// The driver panics.
    Panic,
    /// The connection says it failed without being closed, and the transaction is still open.
    Unanswered,
    /// As [`Fault::Unanswered`], and the transaction is over.
    Idle,
    /// The connection is lost.
    Closed,
    /// It touches no row.
    Missed,
    /// It waits as `WAIT` does until it is stopped.
    Held,
}

#[derive(Default)]
pub struct State {
    /// What every table looks like. With it a `SELECT` returns the rows its `LIMIT` and `OFFSET` ask
    /// for, numbered from 1, and is refused inside a transaction, where only the rows an unconfirmed
    /// commit would have changed can be counted.
    pub structure: Option<TableStructure>,
    /// The statements that start so go wrong.
    pub fault: Option<(&'static str, Fault)>,
    /// A `ROLLBACK` is cancelled, so the transaction stays.
    pub keeps_transactions: bool,
    /// What someone else named every row meanwhile.
    pub renamed: Option<&'static str>,
    /// How many statements were to run read-only.
    pub read_only: usize,
    /// The updates that were committed.
    pub saved: Vec<String>,
    pub ran: Vec<String>,
    pub connects: usize,
    pub cancels: usize,
    pub disconnects: usize,
    /// Requests to disconnect go unanswered until the test answers them, and end nothing.
    pub holds_disconnects: bool,
    pub unanswered: Vec<OnDisconnected>,
    /// Cancel requests get lost.
    pub is_deaf: bool,
    /// A `COMMIT` waits as `WAIT` does, and a cancel does not reach it.
    pub holds_commits: bool,
    /// `WAIT` fails with an error of its own when it is stopped, and its connection is retired.
    pub fails_when_stopped: bool,
    /// The statement whose answer is the last thing its connection carries.
    pub last_answer: Option<&'static str>,
    waiting: bool,
}

impl Server {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn source(self: &Arc<Server>) -> Source {
        Source::direct(Arc::new(FakeDriver(self.clone())), ConnectionTarget::default(), "Fake")
    }

    /// How many cancel requests and how many requests to disconnect were sent.
    pub fn requests(&self) -> (usize, usize) {
        let state = self.state();
        (state.cancels, state.disconnects)
    }

    /// Waits until a statement waits to be stopped.
    pub fn until_waiting(&self) {
        let state = self
            .changed
            .wait_timeout_while(self.state(), Duration::from_secs(5), |state| !state.waiting)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        assert!(state.waiting, "no statement waits: {:?}", state.ran);
    }

    /// Says `what` became of every request to disconnect that waits for an answer.
    pub fn answer_disconnects(&self, what: Disconnected) {
        let unanswered = std::mem::take(&mut self.state().unanswered);
        for heard in unanswered {
            heard.say(what);
        }
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.changed.notify_all();
    }

    /// Holds the statement until it is stopped, and tells whether the connection was ended.
    fn hold(&self, hears_cancel: bool) -> bool {
        self.change(|state| state.waiting = true);
        let mut state = self
            .changed
            .wait_while(self.state(), |state| {
                state.disconnects == 0 && (state.is_deaf || !hears_cancel || state.cancels == 0)
            })
            .unwrap_or_else(PoisonError::into_inner);
        state.waiting = false;
        state.disconnects > 0
    }
}

struct FakeDriver(Arc<Server>);

impl Driver for FakeDriver {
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
        self.0.change(|state| state.connects += 1);
        Ok(Box::new(FakeSession {
            server: self.0.clone(),
            transaction: Transaction::Idle,
            closed: false,
            pending: Vec::new(),
        }))
    }
}

struct FakeSession {
    server: Arc<Server>,
    transaction: Transaction,
    closed: bool,
    /// The updates of the open transaction.
    pending: Vec<String>,
}

impl FakeSession {
    /// Answers a `SELECT` on a table of `structure`.
    fn select(&self, structure: &TableStructure, sql: &str, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if sql.starts_with("SELECT COUNT(") {
            let count = match self.transaction {
                Transaction::Idle => 100_000,
                _ => usize::from(self.server.state().saved.is_empty()),
            };
            sink(Event::Rows(vec![Box::from([Some(count.to_string().into())])]));
            sink(Event::Finished(Finish::Done(Duration::ZERO)));
            return Ok(());
        }
        if self.transaction != Transaction::Idle {
            return Err(DbError::new("a query cannot run read-only inside an open transaction"));
        }
        let columns = structure.columns.iter().enumerate();
        let columns = columns.map(|(i, c)| Column::new(i, &c.name, &c.type_name, c.type_class));
        sink(Event::Begin(columns.collect()));
        let (limit, offset) = (clause(sql, "LIMIT").unwrap_or(1), clause(sql, "OFFSET").unwrap_or(0));
        let renamed = self.server.state().renamed;
        let value = |column: &ColumnInfo, n: u64| match renamed {
            Some(name) if column.name == "name" => name.into(),
            _ => n.to_string().into(),
        };
        let row = |n: u64| -> Row { structure.columns.iter().map(|c| Some(value(c, n))).collect() };
        sink(Event::Rows((offset + 1..=offset + limit).map(row).collect()));
        sink(Event::Finished(Finish::Done(Duration::ZERO)));
        Ok(())
    }

    fn go_wrong(&mut self, fault: Fault, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let finish = match fault {
            Fault::Panic => panic!("the driver failed"),
            Fault::Closed => return self.lost("connection closed"),
            Fault::Refused => {
                self.transaction = Transaction::Failed;
                return Err(DbError::new("refused"));
            }
            Fault::Unanswered | Fault::Idle => {
                if fault == Fault::Idle {
                    self.pending.clear();
                    self.transaction = Transaction::Idle;
                }
                return Err(DbError {
                    sqlstate: Some("08006".to_owned()),
                    ..DbError::new("connection failure")
                });
            }
            Fault::Missed => Finish::Changed(0, Duration::ZERO),
            Fault::Held if self.server.hold(true) => return self.lost("terminated by administrator command"),
            Fault::Held => {
                self.transaction = Transaction::Failed;
                Finish::Cancelled
            }
        };
        sink(Event::Finished(finish));
        Ok(())
    }

    fn lost(&mut self, message: &str) -> Result<(), DbError> {
        self.closed = true;
        Err(DbError::new(message))
    }
}

impl Session for FakeSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        let structure = self.server.state().structure.clone();
        structure.ok_or_else(|| DbError::new("no such table"))
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if self.closed {
            return self.lost("connection closed");
        }
        self.server.change(|state| {
            state.ran.push(sql.to_owned());
            state.read_only += usize::from(options.read_only);
        });
        let (structure, fault) = {
            let state = self.server.state();
            (state.structure.clone(), state.fault)
        };
        if let Some((_, fault)) = fault.filter(|(start, _)| sql.starts_with(start)) {
            return self.go_wrong(fault, sink);
        }
        if let Some(structure) = structure.filter(|_| sql.starts_with("SELECT")) {
            return self.select(&structure, sql, sink);
        }
        let (holds_commits, fails_when_stopped, last_answer) = {
            let state = self.server.state();
            (state.holds_commits, state.fails_when_stopped, state.last_answer)
        };
        let mut finish = Finish::Changed(1, Duration::ZERO);
        match sql {
            "BEGIN" => self.transaction = Transaction::Open,
            "ROLLBACK" if self.server.state().keeps_transactions => finish = Finish::Cancelled,
            "ROLLBACK" => {
                self.pending.clear();
                self.transaction = Transaction::Idle;
            }
            "COMMIT" => {
                if holds_commits && self.server.hold(false) {
                    return self.lost("terminated by administrator command");
                }
                self.transaction = Transaction::Idle;
                let saved = std::mem::take(&mut self.pending);
                self.server.change(|state| state.saved.extend(saved));
            }
            _ if sql.starts_with("UPDATE") => self.pending.push(sql.to_owned()),
            "WAIT" => {
                if self.server.hold(true) {
                    return self.lost("terminated by administrator command");
                }
                if fails_when_stopped {
                    return self.lost("division by zero");
                }
                finish = Finish::Cancelled;
                if self.transaction == Transaction::Open {
                    self.transaction = Transaction::Failed;
                }
            }
            _ => {}
        }
        sink(Event::Transaction(self.transaction));
        sink(Event::Finished(finish));
        self.closed = last_answer == Some(sql);
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(FakeCancel(self.server.clone()))
    }

    fn transaction_state(&self) -> Transaction {
        if self.closed {
            Transaction::Idle
        } else {
            self.transaction
        }
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

struct FakeCancel(Arc<Server>);

impl Cancel for FakeCancel {
    fn cancel(&self) {
        self.0.change(|state| state.cancels += 1);
    }

    fn disconnect(&self, heard: OnDisconnected) {
        if self.0.state().holds_disconnects {
            self.0.change(|state| state.unanswered.push(heard));
            return;
        }
        self.0.change(|state| state.disconnects += 1);
        heard.say(Disconnected::Ended);
    }
}
