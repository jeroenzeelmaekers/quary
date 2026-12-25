//! Which certificates each `ssl-mode` accepts, against a real server. Ignored by default and skipped
//! when `mysql-tls` is absent: `scripts/tls-fixture && docker compose --profile tls up -d --wait`.

#![allow(clippy::expect_used)]

use std::fs;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use quary_core::connection::{Password, TlsMode, TlsSettings, parse_connection_url};
use quary_mysql::wire::{self, Connection, Endpoint, Options, Tls, WireError};
use quary_testkit::tls::{TlsFixture, mysql_tls};

fn settings(server: &TlsFixture, mode: TlsMode, ca: Option<&str>) -> TlsSettings {
    TlsSettings {
        mode,
        ca_cert: ca.map(|file| server.certs.join(file)),
        ..TlsSettings::default()
    }
}

/// The fixture under the name `host`, whatever the address it is reached at.
fn options(server: &TlsFixture, host: &str, tls: &TlsSettings) -> Options {
    let parsed = parse_connection_url(&server.url).expect("the fixture's URL is valid");
    let port = parsed.config.port.expect("the fixture's URL has a port");
    let ip = parsed.config.host.parse().expect("the fixture's URL has an address");
    Options {
        endpoint: Endpoint::Tcp {
            host: host.to_owned(),
            port,
        },
        address: Some(SocketAddr::new(ip, port)),
        user: parsed.config.user.expect("the fixture's URL has a user"),
        password: parsed.password.expect("the fixture's URL has a password"),
        database: parsed.config.database,
        tls: Tls::new(tls, false).expect("the files can be read"),
        timeout: Duration::from_secs(10),
    }
}

fn fixture() -> Option<TlsFixture> {
    mysql_tls(|server| {
        if !server.certs.join("ca.pem").exists() {
            return Err("its certificates are missing".to_owned());
        }
        let checked = settings(server, TlsMode::VerifyFull, Some("ca.pem"));
        let connected = wire::connect(&options(server, "localhost", &checked));
        connected.map(drop).map_err(|err| err.to_string())
    })
}

fn is_encrypted(connection: &mut Connection) -> bool {
    connection
        .query(
            "SELECT VARIABLE_VALUE FROM performance_schema.session_status WHERE VARIABLE_NAME = 'Ssl_cipher' AND \
             VARIABLE_VALUE <> ''",
        )
        .expect("the query runs");
    let row = connection.next_row().expect("a row can be read");
    connection.next_result().expect("the result ends");
    row.is_some()
}

fn refused(options: &Options) -> String {
    match wire::connect(options) {
        Ok(_) => panic!("it connected"),
        Err(WireError::Refused(why)) => why,
        Err(err) => panic!("another error: {err}"),
    }
}

#[test]
#[ignore = "needs a MySQL server with TLS"]
fn every_mode_connects_to_a_server_it_trusts() {
    let Some(server) = fixture() else { return };
    for (mode, ca, is_secret) in [
        (TlsMode::Prefer, None, true),
        (TlsMode::Require, None, true),
        (TlsMode::Prefer, Some("ca.pem"), true),
        (TlsMode::Require, Some("ca.pem"), true),
        (TlsMode::VerifyCa, Some("ca.pem"), true),
        (TlsMode::VerifyFull, Some("ca.pem"), true),
        (TlsMode::Disable, None, false),
    ] {
        for host in ["localhost", "127.0.0.1"] {
            let options = options(&server, host, &settings(&server, mode, ca));
            let mut connection = wire::connect(&options).expect("it connects");
            assert_eq!(is_encrypted(&mut connection), is_secret, "{mode:?} {ca:?} {host}");
            assert_eq!(connection.is_encrypted(), is_secret, "{mode:?} {ca:?} {host}");
        }
    }
}

#[test]
#[ignore = "needs a MySQL server with TLS"]
fn a_certificate_from_an_unknown_ca_is_refused_by_every_mode_given_a_ca() {
    let Some(server) = fixture() else { return };
    let system = refused(&options(
        &server,
        "localhost",
        &settings(&server, TlsMode::VerifyFull, None),
    ));
    assert!(system.contains("system's trusted certificates"), "{system}");
    for mode in [
        TlsMode::Prefer,
        TlsMode::Require,
        TlsMode::VerifyCa,
        TlsMode::VerifyFull,
    ] {
        let other = settings(&server, mode, Some("client.pem"));
        let why = refused(&options(&server, "localhost", &other));
        assert!(why.contains("not signed by a certificate authority"), "{mode:?}: {why}");
        assert!(why.contains("client.pem"), "{mode:?}: {why}");
    }
}

#[test]
#[ignore = "needs a MySQL server with TLS"]
fn a_host_the_certificate_does_not_name_fails_only_verify_identity() {
    let Some(server) = fixture() else { return };
    for host in ["db.example.com", "127.0.0.2"] {
        let full = settings(&server, TlsMode::VerifyFull, Some("ca.pem"));
        let why = refused(&options(&server, host, &full));
        assert!(why.contains(&format!("not valid for {host};")), "{why}");
        for (mode, ca) in [
            (TlsMode::Prefer, Some("ca.pem")),
            (TlsMode::VerifyCa, Some("ca.pem")),
            (TlsMode::Require, None),
        ] {
            let options = options(&server, host, &settings(&server, mode, ca));
            let mut connection = wire::connect(&options).expect("the name does not matter");
            assert!(is_encrypted(&mut connection), "{host} {mode:?}");
        }
    }
}

#[test]
#[ignore = "needs a MySQL server with TLS"]
fn a_client_certificate_signs_in_a_user_that_needs_one() {
    let Some(server) = fixture() else { return };
    let without = settings(&server, TlsMode::VerifyFull, Some("ca.pem"));
    let with = TlsSettings {
        client_cert: Some(server.certs.join("client.pem")),
        client_key: Some(server.certs.join("client.key")),
        ..without.clone()
    };
    for (tls, is_known) in [(&with, true), (&without, false)] {
        let options = Options {
            user: "quary_cert".to_owned(),
            password: Password::new(""),
            ..options(&server, "localhost", tls)
        };
        assert_eq!(wire::connect(&options).is_ok(), is_known);
    }
}

/// A socket that leads to `address` for one connection, as the near end of an SSH tunnel does.
fn relay(name: &str, address: SocketAddr) -> PathBuf {
    let path = std::env::temp_dir().join(format!("quary-{name}-{}.sock", std::process::id()));
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).expect("the socket is free");
    thread::spawn(move || -> io::Result<()> {
        let (near, _) = listener.accept()?;
        let far = TcpStream::connect(address)?;
        let (mut from_near, mut to_far): (UnixStream, TcpStream) = (near.try_clone()?, far.try_clone()?);
        thread::spawn(move || {
            let _ = io::copy(&mut from_near, &mut to_far);
            let _ = to_far.shutdown(std::net::Shutdown::Write);
        });
        let (mut from_far, mut to_near) = (far, near);
        io::copy(&mut from_far, &mut to_near)?;
        to_near.flush()?;
        to_near.shutdown(std::net::Shutdown::Write)
    });
    path
}

#[test]
#[ignore = "needs a MySQL server with TLS"]
fn a_certificate_is_checked_against_the_host_behind_a_tunnel() {
    let Some(server) = fixture() else { return };
    let full = settings(&server, TlsMode::VerifyFull, Some("ca.pem"));
    for (host, is_named) in [("localhost", true), ("db.example.com", false)] {
        let direct = options(&server, host, &full);
        let socket = relay(host, direct.address.expect("the fixture's address is known"));
        let tunnelled = Options {
            endpoint: Endpoint::Tunnel {
                socket: socket.clone(),
                host: host.to_owned(),
            },
            address: None,
            ..direct
        };
        if is_named {
            wire::connect(&tunnelled).expect("the certificate names the host");
        } else {
            let why = refused(&tunnelled);
            assert!(why.contains("not valid for db.example.com;"), "{why}");
        }
        fs::remove_file(&socket).expect("the socket is there");
    }
}
