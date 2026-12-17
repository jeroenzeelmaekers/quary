//! What keeps a session open between runs and needs no UI: the health it reports, how long it
//! waits before each reconnect, which work may be repeated on a new connection, and the stop
//! handle of one run.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::time::Instant;

use crate::driver::Cancel;
use crate::error::DbError;
use crate::split::Flavor;
use crate::sql::is_cursor_query;

/// How a session's connection is doing, as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Connecting,
    Connected,
    /// The connection dropped and a new one is being opened.
    Reconnecting,
    /// Every reconnect failed, or the run waiting for one was stopped, with the last failure.
    /// The next job tries again.
    Lost(DbError),
}

/// The waits before each reconnect after a connection drops; once they are used up, it is lost.
pub const RECONNECT_DELAYS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
];

/// The wait before reconnect number `tries`, counted from 1, or `None` once there is none left.
pub fn reconnect_delay(tries: u32) -> Option<Duration> {
    let index = usize::try_from(tries.checked_sub(1)?).ok()?;
    RECONNECT_DELAYS.get(index).copied()
}

/// Whether `sql`, which failed because its connection dropped before it sent anything back, can
/// run again on a new connection: only a single query, which changes nothing.
pub fn repeatable(sql: &str, flavor: Flavor) -> bool {
    is_cursor_query(sql, flavor)
}

/// Stops one run, whether it comes before or after the run's session is reached: the session's
/// canceller is armed when the run starts and disarmed when it returns, so a late stop never
/// reaches the run after it.
#[derive(Default)]
pub struct Stop {
    state: Mutex<StopState>,
    requested: Condvar,
}

#[derive(Default)]
struct StopState {
    requested: bool,
    canceller: Option<Box<dyn Cancel>>,
}

impl Stop {
    pub fn request(&self) {
        let mut state = self.state();
        state.requested = true;
        if let Some(canceller) = &state.canceller {
            canceller.cancel();
        }
        self.requested.notify_all();
    }

    /// Waits up to `timeout` for the stop to be asked for, and tells whether it was.
    pub fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state();
        while !state.requested {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .requested
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    pub fn is_requested(&self) -> bool {
        self.state().requested
    }

    /// Hands over the session's canceller for the run that starts, using it at once when the stop
    /// was already asked for.
    pub fn arm(&self, canceller: Box<dyn Cancel>) {
        let mut state = self.state();
        if state.requested {
            canceller.cancel();
        }
        state.canceller = Some(canceller);
    }

    /// Lets go of the canceller once the run has returned.
    pub fn disarm(&self) {
        self.state().canceller = None;
    }

    fn state(&self) -> MutexGuard<'_, StopState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(Arc<AtomicUsize>);

    impl Cancel for Counting {
        fn cancel(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn counting() -> (Arc<AtomicUsize>, Box<dyn Cancel>) {
        let count = Arc::new(AtomicUsize::new(0));
        (count.clone(), Box::new(Counting(count)))
    }

    #[test]
    fn a_stop_reaches_the_session_whether_it_comes_before_or_after_the_run_starts() {
        let (cancels, canceller) = counting();
        let late = Stop::default();
        late.arm(canceller);
        assert_eq!(cancels.load(Ordering::Relaxed), 0);
        late.request();
        assert_eq!(cancels.load(Ordering::Relaxed), 1);

        let (cancels, canceller) = counting();
        let early = Stop::default();
        early.request();
        assert!(early.is_requested());
        early.arm(canceller);
        assert_eq!(cancels.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_stop_after_the_run_returned_reaches_nothing() {
        let (cancels, canceller) = counting();
        let stop = Stop::default();
        stop.arm(canceller);
        stop.disarm();
        stop.request();
        assert_eq!(cancels.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_wait_ends_early_when_the_stop_is_asked_for() {
        let stop = Arc::new(Stop::default());
        assert!(!stop.wait(Duration::from_millis(10)));
        let requester = stop.clone();
        let started = Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            requester.request();
        });
        assert!(stop.wait(Duration::from_secs(10)));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread.join().expect("the requesting thread does not panic");
        assert!(stop.wait(Duration::ZERO));
    }

    #[test]
    fn reconnects_wait_longer_each_time_and_then_give_up() {
        assert_eq!(reconnect_delay(0), None);
        assert_eq!(reconnect_delay(1), Some(Duration::from_millis(250)));
        assert!(reconnect_delay(2) > reconnect_delay(1));
        assert!(reconnect_delay(3) > reconnect_delay(2));
        assert_eq!(reconnect_delay(4), None);
    }

    #[test]
    fn only_a_single_query_is_repeated_on_a_new_connection() {
        assert!(repeatable("SELECT pg_backend_pid()", Flavor::Postgres));
        assert!(!repeatable("UPDATE t SET a = 1", Flavor::Postgres));
        assert!(!repeatable("SELECT 1; DELETE FROM t", Flavor::Postgres));
    }
}
