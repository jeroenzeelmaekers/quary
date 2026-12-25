//! The `postgres-tls` and `mysql-tls` fixtures: servers with a certificate for `localhost` and
//! `127.0.0.1` from a throwaway CA that `scripts/tls-fixture` makes, and the user `quary_cert`, which
//! logs in only with the client certificate that CA signed.

use std::path::{Path, PathBuf};

use quary_core::driver::{ConnectionTarget, Driver};
use quary_pg::PgDriver;

pub const URL_VAR: &str = "QUARY_TEST_POSTGRES_TLS_URL";
pub const CERTS_VAR: &str = "QUARY_TEST_POSTGRES_TLS_CERTS";

/// The compose service's URL. The host is the name on the certificate; `hostaddr` keeps the
/// connection on IPv4 loopback, where the port is published.
pub const DEFAULT_URL: &str = "postgres://quary:quary@localhost:55434/quary?hostaddr=127.0.0.1";

pub const MYSQL_URL_VAR: &str = "QUARY_TEST_MYSQL_TLS_URL";
pub const MYSQL_CERTS_VAR: &str = "QUARY_TEST_MYSQL_TLS_CERTS";
pub const MYSQL_DEFAULT_URL: &str = "mysql://quary:quary@127.0.0.1:53316/quary";

pub struct TlsFixture {
    pub url: String,
    /// Holds `ca.pem`, `server.pem` and the client's `client.pem` and `client.key`.
    pub certs: PathBuf,
}

impl TlsFixture {
    pub fn file(&self, name: &str) -> String {
        self.certs.join(name).display().to_string()
    }

    /// `url` with `options` added to its query.
    pub fn with(&self, options: &str) -> String {
        with_options(&self.url, options)
    }
}

pub fn with_options(url: &str, options: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{options}")
}

fn default_certs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tls-fixture")
}

fn resolve(default_url: &str, url: Option<String>, certs: Option<String>) -> (TlsFixture, bool) {
    let given = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    let (url, certs) = (given(url), given(certs));
    let named = url.is_some() || certs.is_some();
    let fixture = TlsFixture {
        url: url.unwrap_or_else(|| default_url.to_owned()),
        certs: certs.map_or_else(default_certs, PathBuf::from),
    };
    (fixture, named)
}

/// The TLS fixture once a verified connection to it works, or `None` after printing why the
/// test skips.
///
/// # Panics
/// When the environment named the fixture and it cannot be reached.
pub fn pg_tls() -> Option<TlsFixture> {
    let (fixture, named) = resolve(DEFAULT_URL, std::env::var(URL_VAR).ok(), std::env::var(CERTS_VAR).ok());
    let probe = fixture.with(&format!("sslmode=verify-full&sslrootcert={}", fixture.file("ca.pem")));
    let Err(err) = PgDriver.connect(&ConnectionTarget::new(probe)) else {
        return Some(fixture);
    };
    skip(named, [URL_VAR, CERTS_VAR], &err.to_string());
    None
}

/// The MySQL TLS fixture once `probe` connects to it, or `None` after printing why the test skips.
///
/// # Panics
/// When the environment named the fixture and `probe` fails.
pub fn mysql_tls(probe: impl FnOnce(&TlsFixture) -> Result<(), String>) -> Option<TlsFixture> {
    let (url, certs) = (std::env::var(MYSQL_URL_VAR).ok(), std::env::var(MYSQL_CERTS_VAR).ok());
    let (fixture, named) = resolve(MYSQL_DEFAULT_URL, url, certs);
    match probe(&fixture) {
        Ok(()) => Some(fixture),
        Err(err) => {
            skip(named, [MYSQL_URL_VAR, MYSQL_CERTS_VAR], &err);
            None
        }
    }
}

fn skip(named: bool, [url, certs]: [&str; 2], err: &str) {
    if named {
        panic!("the TLS fixture named by {url} and {certs} refused the connection: {err}");
    }
    eprintln!(
        "skipped: no TLS fixture server ({err}); start one with `scripts/tls-fixture && docker compose \
         --profile tls up -d --wait` or name one in {url} and {certs}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_variable_names_the_fixture_and_the_other_falls_back() {
        let (fixture, named) = resolve(DEFAULT_URL, None, Some(" ".to_owned()));
        assert!(!named);
        assert_eq!(fixture.url, DEFAULT_URL);
        assert!(fixture.certs.ends_with("target/tls-fixture"));

        let (fixture, named) = resolve(DEFAULT_URL, None, Some("certs".to_owned()));
        assert!(named);
        assert_eq!(fixture.url, DEFAULT_URL);
        assert_eq!(
            fixture.file("ca.pem"),
            Path::new("certs").join("ca.pem").display().to_string()
        );

        let (fixture, named) = resolve(DEFAULT_URL, Some("postgres://elsewhere/db".to_owned()), None);
        assert!(named);
        assert_eq!(
            fixture.with("sslmode=require"),
            "postgres://elsewhere/db?sslmode=require"
        );
    }

    #[test]
    fn options_join_an_existing_query() {
        assert_eq!(with_options("postgres://h/d?a=1", "b=2"), "postgres://h/d?a=1&b=2");
    }

    #[test]
    fn the_default_urls_match_the_compose_file() {
        let compose = include_str!("../../../docker-compose.yml");
        assert!(compose.contains("- \"127.0.0.1:${QUARY_FIXTURE_POSTGRES_TLS_PORT-55434}:5432\"\n"));
        assert!(compose.contains("postgres-tls:"));
        assert!(compose.contains("- \"127.0.0.1:${QUARY_FIXTURE_MYSQL_TLS_PORT-53316}:3306\"\n"));
        assert!(compose.contains("mysql-tls:"));
    }
}
