//! Disconnecting a session whose server lets no second connection in, as a full pool or a role at
//! its connection limit does. Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use quary_core::connection::{TlsMode, format_connection_url, parse_connection_url};
use quary_core::driver::{
    ConnectionTarget, DISCONNECT_LIMIT, Disconnected, Driver, OnDisconnected, RunOptions, Transaction,
};
use quary_pg::PgDriver;
use quary_testkit::Server;

/// What a cancel request says in place of a protocol version.
const CANCEL_REQUEST: [u8; 4] = 80_877_102_u32.to_be_bytes();

/// How the way to the server treats every connection after the first.
#[derive(Clone, Copy)]
struct Door {
    /// Leaves it unanswered, as a pool without a free connection does, instead of closing it.
    keeps_waiting: bool,
    hears_cancel: bool,
}

/// Copies everything between `client` and `server` until either of them closes.
fn join(client: TcpStream, server: TcpStream) {
    for (from, to) in [(&client, &server), (&server, &client)] {
        let (Ok(mut from), Ok(mut to)) = (from.try_clone(), to.try_clone()) else {
            return;
        };
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Both);
        });
    }
}

fn serve(listener: &TcpListener, server: &str, door: Door) {
    let mut has_admitted = false;
    let mut waiting = Vec::new();
    for mut client in listener.incoming().flatten() {
        let mut head = [0; 8];
        if client.read_exact(&mut head).is_err() {
            continue;
        }
        let is_cancel = head[4..] == CANCEL_REQUEST;
        let is_let_in = if is_cancel { door.hears_cancel } else { !has_admitted };
        if !is_let_in {
            if door.keeps_waiting {
                waiting.push(client);
            }
            continue;
        }
        has_admitted |= !is_cancel;
        if let Ok(mut server) = TcpStream::connect(server)
            && server.write_all(&head).is_ok()
        {
            join(client, server);
        }
    }
}

/// The test server behind `door`, or `None` without a test server.
fn behind(door: Door) -> Option<ConnectionTarget> {
    quary_testkit::pg()?;
    let (url, _) = Server::Postgres.target();
    let Ok(mut parsed) = parse_connection_url(&url) else {
        panic!("the test server's URL does not parse")
    };
    let server = format!("{}:{}", parsed.config.host, parsed.config.port.unwrap_or(5432));
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let at = listener.local_addr().ok()?;
    std::thread::spawn(move || serve(&listener, &server, door));
    parsed.config.host = at.ip().to_string();
    parsed.config.port = Some(at.port());
    parsed.config.tls.mode = TlsMode::Disable;
    let url = format_connection_url(&parsed.config, parsed.password.as_ref());
    Some(ConnectionTarget::new(url))
}

/// Disconnects a session while it runs a statement of five seconds in a transaction, and returns
/// what was heard of it and how long that took.
fn disconnect_behind(door: Door) -> Option<(Disconnected, Duration)> {
    let target = behind(door)?;
    let mut session = match PgDriver.connect(&target) {
        Ok(session) => session,
        Err(err) => panic!("the first connection is let in: {err}"),
    };
    let options = RunOptions::default();
    let began = session.run("BEGIN", &options, &mut |_| {});
    assert_eq!((began, session.transaction_state()), (Ok(()), Transaction::Open));
    let canceller = session.canceller();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let asked = Instant::now();
        canceller.disconnect(OnDisconnected::new(move |what| {
            let _ = tx.send((what, asked.elapsed()));
        }));
    });
    let _ = session.run("SELECT pg_sleep(5)", &options, &mut |_| {});
    assert!(session.is_closed(), "the session lets go of its connection");
    match rx.recv_timeout(DISCONNECT_LIMIT * 2) {
        Ok(heard) => Some(heard),
        Err(err) => panic!("a disconnect always gets an answer: {err}"),
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_request_ends_the_connection_when_no_second_one_gets_in() {
    for keeps_waiting in [false, true] {
        let door = Door {
            keeps_waiting,
            hears_cancel: true,
        };
        let Some((what, took)) = disconnect_behind(door) else {
            return;
        };
        assert_eq!(what, Disconnected::Ended, "waiting: {keeps_waiting}");
        assert!(took < Duration::from_secs(1), "waiting: {keeps_waiting}, {took:?}");
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_server_that_cannot_be_asked_leaves_the_transaction_unconfirmed_after_a_limit() {
    for keeps_waiting in [false, true] {
        let door = Door {
            keeps_waiting,
            hears_cancel: false,
        };
        let Some((what, took)) = disconnect_behind(door) else {
            return;
        };
        assert_eq!(what, Disconnected::Unconfirmed, "waiting: {keeps_waiting}");
        assert!(took < DISCONNECT_LIMIT + Duration::from_secs(1), "{took:?}");
    }
}
