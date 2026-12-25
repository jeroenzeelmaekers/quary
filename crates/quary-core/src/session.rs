//! What keeps a session open between runs and needs no UI: the health it reports, how long it
//! waits before each reconnect, which work may be repeated on a new connection, and the stop
//! handle of one run.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::time::Instant;

use crate::driver::{Cancel, Disconnected, OnDisconnected};
use crate::error::DbError;
use crate::split::{Syntax, TokenKind, tokens};
use crate::sql::is_cursor_query;

/// How a session's connection is doing, as the window shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Connecting,
    Connected,
    /// The connection dropped and a new one is being opened.
    Reconnecting,
    /// Every reconnect failed, with the last failure. The next job tries again.
    Lost(DbError),
    /// The run that waited for a new connection was stopped, so this session no longer opens
    /// one. It says nothing new about the server.
    Stopped(DbError),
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

/// Names that may stand before a parenthesis in a query without calling a function that could
/// change data or the session's settings: SQL's own words, types, and the common built-in
/// functions.
const HARMLESS_BEFORE_PARENTHESIS: &str = " abs all and any array as avg between bigint by case cast ceil char coalesce \
     concat count cube current_date current_time current_timestamp date_part date_trunc decimal dense_rank distinct \
     else end except exists extract fetch filter first_value floor from greatest group grouping having ilike in \
     intersect interval is join lag last_value lateral lead least left length like limit lower ltrim max min mod not \
     now nullif numeric offset on or order over partition position rank replace right round row row_number rtrim \
     select sets similar some string_agg substring sum table then time timestamp trim union upper using values varchar \
     when where with within ";

/// Whether `sql` is one query that, as far as its text shows, changes neither data nor the
/// session it runs in, so it means the same on a new connection. A query that calls a function
/// not known here is none, since that function could do anything, and neither is one that locks
/// the rows it reads.
pub fn only_reads(sql: &str, syntax: impl Into<Syntax>) -> bool {
    let syntax = syntax.into();
    is_cursor_query(sql, syntax)
        && !calls_unknown_function(sql, syntax)
        && !locks_rows(sql, syntax)
        && !sets_variable(sql, syntax)
}

/// MySQL's `SELECT @a := 1`.
fn sets_variable(sql: &str, syntax: Syntax) -> bool {
    tokens(sql, syntax).any(|token| token.kind == TokenKind::Symbol && token.text(sql) == ":=")
}

/// `FOR UPDATE` and its weaker kinds, or MySQL's `LOCK IN SHARE MODE`.
fn locks_rows(sql: &str, syntax: Syntax) -> bool {
    let words = tokens(sql, syntax).filter(|token| token.kind != TokenKind::Comment);
    let words: Vec<String> = words.map(|token| token.text(sql).to_ascii_lowercase()).collect();
    words.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("for", "update" | "share" | "no" | "key") | ("lock", "in")
        )
    })
}

fn calls_unknown_function(sql: &str, syntax: Syntax) -> bool {
    let mut before = None;
    let mut last = None;
    for token in tokens(sql, syntax) {
        let text = token.text(sql);
        match token.kind {
            TokenKind::Comment => continue,
            TokenKind::ExecutableComment => return true,
            TokenKind::Symbol if text == "(" && may_call(before, last) => return true,
            _ => {}
        }
        before = last;
        last = Some((token.kind, text));
    }
    false
}

/// Whether a parenthesis after `last`, which follows `before`, may start the arguments of a
/// function that is not known to be harmless.
fn may_call(before: Option<(TokenKind, &str)>, last: Option<(TokenKind, &str)>) -> bool {
    match last {
        Some((TokenKind::QuotedIdentifier, _)) => true,
        Some((TokenKind::Word, word)) => {
            let is_qualified = before.is_some_and(|(_, text)| text == ".");
            is_qualified || !HARMLESS_BEFORE_PARENTHESIS.contains(&format!(" {} ", word.to_ascii_lowercase()))
        }
        _ => false,
    }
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
    disconnected: bool,
    canceller: Option<Box<dyn Cancel>>,
}

impl Stop {
    pub fn request(&self) {
        let mut state = self.state();
        state.requested = true;
        if let Some(canceller) = state.canceller.as_ref().filter(|_| !state.disconnected) {
            canceller.cancel();
        }
        self.requested.notify_all();
    }

    /// Stops the run by ending its session's connection, for a server that does not answer or a
    /// session that is let go of with its transaction. Nobody waits for the run after this; `heard`
    /// learns whether the connection ended, at once when no run is on it.
    pub fn disconnect(&self, heard: OnDisconnected) {
        let mut state = self.state();
        state.requested = true;
        state.disconnected = true;
        let unasked = match &state.canceller {
            Some(canceller) => {
                canceller.disconnect(heard);
                None
            }
            None => Some(heard),
        };
        self.requested.notify_all();
        drop(state);
        if let Some(heard) = unasked {
            heard.say(Disconnected::Ended);
        }
    }

    /// Whether the run is on its session and has not returned.
    pub fn is_armed(&self) -> bool {
        self.state().canceller.is_some()
    }

    pub fn is_disconnected(&self) -> bool {
        self.state().disconnected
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
        if state.disconnected {
            canceller.disconnect(OnDisconnected::new(|_| {}));
        } else if state.requested {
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
    use crate::split::Flavor;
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
        assert!(!late.is_armed());
        late.arm(canceller);
        assert!(late.is_armed());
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
    fn a_stop_asked_for_again_is_sent_again_until_the_session_is_disconnected() {
        struct Disconnecting(Arc<AtomicUsize>, Arc<AtomicUsize>);

        impl Cancel for Disconnecting {
            fn cancel(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }

            fn disconnect(&self, _heard: OnDisconnected) {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
        }

        let (cancels, disconnects) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let counts = || (cancels.load(Ordering::Relaxed), disconnects.load(Ordering::Relaxed));
        let stop = Stop::default();
        stop.arm(Box::new(Disconnecting(cancels.clone(), disconnects.clone())));
        stop.request();
        stop.request();
        assert_eq!(counts(), (2, 0));
        assert!(!stop.is_disconnected());
        stop.disconnect(OnDisconnected::new(|_| {}));
        stop.request();
        assert_eq!(counts(), (2, 1));
        assert!(stop.is_requested() && stop.is_disconnected());
    }

    #[test]
    fn a_stop_after_the_run_returned_reaches_nothing() {
        let (cancels, canceller) = counting();
        let stop = Stop::default();
        stop.arm(canceller);
        stop.disarm();
        assert!(!stop.is_armed());
        stop.request();
        let (tx, rx) = std::sync::mpsc::channel();
        stop.disconnect(OnDisconnected::new(move |what| {
            tx.send(what).expect("the test listens")
        }));
        assert_eq!(cancels.load(Ordering::Relaxed), 0);
        assert_eq!(rx.try_recv(), Ok(Disconnected::Ended));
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
    fn a_query_only_reads_when_its_text_shows_that_it_can_change_nothing() {
        let reads = |sql| only_reads(sql, Flavor::Postgres);
        for sql in [
            "SELECT 1",
            "SELECT count(*), max(total) FROM orders WHERE id IN (1, 2) AND (a OR b)",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "VALUES (1), (2)",
            "SELECT 'delete_all()' -- purge()",
            "SELECT total::numeric(10, 2) FROM orders",
            "SELECT substring(name FOR 3) FROM orders",
        ] {
            assert!(reads(sql), "{sql}");
        }
        for sql in [
            "UPDATE t SET a = 1",
            "SELECT 1; DELETE FROM t",
            "SET search_path = staging",
            "SELECT set_config('search_path', 'staging', false)",
            "SELECT purge ()",
            "SELECT staging.count(1)",
            "SELECT \"count\"(1)",
            "SELECT nextval('ids')",
            "SELECT * FROM orders FOR UPDATE",
            "SELECT * FROM orders for /* weak */ key share",
            "SELECT * FROM orders FOR NO KEY UPDATE SKIP LOCKED",
        ] {
            assert!(!reads(sql), "{sql}");
        }
        assert!(only_reads("SELECT @a", Flavor::MySql));
        assert!(!only_reads("SELECT @a := 1", Flavor::MySql));
        assert!(!only_reads("SELECT 1 INTO @a", Flavor::MySql));
    }
}
