//! The connection that only makes suggestions better, which every other session may take when the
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

/// How long a session waits for the spare one to close.
const LONGEST_CLOSE: Duration = Duration::from_secs(2);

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

/// Reaches the session that reads table structures for the editor, from the threads of the others.
#[derive(Default)]
pub struct Spare {
    tasks: Mutex<Option<Sender<Task>>>,
    /// What stops the reads that session was given since it was last released.
    stop: Mutex<Arc<Stop>>,
}

impl Spare {
    pub fn opened(&self, tasks: Sender<Task>) {
        *held(&self.tasks) = Some(tasks);
    }

    pub fn stop(&self) -> Arc<Stop> {
        held(&self.stop).clone()
    }

    /// Stops what the spare session reads and closes it. Returns whether it held a connection, or may
    /// still hold one because it did not answer in time.
    pub fn release(&self) -> bool {
        let Some(tasks) = held(&self.tasks).clone() else {
            return false;
        };
        std::mem::take(&mut *held(&self.stop)).request();
        let (closed, answer) = mpsc::channel();
        let is_closed = || answer.recv_timeout(LONGEST_CLOSE);
        tasks.send(Task::Close(closed)).is_ok() && is_closed().unwrap_or_else(|err| err == RecvTimeoutError::Timeout)
    }
}

fn held<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}
