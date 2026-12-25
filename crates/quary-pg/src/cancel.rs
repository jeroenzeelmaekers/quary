//! Stopping a session's runs from another thread: a cancel request for the statement in flight, and
//! ending the connection when that is not enough.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use postgres::types::Type;
use postgres::{CancelToken, Config};
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::driver::{Cancel, DISCONNECT_LIMIT, Disconnected, OnDisconnected};

/// Ends the backend only while it still holds that transaction, so a pooler's backend that went to
/// another client, or a new one with the same process id, is left alone.
const END_BACKEND: &str = "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE pid = $1 \
    AND to_char(xact_start AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US') = $2";

/// Whether that backend holds the transaction, asked again until it does not: the server answers
/// [`END_BACKEND`] once the signal is sent, and a backend that hangs keeps its locks after that.
/// Postgres before 14 cannot wait for it by itself.
const HOLDS_TRANSACTION: &str = "SELECT count(*) > 0 FROM pg_stat_activity WHERE pid = $1 \
    AND to_char(xact_start AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US') = $2";

/// The wait before asking [`HOLDS_TRANSACTION`] again.
const ASK_AGAIN: Duration = Duration::from_millis(50);

/// The session's runs, counted, so a cancel reaches only the run it was asked for. The lock is
/// never held across network I/O, so a cancel from the UI thread never waits on the server.
#[derive(Default)]
pub struct Runs {
    state: Mutex<RunState>,
    /// A run returned or the backend ended.
    over: Condvar,
}

#[derive(Default)]
pub struct RunState {
    run: u64,
    /// Whether a run has not returned, from before its statement until its transaction is known.
    busy: bool,
    /// The token of the statement in flight; `None` while idle.
    running: Option<CancelToken>,
    pub cancelled: bool,
    /// The session was let go of: it never sends another statement.
    disconnected: bool,
    /// The server ended the session's backend.
    backend_ended: bool,
    /// The last run returned because its connection broke, so the server may still be at it.
    broke: bool,
    /// One for each cancel request of the run, which hears when it was sent, or could not be.
    requests: Vec<Receiver<()>>,
    /// The backend that holds the open transaction, `None` while none is open or when the server does
    /// not tell. Without one a disconnect only cancels, and says what it could not confirm.
    pub holder: Option<Holder>,
}

/// A backend and the transaction it holds, which tells it from a later one with the same process id.
#[derive(Clone)]
pub struct Holder {
    pub pid: i32,
    pub began: String,
}

impl RunState {
    /// Whether the backend may still hold the transaction of the last run.
    fn may_hold(&self) -> bool {
        (self.busy || self.broke) && !self.backend_ended
    }
}

impl Runs {
    /// A run begins, unless the session was let go of.
    pub fn enter(&self) -> bool {
        let mut state = self.state();
        state.busy = !state.disconnected;
        state.broke = false;
        state.busy
    }

    /// The run that began returns, because its connection `broke` or with an answer.
    pub fn leave(&self, broke: bool) {
        let mut state = self.state();
        state.busy = false;
        state.broke = broke;
        drop(state);
        self.over.notify_all();
    }

    /// The run's statement is about to be sent, unless the session was let go of meanwhile.
    pub fn start(&self, token: CancelToken) -> bool {
        let mut state = self.state();
        if state.disconnected {
            return false;
        }
        state.run += 1;
        state.running = Some(token);
        state.cancelled = false;
        state.requests.clear();
        true
    }

    /// Ends the statement and tells whether a cancel request was sent for it.
    pub fn end(&self) -> bool {
        let mut state = self.state();
        state.running = None;
        state.cancelled
    }

    pub fn is_disconnected(&self) -> bool {
        self.state().disconnected
    }

    /// Waits up to `timeout` until the last run's cancel requests have gone out, and returns how
    /// many there were.
    pub fn wait_for_requests(&self, timeout: Duration) -> usize {
        let deadline = Instant::now() + timeout;
        let requests = std::mem::take(&mut self.state().requests);
        for request in &requests {
            let _ = request.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        requests.len()
    }

    fn backend_ended(&self) {
        self.state().backend_ended = true;
        self.over.notify_all();
    }

    /// Waits up to `limit` until the connection can hold no transaction any more: its backend ended,
    /// or its run returned with an answer to a session that closes it.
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

    pub fn state(&self) -> MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Marks the run in flight cancelled, which retires its connection when it returns outside a
/// transaction, and sends the cancel request from a thread of its own, since that opens a
/// connection to the server.
pub struct PgCancel {
    pub runs: Arc<Runs>,
    pub config: Config,
    pub connector: MakeRustlsConnect,
}

impl Cancel for PgCancel {
    fn cancel(&self) {
        let (sent, request) = mpsc::channel();
        let token = {
            let mut state = self.runs.state();
            let Some(token) = state.running.clone() else { return };
            state.cancelled = true;
            state.requests.push(request);
            token
        };
        let connector = self.connector.clone();
        in_background(move || {
            let _ = token.cancel_query(connector);
            let _ = sent.send(());
        });
    }

    /// Sends a cancel request, which needs no free connection, and beside it ends the backend from a
    /// connection of its own, since one that runs a statement does not notice that its client is
    /// gone. Whichever the server hears first is enough, as the session closes its connection once
    /// the statement returns.
    fn disconnect(&self, heard: OnDisconnected) {
        let (busy, token, holder) = {
            let mut state = self.runs.state();
            state.disconnected = true;
            state.cancelled |= state.running.is_some();
            (state.busy, state.running.clone(), state.holder.clone())
        };
        if !busy {
            heard.say(Disconnected::Ended);
            return;
        }
        if let Some(token) = token {
            let connector = self.connector.clone();
            in_background(move || {
                let _ = token.cancel_query(connector);
            });
        }
        if let Some(holder) = holder {
            let (runs, config, connector) = (self.runs.clone(), self.config.clone(), self.connector.clone());
            let deadline = Instant::now() + DISCONNECT_LIMIT;
            in_background(move || {
                if end_backend(&config, connector, &holder, deadline) {
                    runs.backend_ended();
                }
            });
        }
        let runs = self.runs.clone();
        in_background(move || heard.say(runs.wait_until_over(DISCONNECT_LIMIT)));
    }
}

pub(crate) fn in_background(work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("quary.pg.cancel".into()).spawn(work);
}

/// Whether the server ended the backend that holds a transaction, and it was gone by `deadline`.
fn end_backend(config: &Config, connector: MakeRustlsConnect, holder: &Holder, deadline: Instant) -> bool {
    let Ok(mut client) = config.connect(connector) else {
        return false;
    };
    let mut ask = |sql: &str| {
        let rows = client
            .query_typed(sql, &[(&holder.pid, Type::INT4), (&holder.began, Type::TEXT)])
            .ok()?;
        rows.first()?.try_get::<_, bool>(0).ok()
    };
    ask(END_BACKEND) == Some(true) && is_gone_by(deadline, || ask(HOLDS_TRANSACTION))
}

/// Asks `holds` until it says no, and gives up at `deadline` or when there is no answer.
fn is_gone_by(deadline: Instant, mut holds: impl FnMut() -> Option<bool>) -> bool {
    loop {
        match holds() {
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
    fn a_session_that_was_let_go_of_never_runs_again() {
        let runs = Runs::default();
        assert!(runs.enter());
        runs.leave(false);
        runs.state().disconnected = true;
        assert!(!runs.enter());
        assert_eq!(runs.wait_until_over(SOON), Disconnected::Ended);
    }

    #[test]
    fn a_connection_ended_once_its_run_was_answered_or_its_backend_is_gone() {
        let ends: [fn(&Runs); 2] = [|runs: &Runs| runs.leave(false), Runs::backend_ended];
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
    fn a_run_whose_connection_broke_leaves_the_backend_unknown() {
        let runs = Runs::default();
        assert!(runs.enter());
        runs.leave(true);
        assert_eq!(runs.wait_until_over(SOON), Disconnected::Unconfirmed);
        runs.backend_ended();
        assert_eq!(runs.wait_until_over(SOON), Disconnected::Ended);
    }

    #[test]
    fn a_backend_is_gone_only_once_the_server_no_longer_lists_it() {
        let mut answers = [Some(true), Some(true), Some(false)].into_iter();
        assert!(is_gone_by(Instant::now() + LONG, || answers.next().flatten()));
        assert_eq!(answers.next(), None);
        assert!(!is_gone_by(Instant::now() + SOON, || Some(true)));
        assert!(!is_gone_by(Instant::now() + LONG, || None));
    }
}
