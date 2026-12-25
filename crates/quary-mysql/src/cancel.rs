//! Stopping a session's runs from another thread: `KILL QUERY` for the statement in flight, and
//! `KILL` for the connection when that is not enough. Both go over a second connection.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quary_core::driver::{Cancel, DISCONNECT_LIMIT, Disconnected, OnDisconnected};

use crate::ask::scalar;
use crate::wire::{self, Closer, Connection, Options, WireError};

/// How long a stop may take, connecting included, before it counts as not answered.
const STOP_LIMIT: Duration = Duration::from_secs(5);

/// How long the rest of a query is still read once the server could not be asked to stop it, before its
/// connection is closed.
const READ_ON: Duration = Duration::from_secs(2);

/// The wait before asking again whether a connection is gone.
const ASK_AGAIN: Duration = Duration::from_millis(50);

/// The server's error for a connection that does not exist.
const NO_SUCH_THREAD: u16 = 1094;

/// What tells one server from another behind the same address, whose connection of the same number
/// belongs to somebody else. Two servers made from one image can share their host name and port, and only
/// MySQL has more to go by.
pub(crate) fn server_name(connection: &mut Connection) -> Result<Option<String>, WireError> {
    let sql = if connection.is_mariadb() {
        "SELECT CONCAT(@@hostname, ':', @@port)"
    } else {
        "SELECT CONCAT(@@server_uuid, ':', @@hostname, ':', @@port)"
    };
    scalar(connection, sql)
}

/// What came of asking the server to stop a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The server stopped it, or it was over. Whatever the request can still reach is the statement
    /// that comes next on that connection.
    Killed,
    /// The server was not asked, so nothing is on its way.
    NotSent,
    /// It was asked and did not answer, so a later statement may still be hit.
    Unanswered,
    /// It could not be asked, and the connection was closed instead.
    HungUp,
}

/// Everything another thread needs to stop one connection's statement.
#[derive(Debug)]
pub(crate) struct Stopper {
    /// How to reach the same server again: the address that answered, and no database.
    pub options: Options,
    pub server: Option<String>,
    pub id: u64,
    pub closer: Closer,
    /// Whether closing the connection ends the statement without losing anything: a query outside a
    /// transaction.
    pub may_hang_up: bool,
}

impl Stopper {
    /// Asks the server to stop the statement, and closes the connection when that fails and loses
    /// nothing.
    pub fn stop(&self) -> Stop {
        self.stop_unless(|| false)
    }

    /// [`Stopper::stop`], which leaves the connection alone when the statement `is_over` after all.
    fn stop_unless(&self, is_over: impl FnOnce() -> bool) -> Stop {
        let stop = self.kill_query();
        if matches!(stop, Stop::NotSent | Stop::Unanswered) && self.may_hang_up && !is_over() {
            self.closer.close();
            return Stop::HungUp;
        }
        stop
    }

    fn kill_query(&self) -> Stop {
        let Some(mut connection) = self.second_connection(Instant::now() + STOP_LIMIT) else {
            return Stop::NotSent;
        };
        match connection.query(&format!("KILL QUERY {}", self.id)) {
            Ok(_) => Stop::Killed,
            Err(WireError::Server(err)) if err.code == NO_SUCH_THREAD => Stop::Killed,
            Err(WireError::Server(_) | WireError::Refused(_)) => Stop::NotSent,
            Err(WireError::Ended(_) | WireError::Io(_) | WireError::Protocol(_)) => Stop::Unanswered,
        }
    }

    /// Whether the server ended the connection, with its transaction, and no longer listed it by
    /// `deadline`: until then it may hold its locks.
    fn kill_connection(&self, deadline: Instant) -> bool {
        let Some(mut connection) = self.second_connection(deadline) else {
            return false;
        };
        match connection.query(&format!("KILL {}", self.id)) {
            Ok(_) => {}
            Err(WireError::Server(err)) if err.code == NO_SUCH_THREAD => return true,
            Err(_) => return false,
        }
        let listed = format!(
            "SELECT COUNT(*) FROM information_schema.processlist WHERE id = {}",
            self.id
        );
        is_gone_by(deadline, || Some(scalar(&mut connection, &listed).ok()?? != "0"))
    }

    /// A connection to the server the statement runs on, which answers until `deadline`.
    fn second_connection(&self, deadline: Instant) -> Option<Connection> {
        let options = Options {
            timeout: deadline.saturating_duration_since(Instant::now()),
            ..self.options.clone()
        };
        let mut connection = wire::connect(&options).ok()?;
        connection.set_deadline(Some(deadline)).ok()?;
        (server_name(&mut connection).ok()? == self.server).then_some(connection)
    }
}

/// The session's runs. The lock is never held across network I/O, so a cancel from the UI thread never
/// waits on the server.
#[derive(Default)]
pub(crate) struct Runs {
    state: Mutex<RunState>,
    /// A run returned or the connection ended.
    over: Condvar,
}

#[derive(Default)]
struct RunState {
    /// Whether a run has not returned, from before it connects until its transaction is known.
    busy: bool,
    /// Ends the attempt to connect that is under way.
    opening: Option<Closer>,
    /// What stops the statement in flight; `None` while there is none.
    running: Option<Arc<Stopper>>,
    cancelled: bool,
    /// The session was let go of: it never sends another statement.
    disconnected: bool,
    /// The server ended the session's connection.
    ended: bool,
    /// The last run returned because its connection broke, so the server may still be at it.
    broke: bool,
    /// The requests to stop the run's statement, each of which hears what came of it.
    requests: Vec<Receiver<Stop>>,
    /// Whether one of them was not answered yet.
    is_stopping: bool,
}

impl RunState {
    /// Whether the server may still hold the transaction of the last run.
    fn may_hold(&self) -> bool {
        (self.busy || self.broke) && !self.ended
    }

    fn is_stopped(&self) -> bool {
        self.cancelled || self.disconnected
    }
}

impl Runs {
    /// A run begins, unless the session was let go of.
    pub fn enter(&self) -> bool {
        let mut state = self.state();
        state.busy = !state.disconnected;
        state.broke = false;
        state.cancelled = false;
        state.requests.clear();
        state.is_stopping = false;
        state.busy
    }

    /// The run that began returns, because its connection `broke` or with an answer.
    pub fn leave(&self, broke: bool) {
        let mut state = self.state();
        state.busy = false;
        state.cancelled = false;
        state.broke = broke;
        drop(state);
        self.over.notify_all();
    }

    /// The session opens a connection, which `closer` ends at once when the run was stopped already.
    pub fn opens(&self, closer: Closer) {
        let mut state = self.state();
        if state.is_stopped() {
            closer.close();
        }
        state.opening = Some(closer);
    }

    pub fn opened(&self) {
        self.state().opening = None;
    }

    /// The run's statement is about to be sent, unless it was stopped meanwhile.
    pub fn start(&self, stopper: Arc<Stopper>) -> bool {
        let mut state = self.state();
        if state.is_stopped() {
            return false;
        }
        state.running = Some(stopper);
        true
    }

    /// The statement is over. Nothing asks the server to stop it from here on, and this returns what
    /// came of the requests so far once each has an answer, `None` without one.
    pub fn end(&self) -> Option<Vec<Stop>> {
        let (cancelled, requests) = {
            let mut state = self.state();
            state.running = None;
            (state.cancelled, std::mem::take(&mut state.requests))
        };
        cancelled.then(|| {
            requests
                .iter()
                .map(|request| request.recv().unwrap_or(Stop::NotSent))
                .collect()
        })
    }

    pub fn is_stopped(&self) -> bool {
        self.state().is_stopped()
    }

    pub fn is_disconnected(&self) -> bool {
        self.state().disconnected
    }

    fn connection_ended(&self) {
        self.state().ended = true;
        self.over.notify_all();
    }

    /// Waits up to `limit` until the connection can hold no transaction any more.
    fn wait_until_over(&self, limit: Duration) -> Disconnected {
        let state = self
            .over
            .wait_timeout_while(self.state(), limit, |state| state.may_hold())
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        if state.may_hold() {
            Disconnected::Unconfirmed
        } else {
            Disconnected::Ended
        }
    }

    fn state(&self) -> MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Stops `stopper`'s statement once `grace` is over, unless the returned timer was told before. When the
/// server cannot be asked, the statement has [`READ_ON`] left to end by itself.
pub(crate) struct Timer {
    ended: mpsc::Sender<()>,
    stop: Receiver<Option<Stop>>,
}

impl Timer {
    pub fn start(stopper: Arc<Stopper>, grace: Duration) -> Timer {
        let (ended, waiting) = mpsc::channel();
        let (said, stop) = mpsc::channel();
        in_background(move || {
            let is_over_in = |limit| waiting.recv_timeout(limit) != Err(RecvTimeoutError::Timeout);
            let stop = (!is_over_in(grace)).then(|| stopper.stop_unless(|| is_over_in(READ_ON)));
            let _ = said.send(stop);
        });
        Timer { ended, stop }
    }

    /// The statement is over. Returns what came of the stop, `None` when it was never asked for.
    pub fn end(self) -> Option<Stop> {
        drop(self.ended);
        self.stop.recv().ok().flatten()
    }
}

pub(crate) struct MySqlCancel(pub Arc<Runs>);

impl Cancel for MySqlCancel {
    /// Sends one request at a time, since each opens a connection, and a new one once the last has
    /// its answer.
    fn cancel(&self) {
        let (said, request) = mpsc::channel();
        let stopper = {
            let mut state = self.0.state();
            if !state.busy {
                return;
            }
            state.cancelled = true;
            if let Some(opening) = &state.opening {
                opening.close();
            }
            let Some(stopper) = state.running.clone().filter(|_| !state.is_stopping) else {
                return;
            };
            state.is_stopping = true;
            state.requests.push(request);
            stopper
        };
        let runs = self.0.clone();
        in_background(move || {
            let stop = stopper.stop();
            runs.state().is_stopping = false;
            let _ = said.send(stop);
        });
    }

    /// Ends the connection from a second one, since a server runs a statement on after its client is
    /// gone. The session closes its own end when the server has answered, or when the time is up, so
    /// that a run which waits for an answer returns.
    fn disconnect(&self, heard: OnDisconnected) {
        let (busy, stopper) = {
            let mut state = self.0.state();
            state.disconnected = true;
            if let Some(opening) = &state.opening {
                opening.close();
            }
            (state.busy, state.running.clone())
        };
        if !busy {
            heard.say(Disconnected::Ended);
            return;
        }
        if let Some(stopper) = stopper.clone() {
            let runs = self.0.clone();
            let deadline = Instant::now() + DISCONNECT_LIMIT;
            in_background(move || {
                if stopper.kill_connection(deadline) {
                    runs.connection_ended();
                }
            });
        }
        let runs = self.0.clone();
        in_background(move || {
            heard.say(runs.wait_until_over(DISCONNECT_LIMIT));
            if let Some(stopper) = stopper {
                stopper.closer.close();
            }
        });
    }
}

fn in_background(work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("quary.mysql.cancel".into())
        .spawn(work);
}

/// Asks `is_listed` until it says no, and gives up at `deadline` or when there is no answer.
fn is_gone_by(deadline: Instant, mut is_listed: impl FnMut() -> Option<bool>) -> bool {
    loop {
        match is_listed() {
            Some(false) => return true,
            Some(true) if Instant::now() < deadline => std::thread::sleep(ASK_AGAIN),
            Some(true) | None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(20);
    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn a_cancel_while_nothing_runs_does_not_reach_the_next_run() {
        let runs = Arc::new(Runs::default());
        MySqlCancel(runs.clone()).cancel();
        assert!(runs.enter());
        assert!(!runs.is_stopped());
        assert_eq!(runs.end(), None);
    }

    #[test]
    fn a_cancel_before_the_statement_is_sent_stops_it_without_a_request() {
        let runs = Arc::new(Runs::default());
        assert!(runs.enter());
        MySqlCancel(runs.clone()).cancel();
        assert!(runs.is_stopped());
        assert_eq!(runs.end(), Some(Vec::new()));
        runs.leave(false);
        assert!(!runs.is_stopped(), "what connects between runs is not stopped");
        assert!(runs.enter());
        assert!(!runs.is_stopped());
    }

    #[test]
    fn a_session_that_was_let_go_of_never_runs_again() {
        let runs = Arc::new(Runs::default());
        let (said, heard) = mpsc::channel();
        MySqlCancel(runs.clone()).disconnect(OnDisconnected::new(move |what| {
            let _ = said.send(what);
        }));
        assert_eq!(heard.try_recv(), Ok(Disconnected::Ended));
        assert!(!runs.enter());
        assert!(runs.is_disconnected());
    }

    #[test]
    fn a_connection_ended_once_its_run_was_answered_or_the_server_let_it_go() {
        let ends: [fn(&Runs); 2] = [|runs: &Runs| runs.leave(false), Runs::connection_ended];
        for ends in ends {
            let runs = Arc::new(Runs::default());
            assert!(runs.enter());
            assert_eq!(runs.wait_until_over(SOON), Disconnected::Unconfirmed);
            let ending = runs.clone();
            let thread = std::thread::spawn(move || {
                std::thread::sleep(SOON);
                ends(&ending);
            });
            let asked = Instant::now();
            assert_eq!(runs.wait_until_over(LONG), Disconnected::Ended);
            assert!(asked.elapsed() < LONG, "the wait ends when it is told");
            thread.join().expect("the other thread does not panic");
        }
    }

    #[test]
    fn a_run_whose_connection_broke_leaves_the_server_unknown() {
        let runs = Runs::default();
        assert!(runs.enter());
        runs.leave(true);
        assert_eq!(runs.wait_until_over(SOON), Disconnected::Unconfirmed);
        runs.connection_ended();
        assert_eq!(runs.wait_until_over(SOON), Disconnected::Ended);
    }

    #[test]
    fn a_connection_is_gone_only_once_the_server_no_longer_lists_it() {
        let mut answers = [Some(true), Some(true), Some(false)].into_iter();
        assert!(is_gone_by(Instant::now() + LONG, || answers.next().flatten()));
        assert_eq!(answers.next(), None);
        assert!(!is_gone_by(Instant::now() + SOON, || Some(true)));
        assert!(!is_gone_by(Instant::now() + LONG, || None));
    }
}
