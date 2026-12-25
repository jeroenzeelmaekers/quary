//! What a workspace's sessions tell each other when connections drop, and what a tab is told when
//! its session was replaced: that nothing it had set there is left.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use quary_core::error::DbError;
use quary_core::session::Stop;

use super::course::Lost;

/// How long a wait goes on before it looks whether it is still wanted.
const SLICE: Duration = Duration::from_millis(50);

/// Numbers every loss a tab has to hear of, so no two are taken for each other.
static LOSSES: AtomicU64 = AtomicU64::new(1);

/// The state of the connections of one workspace's sessions, which all reach the same server: one
/// that drops tells the others that theirs may be dead too, as after the server restarts.
#[derive(Clone, Default)]
pub struct Drops(Arc<Shared>);

#[derive(Default)]
struct Shared {
    dropped: AtomicU64,
    /// How many sessions are opening a new connection after a drop.
    reconnecting: AtomicUsize,
    /// The server was gone when a session last knew, and nobody has got through or given up since.
    /// A run that is stopped while it waits leaves this set, for the run that takes its place.
    down: AtomicBool,
    hurries: AtomicU64,
    closed: AtomicBool,
}

impl Drops {
    pub fn count(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }

    pub fn add(&self) {
        self.0.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// A session lost its connection and opens no other until its next job, which waits for the
    /// server.
    pub fn lost(&self) {
        self.add();
        self.0.down.store(true, Ordering::Relaxed);
    }

    /// Whether any session is opening a new connection after a drop.
    pub fn is_reconnecting(&self) -> bool {
        self.0.reconnecting.load(Ordering::Relaxed) > 0
    }

    /// Whether a job that has to connect first should wait for the server, as after a drop.
    pub fn is_down(&self) -> bool {
        self.is_reconnecting() || self.0.down.load(Ordering::Relaxed)
    }

    /// A session got through to the server, or gave up on it.
    pub fn settled(&self) {
        self.0.down.store(false, Ordering::Relaxed);
    }

    /// One session went from `was` reconnecting to `is`.
    pub fn moved(&self, was: bool, is: bool) {
        match (was, is) {
            (false, true) => {
                self.0.down.store(true, Ordering::Relaxed);
                self.0.reconnecting.fetch_add(1, Ordering::Relaxed);
            }
            (true, false) => {
                self.0.reconnecting.fetch_sub(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// Ends the waits before a reconnect, so each session tries now.
    pub fn hurry(&self) {
        self.0.hurries.fetch_add(1, Ordering::Relaxed);
    }

    /// Ends every wait for good: nobody listens to these sessions any more.
    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Relaxed);
    }

    /// Waits for `delay`, or until hurried, and tells whether the wait was given up: `stop` was
    /// asked for or the sessions closed.
    pub fn wait(&self, stop: Option<&Stop>, delay: Duration) -> bool {
        let hurries = self.0.hurries.load(Ordering::Relaxed);
        let due = Instant::now() + delay;
        loop {
            let left = due.saturating_duration_since(Instant::now()).min(SLICE);
            let stopped = match stop {
                Some(stop) => stop.wait(left),
                None => {
                    std::thread::sleep(left);
                    false
                }
            };
            if stopped || self.0.closed.load(Ordering::Relaxed) {
                return true;
            }
            if hurries != self.0.hurries.load(Ordering::Relaxed) || Instant::now() >= due {
                return false;
            }
        }
    }
}

/// What the UI thread may ask of a tab's session while a worker holds it.
#[derive(Default)]
pub struct Link {
    /// A connection is open, as far as the session knows.
    pub open: AtomicBool,
    /// The tab may have settings on the session, or was not told yet that they are gone.
    pub owes: AtomicBool,
}

/// Something a tab kept on its session, gone with the connection, which the tab has to hear of
/// before anything of it runs on another one.
#[derive(Clone, Debug)]
pub struct Loss {
    pub number: u64,
    /// What a run is told that was not sent because of it.
    pub error: DbError,
}

impl Loss {
    pub fn new(lost: Lost) -> Loss {
        Loss {
            number: LOSSES.fetch_add(1, Ordering::Relaxed),
            error: unsent(lost),
        }
    }
}

fn gone(lost: Lost) -> &'static str {
    match lost {
        Lost::Settings => "The settings and temporary tables the tab had on the old connection are gone.",
        Lost::Transaction => {
            "The open transaction was rolled back with the old connection, and the tab's settings and temporary \
             tables are gone."
        }
        Lost::Commit => {
            "The old connection broke off where a COMMIT can have been in flight, so the transaction can have been \
             saved or not. The tab's settings and temporary tables are gone."
        }
    }
}

/// Why a run was not sent on the connection that takes the place of the one it was meant for.
pub fn unsent(lost: Lost) -> DbError {
    let hint = match lost {
        Lost::Settings | Lost::Transaction => "Run it again to send it on the new connection.",
        Lost::Commit => {
            "Look whether the transaction was saved, and then run this again to send it on the new connection."
        }
    };
    DbError {
        detail: Some(gone(lost).to_owned()),
        hint: Some(hint.to_owned()),
        ..DbError::new("The connection was replaced, so this was not run")
    }
}

/// `err` ended a run that was already sent, so nobody knows how far the server got.
pub fn cut_short(err: DbError, lost: Lost) -> DbError {
    let outcome = match lost {
        Lost::Settings => " If this changes data, look whether it did before you run it again.",
        Lost::Transaction => "",
        Lost::Commit => " Look before you run it again.",
    };
    DbError {
        hint: Some(format!("The connection is being replaced. {}{outcome}", gone(lost))),
        ..err
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_ends_when_it_is_due_hurried_stopped_or_closed() {
        let long = Duration::from_secs(20);
        let started = Instant::now();
        let drops = Drops::default();
        assert!(!drops.wait(None, Duration::from_millis(1)));

        let other = drops.clone();
        let hurry = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            other.hurry();
        });
        assert!(!drops.wait(None, long), "hurried, not given up");
        hurry.join().expect("it hurried");

        let stop = Stop::default();
        stop.request();
        assert!(drops.wait(Some(&stop), long));
        drops.close();
        assert!(drops.wait(None, long) && drops.wait(Some(&Stop::default()), long));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
