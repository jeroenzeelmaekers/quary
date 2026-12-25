//! TLS against real servers. Ignored by default; each test skips itself when its fixture is
//! absent. `scripts/tls-fixture && docker compose --profile tls up -d --wait` starts the TLS
//! server; the plain `postgres` fixture is the server without TLS.

use std::time::{Duration, Instant};

use quary_core::connection::{Password, parse_connection_url};
use quary_core::driver::{ConnectionTarget, Driver, Event, Finish, RunOptions, Session};
use quary_core::error::DbError;
use quary_pg::PgDriver;
use quary_testkit::tls::{TlsFixture, pg_tls, with_options};
use quary_testkit::{Server, scalar};

fn ca(server: &TlsFixture) -> String {
    format!("sslrootcert={}", server.file("ca.pem"))
}

/// The fixture's URL under another host name, still connecting to the address in `hostaddr`.
fn at(server: &TlsFixture, host: &str, options: &str) -> String {
    let url = server.url.replacen("@localhost", &format!("@{host}"), 1);
    assert!(url.contains("hostaddr="), "the fixture's URL needs hostaddr");
    with_options(&url, options)
}

fn connect(url: &str) -> Result<Box<dyn Session>, DbError> {
    PgDriver.connect(&ConnectionTarget::new(url))
}

fn connected(url: &str) -> Box<dyn Session> {
    connect(url).unwrap_or_else(|err| panic!("{url}: {err}"))
}

fn refused(url: &str) -> String {
    match connect(url) {
        Ok(_) => panic!("{url} connected"),
        Err(err) => err.message,
    }
}

fn encrypted(session: &mut dyn Session) -> bool {
    scalar(session, "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()").as_deref() == Some("t")
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn every_mode_connects_to_a_tls_server_and_only_disable_is_unencrypted() {
    let Some(server) = pg_tls() else { return };
    let ca = ca(&server);
    let cases = [
        ("sslmode=disable".to_string(), false),
        ("sslmode=prefer".to_string(), true),
        ("sslmode=require".to_string(), true),
        (format!("sslmode=prefer&{ca}"), true),
        (format!("sslmode=require&{ca}"), true),
        (format!("sslmode=verify-ca&{ca}"), true),
        (format!("sslmode=verify-full&{ca}"), true),
    ];
    for (options, tls) in cases {
        let mut session = connected(&server.with(&options));
        assert_eq!(encrypted(&mut *session), tls, "{options}");
    }
    let mut default = connected(&server.url);
    assert!(encrypted(&mut *default), "prefer is the default");
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_key_value_target_takes_the_same_tls_options() {
    let Some(server) = pg_tls() else { return };
    let parsed = parse_connection_url(&server.url).unwrap_or_else(|err| panic!("{}", err.message));
    let config = parsed.config;
    let mut pairs = vec![
        format!("host={}", config.host),
        format!("port={}", config.effective_port().unwrap_or(5432)),
        format!("user={}", config.user.unwrap_or_default()),
        format!("dbname={}", config.database.unwrap_or_default()),
        format!(
            "password='{}'",
            parsed.password.as_ref().map(Password::expose).unwrap_or_default()
        ),
        "sslmode=verify-full".to_string(),
        format!("sslrootcert='{}'", server.file("ca.pem")),
    ];
    pairs.extend(config.options.iter().map(|(key, value)| format!("{key}={value}")));
    let target = pairs.join(" ");
    let mut session = connected(&target);
    assert!(encrypted(&mut *session));
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_certificate_from_an_unknown_ca_is_refused_by_every_mode_given_a_ca() {
    let Some(server) = pg_tls() else { return };
    let system = refused(&server.with("sslmode=verify-full"));
    assert!(system.contains("not signed by a certificate authority"), "{system}");
    assert!(system.contains("system's trusted certificates"), "{system}");

    let other = format!("sslrootcert={}", server.file("client.pem"));
    for mode in ["prefer", "require", "verify-ca", "verify-full"] {
        let message = refused(&server.with(&format!("sslmode={mode}&{other}")));
        assert!(
            message.contains("not signed by a certificate authority"),
            "{mode}: {message}"
        );
        assert!(message.contains("client.pem"), "{mode}: {message}");
        assert!(!message.contains("quary:quary"), "{message}");
    }
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_host_the_certificate_does_not_name_fails_only_verify_full() {
    let Some(server) = pg_tls() else { return };
    let ca = ca(&server);
    for host in ["db.example.com", "127.0.0.2"] {
        let message = refused(&at(&server, host, &format!("sslmode=verify-full&{ca}")));
        assert!(message.contains(&format!("not valid for {host};")), "{message}");
        assert!(message.contains("verify-ca"), "{message}");
        for options in [
            format!("sslmode=prefer&{ca}"),
            format!("sslmode=verify-ca&{ca}"),
            "sslmode=require".to_string(),
        ] {
            let mut session = connected(&at(&server, host, &options));
            assert!(encrypted(&mut *session), "{host}: {options}");
        }
    }
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn verify_full_accepts_an_ip_address_the_certificate_lists() {
    let Some(server) = pg_tls() else { return };
    let options = format!("sslmode=verify-full&{}", ca(&server));
    let mut session = connected(&at(&server, "127.0.0.1", &options));
    assert!(encrypted(&mut *session));
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn verify_ca_without_a_ca_file_is_refused() {
    let Some(server) = pg_tls() else { return };
    let message = refused(&server.with("sslmode=verify-ca"));
    assert!(
        message.contains("sslmode=verify-ca needs the CA certificate"),
        "{message}"
    );
    assert!(message.contains("sslrootcert"), "{message}");
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_client_certificate_logs_in_a_role_that_needs_one() {
    let Some(server) = pg_tls() else { return };
    let base = server.url.replacen("quary:quary@", "quary_cert@", 1);
    let identity = format!(
        "sslmode=verify-full&{}&sslcert={}&sslkey={}",
        ca(&server),
        server.file("client.pem"),
        server.file("client.key")
    );
    let mut session = connected(&with_options(&base, &identity));
    assert_eq!(
        scalar(&mut *session, "SELECT current_user").as_deref(),
        Some("quary_cert")
    );

    let without = refused(&with_options(&base, &format!("sslmode=verify-full&{}", ca(&server))));
    assert!(without.contains("certificate"), "{without}");
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_missing_file_fails_before_connecting_and_names_the_option() {
    let Some(server) = pg_tls() else { return };
    let missing = server.file("missing.pem");
    for options in [
        format!("sslmode=verify-full&sslrootcert={missing}"),
        format!("sslmode=require&sslcert={missing}&sslkey={}", server.file("client.key")),
        format!("sslmode=require&sslcert={}&sslkey={missing}", server.file("client.pem")),
    ] {
        let message = refused(&server.with(&options));
        assert!(
            message.contains("missing.pem") && message.contains("does not exist"),
            "{message}"
        );
        assert!(message.contains("(ssl"), "{message}");
        assert!(!message.contains("quary:quary"), "{message}");
    }
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_cancel_reaches_a_server_over_tls() {
    let Some(server) = pg_tls() else { return };
    let mut session = connected(&server.with(&format!("sslmode=verify-full&{}", ca(&server))));
    let canceller = session.canceller();
    let started = Instant::now();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    let mut finishes = Vec::new();
    session
        .run("SELECT pg_sleep(30)", &RunOptions::default(), &mut |event| {
            if let Event::Finished(finish) = event {
                finishes.push(finish);
            }
        })
        .unwrap_or_else(|err| panic!("{err}"));
    let _ = stopper.join();
    assert!(matches!(finishes[..], [Finish::Cancelled]), "{finishes:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(encrypted(&mut *session), "the next run reconnects over TLS");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_server_without_tls_is_used_plain_by_prefer_and_refused_by_the_rest() {
    let (url, named) = Server::Postgres.target();
    if connect(&url).is_err() && !named {
        eprintln!("skipped: no Postgres fixture server");
        return;
    }
    let mut probe = connected(&with_options(&url, "sslmode=disable"));
    if scalar(&mut *probe, "SHOW ssl").as_deref() != Some("off") {
        eprintln!("skipped: the server in {} has TLS on", Server::Postgres.env_var());
        return;
    }
    let tls = pg_tls();
    let with_ca = |mode: &str| tls.as_ref().map(|server| format!("sslmode={mode}&{}", ca(server)));
    let plain = ["sslmode=disable".to_string(), "sslmode=prefer".to_string()];
    for options in plain.into_iter().chain(with_ca("prefer")) {
        let mut session = connected(&with_options(&url, &options));
        assert!(!encrypted(&mut *session), "{options}");
    }
    let tls_only = ["sslmode=require".to_string(), "sslmode=verify-full".to_string()];
    for options in tls_only.into_iter().chain(with_ca("verify-ca")) {
        let message = refused(&with_options(&url, &options));
        assert!(message.contains("does not accept TLS"), "{options}: {message}");
        let mode = options.split('&').next().unwrap_or_default();
        assert!(message.contains(mode), "{message}");
        assert!(message.contains("sslmode=prefer"), "{message}");
    }
}

#[test]
#[ignore = "needs a Postgres server with TLS"]
fn a_refused_login_gets_a_hint_for_its_own_cause() {
    let Some(server) = pg_tls() else { return };
    let hint = |login: &str, options: &str| {
        let url = with_options(&server.url.replacen("quary:quary@", login, 1), options);
        match connect(&url) {
            Ok(_) => panic!("{login} logged in with {options}"),
            Err(err) => (
                err.hint.clone().unwrap_or_else(|| panic!("no hint: {err}")),
                err.message,
            ),
        }
    };
    let (needs_tls, message) = hint("quary_tls:quary@", "sslmode=disable");
    assert!(needs_tls.contains("sslmode=require"), "{message}: {needs_tls}");
    let mut session = connected(
        &server
            .with("sslmode=require")
            .replacen("quary:quary@", "quary_tls:quary@", 1),
    );
    assert!(encrypted(&mut *session));

    for options in ["sslmode=disable", "sslmode=require"] {
        for login in ["quary:generated-wrong@", "quary_tls:generated-wrong@"] {
            if login.starts_with("quary_tls") && options == "sslmode=disable" {
                continue;
            }
            let (wrong, message) = hint(login, options);
            assert!(
                wrong.contains("password") && !wrong.contains("TLS"),
                "{message}: {wrong}"
            );
            assert!(!message.contains("generated-wrong"), "{message}");
        }
    }
    let without = with_options(&server.url.replacen("quary:quary@", "quary@", 1), "sslmode=require");
    let Err(none) = connect(&without) else {
        panic!("logged in without a password")
    };
    assert!(none.is_password_not_sent(), "{none}");
}
