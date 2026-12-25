//! Sessions against the fixture servers in `docker-compose.yml`, for tests only.
//!
//! Start the servers with `docker compose up -d --wait`; each one loads its schema from
//! `fixtures/<dialect>/` on start. A helper connects to the server its environment variable names,
//! or to the compose server when the variable is unset. When that default server is absent the
//! helper returns `None` and the test skips itself with a message; a server named in the
//! environment that refuses is a failure, so CI cannot pass by skipping.

pub mod browsing;
pub mod conformance;
pub mod editing;
pub mod restart;
pub mod ssh;
pub mod tls;

use quary_core::driver::{ConnectionTarget, Driver, Event, RunOptions, Session};
use quary_core::grid::Row;
use quary_pg::PgDriver;

/// Rows in the fixture's `big_table`.
pub const BIG_TABLE_ROWS: usize = 100_000;

/// A fixture server from `docker-compose.yml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    /// The newest supported Postgres major. `scripts/check integration` runs every test a second
    /// time with the variable naming the oldest one.
    Postgres,
    MySql,
    MariaDb,
    Cockroach,
    /// Postgres with TimescaleDB.
    Timescale,
    /// PgBouncer in transaction mode in front of the newest Postgres.
    PgBouncer,
}

impl Server {
    pub const ALL: [Server; 6] = [
        Server::Postgres,
        Server::MySql,
        Server::MariaDb,
        Server::Cockroach,
        Server::Timescale,
        Server::PgBouncer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Server::Postgres => "Postgres",
            Server::MySql => "MySQL",
            Server::MariaDb => "MariaDB",
            Server::Cockroach => "CockroachDB",
            Server::Timescale => "TimescaleDB",
            Server::PgBouncer => "PgBouncer",
        }
    }

    /// The variable that points the tests at another server.
    pub fn env_var(self) -> &'static str {
        match self {
            Server::Postgres => "QUARY_TEST_POSTGRES_URL",
            Server::MySql => "QUARY_TEST_MYSQL_URL",
            Server::MariaDb => "QUARY_TEST_MARIADB_URL",
            Server::Cockroach => "QUARY_TEST_COCKROACH_URL",
            Server::Timescale => "QUARY_TEST_TIMESCALE_URL",
            Server::PgBouncer => "QUARY_TEST_PGBOUNCER_URL",
        }
    }

    /// The compose service's URL, on a fixed loopback port that a local install doesn't use.
    pub fn default_url(self) -> &'static str {
        match self {
            Server::Postgres => "postgres://quary:quary@127.0.0.1:55432/quary",
            Server::MySql => "mysql://quary:quary@127.0.0.1:53306/quary",
            Server::MariaDb => "mariadb://quary:quary@127.0.0.1:53307/quary",
            Server::Cockroach => "postgres://quary:quary@127.0.0.1:55438/quary",
            Server::Timescale => "postgres://quary:quary@127.0.0.1:55436/quary",
            Server::PgBouncer => "postgres://quary:quary@127.0.0.1:55437/quary",
        }
    }

    /// The command that starts the compose server.
    fn start(self) -> &'static str {
        match self {
            Server::Postgres | Server::MySql | Server::MariaDb => "docker compose up -d --wait",
            Server::Cockroach | Server::Timescale | Server::PgBouncer => "docker compose --profile family up -d --wait",
        }
    }

    /// The server's URL and whether it has to be there: the environment named it, or [`NO_SKIP`] is set.
    pub fn target(self) -> (String, bool) {
        let (url, named) = resolve(self, std::env::var(self.env_var()).ok());
        (url, named || std::env::var_os(NO_SKIP).is_some())
    }
}

/// Set for a run that has every server, so a test which would skip fails instead.
const NO_SKIP: &str = "QUARY_TEST_NO_SKIP";

fn resolve(server: Server, named: Option<String>) -> (String, bool) {
    match named {
        Some(url) if !url.trim().is_empty() => (url, true),
        _ => (server.default_url().to_owned(), false),
    }
}

/// What a test does when its server refuses the connection.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Skip(String),
    Fail(String),
}

pub fn refusal(server: Server, named: bool, error: &str) -> Refusal {
    if named {
        return Refusal::Fail(format!(
            "the {} server, which this run has to have in {}, refused the connection: {error}",
            server.name(),
            server.env_var()
        ));
    }
    Refusal::Skip(format!(
        "skipped: no {} fixture server ({error}); start one with `{}` or name one in {}",
        server.name(),
        server.start(),
        server.env_var()
    ))
}

/// A session on `server` through `driver`, or `None` after printing why the test skips.
///
/// # Panics
/// When the server was named in the environment and refuses the connection.
pub fn connect(server: Server, driver: &dyn Driver) -> Option<Box<dyn Session>> {
    let (url, named) = server.target();
    match driver.connect(&ConnectionTarget::new(url)) {
        Ok(session) => Some(session),
        Err(err) => match refusal(server, named, &err.to_string()) {
            Refusal::Skip(message) => {
                eprintln!("{message}");
                None
            }
            Refusal::Fail(message) => panic!("{message}"),
        },
    }
}

/// A session on the Postgres fixture, or `None` when the server is absent.
pub fn pg() -> Option<Box<dyn Session>> {
    connect(Server::Postgres, &PgDriver)
}

/// The URL of the Postgres fixture once it answered, for a test that opens its own sessions, or
/// `None` when the server is absent.
pub fn pg_url() -> Option<String> {
    pg_family_url(Server::Postgres)
}

/// [`pg_url`] for a server that speaks Postgres's protocol.
pub fn pg_family_url(server: Server) -> Option<String> {
    connect(server, &PgDriver).map(|_| server.target().0)
}

/// Every row of the last result set `sql` returns.
///
/// # Panics
/// When the statement fails.
pub fn rows(session: &mut dyn Session, sql: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let outcome = session.run(sql, &RunOptions::default(), &mut |event| match event {
        Event::Begin(_) => rows.clear(),
        Event::Rows(batch) => rows.extend(batch),
        Event::Notice(_)
        | Event::Finished(_)
        | Event::Statement(_)
        | Event::Recut { .. }
        | Event::Failed(_)
        | Event::Transaction(_) => {}
    });
    if let Err(err) = outcome {
        panic!("{sql} failed: {err}");
    }
    rows
}

/// The first column of the first row `sql` returns, `None` when it is `NULL`.
///
/// # Panics
/// When the statement fails or returns no row.
pub fn scalar(session: &mut dyn Session, sql: &str) -> Option<String> {
    let rows = rows(session, sql);
    let Some(first) = rows.first() else {
        panic!("{sql} returned no row");
    };
    first.first().and_then(|value| value.as_deref()).map(str::to_owned)
}

const FEATURE_NOT_SUPPORTED: &str = "0A000";

/// The values of Postgres's `standard_conforming_strings` this server accepts: `on`, and `off`
/// on servers before Postgres 19, which dropped it. Leaves the setting `on`.
///
/// # Panics
/// When the server refuses the setting for another reason.
pub fn pg_string_settings(session: &mut dyn Session) -> Vec<&'static str> {
    let off = session.run(
        "SET standard_conforming_strings = off",
        &RunOptions::default(),
        &mut |_| {},
    );
    rows(session, "SET standard_conforming_strings = on");
    match off {
        Ok(()) => vec!["on", "off"],
        Err(err) if err.sqlstate.as_deref() == Some(FEATURE_NOT_SUPPORTED) => vec!["on"],
        Err(err) => panic!("SET standard_conforming_strings = off failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_overrides_the_compose_server() {
        let named = resolve(Server::Postgres, Some("postgres://elsewhere/db".to_owned()));
        assert_eq!(named, ("postgres://elsewhere/db".to_owned(), true));
    }

    #[test]
    fn an_unset_or_blank_variable_falls_back_to_the_compose_server() {
        for value in [None, Some(String::new()), Some("  ".to_owned())] {
            let (url, named) = resolve(Server::MariaDb, value);
            assert_eq!(url, Server::MariaDb.default_url());
            assert!(!named);
        }
    }

    #[test]
    fn an_absent_default_server_skips_and_says_how_to_start_it() {
        let Refusal::Skip(message) = refusal(Server::Postgres, false, "connection refused") else {
            panic!("an absent default server skips");
        };
        assert!(message.starts_with("skipped: no Postgres fixture server"), "{message}");
        assert!(message.contains("docker compose up -d --wait"), "{message}");
        assert!(message.contains("QUARY_TEST_POSTGRES_URL"), "{message}");
        assert!(message.contains("connection refused"), "{message}");
    }

    #[test]
    fn a_named_server_that_refuses_fails_without_printing_its_url() {
        let Refusal::Fail(message) = refusal(Server::MySql, true, "password authentication failed") else {
            panic!("a named server that refuses fails");
        };
        assert!(message.contains("QUARY_TEST_MYSQL_URL"), "{message}");
        assert!(!message.contains("quary:quary"), "{message}");
    }

    #[test]
    fn every_server_has_its_own_loopback_port_and_variable() {
        let ports: Vec<&str> = Server::ALL
            .iter()
            .filter_map(|s| s.default_url().rsplit_once(':').map(|(_, rest)| rest))
            .collect();
        for (i, port) in ports.iter().enumerate() {
            assert!(!ports[i + 1..].contains(port), "{port}");
        }
        for server in Server::ALL {
            assert!(server.default_url().contains("@127.0.0.1:5"), "{server:?}");
            assert!(server.env_var().starts_with("QUARY_TEST_"), "{server:?}");
        }
    }

    #[test]
    fn every_compose_server_listens_on_loopback_only() {
        let compose = include_str!("../../../docker-compose.yml");
        let published: Vec<&str> = compose
            .split("    ports:\n")
            .skip(1)
            .flat_map(|block| block.lines().map_while(|line| line.strip_prefix("      - ")))
            .collect();
        assert_eq!(published.len(), compose.matches("    image: ").count(), "{published:?}");
        for port in &published {
            assert!(port.starts_with("\"127.0.0.1:${QUARY_FIXTURE_"), "{port}");
        }
        assert!(published.contains(&"\"127.0.0.1:${QUARY_FIXTURE_POSTGRES_OLDEST_PORT-55433}:5432\""));
    }

    #[test]
    fn the_default_urls_match_the_compose_file() {
        let compose = include_str!("../../../docker-compose.yml");
        for server in Server::ALL {
            let Some((_, port)) = server.default_url().split_once("@127.0.0.1:") else {
                panic!("{server:?} is not on loopback");
            };
            let port = &port[..5];
            assert!(compose.contains(&format!("-{port}}}:")), "{server:?} on {port}");
        }
    }
}
