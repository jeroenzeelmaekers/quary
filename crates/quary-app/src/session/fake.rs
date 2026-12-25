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
use quary_core::object::DbObject;

use crate::demo::DemoDriver;
use crate::source::Source;

#[derive(Default)]
pub struct Server {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
pub struct State {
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
        }))
    }
}

struct FakeSession {
    server: Arc<Server>,
    transaction: Transaction,
    closed: bool,
}

impl FakeSession {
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

    fn run(&mut self, sql: &str, _options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if self.closed {
            return self.lost("connection closed");
        }
        self.server.change(|state| state.ran.push(sql.to_owned()));
        let (holds_commits, fails_when_stopped, last_answer) = {
            let state = self.server.state();
            (state.holds_commits, state.fails_when_stopped, state.last_answer)
        };
        let mut finish = Finish::Changed(1, Duration::ZERO);
        match sql {
            "BEGIN" => self.transaction = Transaction::Open,
            "ROLLBACK" => self.transaction = Transaction::Idle,
            "COMMIT" => {
                if holds_commits && self.server.hold(false) {
                    return self.lost("terminated by administrator command");
                }
                self.transaction = Transaction::Idle;
            }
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
