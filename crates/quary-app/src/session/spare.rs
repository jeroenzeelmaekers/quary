//! The connections the window can do without for a while, which other sessions may take when the
//! server has none left.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quary_core::error::DbError;
use quary_core::session::Stop;

use super::runner::Task;

/// The waits before each new try to connect once the spare session closed: the server counts a
/// connection until its backend is gone, some time after it was closed.
pub const RELEASE_WAITS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(150),
    Duration::from_millis(500),
];

/// How long a session waits for a spare one to close whose job was stopped.
const LONGEST_CLOSE: Duration = Duration::from_secs(2);

/// How long a session waits for a spare one to finish its job by itself and close.
const LONGEST_JOB: Duration = Duration::from_millis(500);

/// The codes PgBouncer and Supavisor send for every refusal, a wrong password included, so only the
/// words tell that the pooler is full.
const POOLERS: [&str; 2] = ["08P01", "XX000"];
const POOLER_IS_FULL: [&str; 4] = [
    "no more connections allowed",
    "client connections exceeded",
    "max clients reached",
    "max client connections reached",
];

/// Whether a server or a pooler refused a connection because it has as many as it takes: the only
/// refusal that closing another connection helps against.
pub fn is_full(err: &DbError) -> bool {
    let code = err.sqlstate.as_deref().unwrap_or_default();
    let says_so = || POOLER_IS_FULL.iter().any(|words| err.message.contains(words));
    code.starts_with("53") || (POOLERS.contains(&code) && says_so())
}

/// Reaches a spare session from the threads of the others.
pub struct Spare {
    tasks: Mutex<Option<Sender<Task>>>,
    /// What stops the reads that session was given since it was last released.
    stop: Mutex<Arc<Stop>>,
    /// Whether its job is stopped for another session, rather than left to end.
    is_stopped: bool,
}

impl Spare {
    /// The session that reads table structures for the editor's suggestions, which nobody waits for.
    pub fn suggestions() -> Arc<Spare> {
        Spare::new(true)
    }

    /// The session foreign keys are searched on: an open editor waits for its answer.
    pub fn lookups() -> Arc<Spare> {
        Spare::new(false)
    }

    fn new(is_stopped: bool) -> Arc<Spare> {
        Arc::new(Spare {
            tasks: Mutex::default(),
            stop: Mutex::default(),
            is_stopped,
        })
    }

    pub fn opened(&self, tasks: Sender<Task>) {
        *held(&self.tasks) = Some(tasks);
    }

    pub fn stop(&self) -> Arc<Stop> {
        held(&self.stop).clone()
    }

    /// Closes the session once its job ended, which is stopped first unless somebody waits for it.
    /// Returns whether it held a connection, or was stopped and may still hold one because it did not
    /// answer in time. A job that was left to end and takes too long keeps the connection until then.
    pub fn release(&self) -> bool {
        let Some(tasks) = held(&self.tasks).clone() else {
            return false;
        };
        let longest = if self.is_stopped {
            std::mem::take(&mut *held(&self.stop)).request();
            LONGEST_CLOSE
        } else {
            LONGEST_JOB
        };
        let (closed, answer) = mpsc::channel();
        let is_closed = || answer.recv_timeout(longest);
        let may_be_held = |err: RecvTimeoutError| self.is_stopped && err == RecvTimeoutError::Timeout;
        tasks.send(Task::Close(closed)).is_ok() && is_closed().unwrap_or_else(may_be_held)
    }
}

fn held<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}
