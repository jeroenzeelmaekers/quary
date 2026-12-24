//! The `postgres-restart` fixture: a Postgres of its own that a test may stop. Its container starts
//! the server again after a second, on the same port and with the same data.

use std::time::{Duration, Instant};

use quary_core::driver::{ConnectionTarget, Driver, RunOptions, Session};
use quary_pg::PgDriver;

use crate::scalar;

pub const URL_VAR: &str = "QUARY_TEST_POSTGRES_RESTART_URL";
pub const DEFAULT_URL: &str = "postgres://quary:quary@127.0.0.1:55435/quary";

const STOPS_WITHIN: Duration = Duration::from_secs(10);

pub struct RestartFixture {
    pub url: String,
}

impl RestartFixture {
    /// A session of its own on the server.
    ///
    /// # Panics
    /// When the server refuses it.
    pub fn connect(&self) -> Box<dyn Session> {
        match PgDriver.connect(&ConnectionTarget::new(&*self.url)) {
            Ok(session) => session,
            Err(err) => panic!("the restart fixture refused a connection: {err}"),
        }
    }

    /// Stops the server and returns once it has ended its sessions, while it is still down.
    ///
    /// # Panics
    /// When the server does not stop.
    pub fn stop(&self) {
        let mut session = self.connect();
        let stop = "COPY (SELECT 1) TO PROGRAM \
            'pg_ctl stop --mode=fast --no-wait --pgdata=\"$PGDATA\" </dev/null'";
        let _ = session.run(stop, &RunOptions::default(), &mut |_| {});
        let asked = Instant::now();
        while session.server_info().is_ok() {
            assert!(asked.elapsed() < STOPS_WITHIN, "the restart fixture did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// When the server that `session` is on started, which tells one start from the next.
///
/// # Panics
/// When the server does not say.
pub fn started_at(session: &mut dyn Session) -> String {
    match scalar(session, "SELECT pg_postmaster_start_time()::text") {
        Some(at) => at,
        None => panic!("the server did not say when it started"),
    }
}

fn resolve(named: Option<String>) -> (String, bool) {
    match named.filter(|url| !url.trim().is_empty()) {
        Some(url) => (url, true),
        None => (DEFAULT_URL.to_owned(), false),
    }
}

/// The restart fixture once it answers, or `None` after printing why the test skips.
///
/// # Panics
/// When the environment named the fixture and it cannot be reached.
pub fn pg_restart() -> Option<RestartFixture> {
    let (url, named) = resolve(std::env::var(URL_VAR).ok());
    let Err(err) = PgDriver.connect(&ConnectionTarget::new(&*url)) else {
        return Some(RestartFixture { url });
    };
    if named {
        panic!("the restart fixture named by {URL_VAR} refused the connection: {err}");
    }
    eprintln!(
        "skipped: no restart fixture server ({err}); start one with `docker compose --profile restart up -d \
         --wait` or name one in {URL_VAR}"
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_url_is_the_compose_service_and_the_variable_replaces_it() {
        let compose = include_str!("../../../docker-compose.yml");
        assert!(compose.contains("${QUARY_FIXTURE_POSTGRES_RESTART_PORT-55435}:5432"));
        assert_eq!(resolve(Some(" ".to_owned())), (DEFAULT_URL.to_owned(), false));
        let named = resolve(Some("postgres://elsewhere/db".to_owned()));
        assert_eq!(named, ("postgres://elsewhere/db".to_owned(), true));
    }
}
