//! The client against the fixture servers.

#![allow(clippy::expect_used)]

use std::thread;
use std::time::{Duration, Instant};

use quary_core::connection::{Password, TlsMode, parse_connection_url};
use quary_mysql::wire::{self, Connection, Endpoint, Options, Reply, Tls, WireError};
use quary_testkit::{BIG_TABLE_ROWS, Refusal, Server, refusal};

const SERVERS: [Server; 2] = [Server::MySql, Server::MariaDb];

fn options(server: Server, mode: TlsMode) -> Options {
    let parsed = parse_connection_url(&server.target().0).expect("the fixture's URL is valid");
    let mut tls = parsed.config.tls;
    tls.mode = mode;
    Options {
        endpoint: Endpoint::Tcp {
            host: parsed.config.host,
            port: parsed.config.port.expect("the fixture's URL has a port"),
        },
        address: None,
        user: parsed.config.user.expect("the fixture's URL has a user"),
        password: parsed.password.expect("the fixture's URL has a password"),
        database: parsed.config.database,
        tls: Tls::new(&tls, false).expect("TLS can be set up"),
        timeout: Duration::from_secs(10),
    }
}

/// Connects over TLS, `None` after printing why the test skips.
fn connect(server: Server) -> Option<Connection> {
    match wire::connect(&options(server, TlsMode::Require)) {
        Ok(connection) => Some(connection),
        Err(err) => match refusal(server, server.target().1, &err.to_string()) {
            Refusal::Skip(message) => {
                eprintln!("{message}");
                None
            }
            Refusal::Fail(message) => panic!("{message}"),
        },
    }
}

fn scalar(connection: &mut Connection, sql: &str) -> Option<String> {
    connection.query(sql).expect("the query runs");
    let row = connection
        .next_row()
        .expect("a row can be read")
        .expect("there is a row");
    assert!(connection.next_result().expect("the result ends").is_none());
    let value = row.values().next().expect("there is a column");
    value.map(|value| String::from_utf8(value.to_vec()).expect("the value is text"))
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn it_signs_in_with_and_without_tls() {
    for server in SERVERS {
        let Some(mut secured) = connect(server) else { continue };
        assert_eq!(secured.is_mariadb(), server == Server::MariaDb);
        assert_eq!(
            scalar(&mut secured, "SELECT CONNECTION_ID()"),
            Some(secured.id().to_string())
        );
        let cipher =
            "SELECT VARIABLE_VALUE <> '' FROM performance_schema.session_status WHERE VARIABLE_NAME = 'Ssl_cipher'";
        let cipher = match server {
            Server::MariaDb => cipher.replace("performance_schema", "information_schema"),
            _ => cipher.to_owned(),
        };
        assert_eq!(scalar(&mut secured, &cipher).as_deref(), Some("1"));
        let mut plain = wire::connect(&options(server, TlsMode::Disable)).expect("it remembers the password");
        assert_eq!(scalar(&mut plain, &cipher).as_deref(), Some("0"));
        assert_eq!(scalar(&mut plain, "SELECT 'é€😀'").as_deref(), Some("é€😀"));
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_wrong_password_is_refused() {
    for server in SERVERS {
        if connect(server).is_none() {
            continue;
        }
        for mode in [TlsMode::Require, TlsMode::Disable] {
            let wrong = Options {
                password: Password::new("wrong"),
                ..options(server, mode)
            };
            let refused = wire::connect(&wrong).err().expect("the password is wrong");
            match (server, mode) {
                (Server::MySql, TlsMode::Disable) => assert!(matches!(refused, WireError::Refused(_)), "{refused}"),
                _ => assert!(
                    matches!(&refused, WireError::Server(why) if why.code == 1045),
                    "{refused}"
                ),
            }
        }
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_large_result_is_read_row_by_row_and_a_large_value_whole() {
    for server in SERVERS {
        let Some(mut connection) = connect(server) else {
            continue;
        };
        connection.query("SELECT * FROM big_table").expect("the table is there");
        let mut rows = 0;
        while connection.next_row().expect("a row can be read").is_some() {
            rows += 1;
        }
        assert_eq!(rows, BIG_TABLE_ROWS);
        let length = 17_000_000;
        let value = scalar(&mut connection, &format!("SELECT REPEAT('x', {length})"));
        let value = value.expect("the server's max_allowed_packet is above 17 MB");
        assert_eq!(value.len(), length);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn an_error_leaves_the_transaction_as_the_server_says() {
    for server in SERVERS {
        let Some(mut connection) = connect(server) else {
            continue;
        };
        assert!(matches!(connection.query("BEGIN"), Ok(Reply::Done(outcome)) if outcome.in_transaction()));
        assert!(matches!(connection.query("SELECT nope"), Err(WireError::Server(why)) if why.code == 1054));
        let limit = Duration::from_secs(5);
        assert!(
            connection
                .ping_within(limit)
                .expect("the server is there")
                .in_transaction()
        );
        connection.query("ROLLBACK").expect("it rolls back");
        assert!(!connection.last().in_transaction());
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn another_thread_can_end_a_connection_that_waits() {
    for server in SERVERS {
        let Some(mut connection) = connect(server) else {
            continue;
        };
        let closer = connection.closer().expect("the connection is open");
        let ending = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            closer.close();
        });
        let started = Instant::now();
        let ended = connection.query("SELECT SLEEP(20)").and_then(|_| connection.next_row());
        assert!(ended.is_err_and(|err| err.is_fatal()));
        assert!(started.elapsed() < Duration::from_secs(10));
        ending.join().expect("the other thread ends");
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_second_connection_reaches_the_address_that_answered() {
    for server in SERVERS {
        let Some(first) = connect(server) else { continue };
        let nowhere = Options {
            endpoint: Endpoint::Tcp {
                host: "nowhere.invalid".to_owned(),
                port: 1,
            },
            address: first.address(),
            ..options(server, TlsMode::Require)
        };
        let second = wire::connect(&nowhere).expect("the address is known");
        assert_eq!(second.address(), first.address());
        assert_ne!(second.id(), first.id());
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_server_that_does_not_answer_in_time_loses_its_connection() {
    for server in SERVERS {
        let Some(mut connection) = connect(server) else {
            continue;
        };
        let deadline = Instant::now() + Duration::from_millis(300);
        connection.set_deadline(Some(deadline)).expect("the connection is open");
        let late = connection.query("SELECT SLEEP(20)").and_then(|_| connection.next_row());
        assert!(late.is_err_and(|err| err.is_fatal()));
        assert!(connection.is_closed());
    }
}
