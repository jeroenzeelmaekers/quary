//! What a server's restart does to the sessions open on it. Ignored by default; the test skips
//! itself without `docker compose --profile restart up -d --wait`. It has a server and a test binary
//! of its own, since a stop ends the sessions of every other test.

use std::time::Duration;

use quary_core::driver::{ConnectionTarget, Driver, RunOptions, Session};
use quary_core::session::RECONNECT_DELAYS;
use quary_pg::PgDriver;
use quary_testkit::restart::{pg_restart, started_at};
use quary_testkit::scalar;

/// How long a session may take to give a sign of life.
const CHECK: Duration = Duration::from_secs(5);

/// Waits as a session of the app does between its tries.
fn reconnected(url: &str) -> Box<dyn Session> {
    let mut last = None;
    for delay in RECONNECT_DELAYS {
        std::thread::sleep(delay);
        match PgDriver.connect(&ConnectionTarget::new(url)) {
            Ok(session) => return session,
            Err(err) => last = Some(err),
        }
    }
    panic!("the server was not back within the app's reconnects: {last:?}");
}

#[test]
#[ignore = "needs a Postgres server it may stop"]
fn a_restart_closes_every_session_and_the_reconnects_outlast_it() {
    let Some(server) = pg_restart() else { return };
    let (mut metadata, mut tab, mut open) = (server.connect(), server.connect(), server.connect());
    let before = started_at(&mut *metadata);
    for sql in [
        "CREATE TABLE IF NOT EXISTS kept (n int)",
        "TRUNCATE kept",
        "INSERT INTO kept VALUES (1)",
    ] {
        tab.run(sql, &RunOptions::default(), &mut |_| {})
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }
    for sql in ["BEGIN", "INSERT INTO kept VALUES (2)"] {
        open.run(sql, &RunOptions::default(), &mut |_| {})
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
    }

    assert!(metadata.check(CHECK).is_ok() && !metadata.was_ended() && !open.was_ended());
    server.stop();
    assert!(metadata.check(CHECK).is_err() && metadata.is_closed());
    assert!(open.was_ended(), "the end of a transaction's session went unnoticed");
    for session in [&mut tab, &mut open] {
        let mut sent = 0;
        let ran = session.run("SELECT n FROM kept", &RunOptions::default(), &mut |_| sent += 1);
        assert!(ran.is_err() && session.is_closed(), "a dead session answered: {ran:?}");
        assert_eq!(sent, 0, "a run on a dead session sends nothing");
    }

    let mut back = reconnected(&server.url);
    assert_ne!(started_at(&mut *back), before, "the server did not restart");
    assert_eq!(
        scalar(&mut *back, "SELECT string_agg(n::text, ',') FROM kept").as_deref(),
        Some("1"),
        "committed rows stay, and an open transaction is gone"
    );
}
