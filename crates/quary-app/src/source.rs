//! Where the window's data comes from, and the two blocking jobs it asks of a driver: opening a
//! connection and running SQL. Both go through `Box<dyn Session>` whatever the database is.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quary_core::driver::{Cancel, ConnectionTarget, Driver, Event, RunOptions, ServerInfo};
use quary_core::error::DbError;
use quary_core::object::DbObject;

use crate::demo::DemoDriver;

#[derive(Clone)]
pub struct Source {
    pub driver: Arc<dyn Driver>,
    pub target: ConnectionTarget,
    /// Whether the driver answers at once, so its work needs no worker thread.
    pub immediate: bool,
}

impl Source {
    pub fn demo() -> Source {
        Source {
            driver: Arc::new(DemoDriver),
            target: ConnectionTarget::default(),
            immediate: true,
        }
    }

    pub fn postgres(url: String) -> Source {
        Source {
            driver: Arc::new(quary_pg::PgDriver),
            target: ConnectionTarget::new(url),
            immediate: false,
        }
    }

    /// Connects and reads what the sidebar and the status bar show.
    pub fn open(&self) -> Result<(ServerInfo, Vec<DbObject>), DbError> {
        let mut session = self.driver.connect(&self.target)?;
        Ok((session.server_info()?, session.objects()?))
    }

    /// Runs `sql` on a connection of its own, passing on every event and then the failure, if
    /// there was one.
    pub fn run(&self, sql: &str, stop: &Stop, sink: &mut dyn FnMut(Result<Event, DbError>)) {
        let result = self.driver.connect(&self.target).and_then(|mut session| {
            stop.arm(session.canceller());
            session.run(sql, &RunOptions::default(), &mut |event| sink(Ok(event)))
        });
        if let Err(err) = result {
            sink(Err(err));
        }
    }
}

/// Lets the window stop a run whose session is still being opened on another thread.
#[derive(Default)]
pub struct Stop(Mutex<StopState>);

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
    }

    /// Hands over the session's canceller, using it at once when the stop was already asked for.
    fn arm(&self, canceller: Box<dyn Cancel>) {
        let mut state = self.state();
        if state.requested {
            canceller.cancel();
        }
        state.canceller = Some(canceller);
    }

    fn state(&self) -> MutexGuard<'_, StopState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(Arc<AtomicUsize>);

    impl Cancel for Counting {
        fn cancel(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_stop_reaches_the_session_whether_it_comes_before_or_after_the_connection() {
        let cancels = Arc::new(AtomicUsize::new(0));
        let late = Stop::default();
        late.arm(Box::new(Counting(cancels.clone())));
        assert_eq!(cancels.load(Ordering::Relaxed), 0);
        late.request();
        assert_eq!(cancels.load(Ordering::Relaxed), 1);

        let early = Stop::default();
        early.request();
        early.arm(Box::new(Counting(cancels.clone())));
        assert_eq!(cancels.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_demo_source_opens_and_runs_through_the_driver_traits() {
        let source = Source::demo();
        let (info, objects) = source.open().expect("the demo always opens");
        assert_eq!(info.database, "demo");
        assert_eq!(objects.len(), 5);
        let mut events = Vec::new();
        source.run("SELECT 1", &Stop::default(), &mut |event| events.push(event));
        assert!(matches!(events.first(), Some(Ok(Event::Begin(columns))) if columns.len() == 14));
        assert!(matches!(events.last(), Some(Ok(Event::Finished(_)))));
    }
}
