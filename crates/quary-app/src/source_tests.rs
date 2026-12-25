use std::fs;
use std::io::ErrorKind;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use quary_core::connection::{SshSettings, TlsMode};

use super::*;
use crate::workspace::{Again, Conn, Workspace, WorkspaceId};

#[test]
fn a_url_names_its_window_after_the_database_else_the_host() {
    assert_eq!(Source::postgres("postgres://localhost:5432/shop".into()).name, "shop");
    assert_eq!(Source::postgres("postgres://db.example/".into()).name, "db.example");
    assert_eq!(Source::postgres("not a url".into()).name, "PostgreSQL");
}

fn shop() -> ConnectionConfig {
    let mut config = ConnectionConfig::new("Local shop", DriverKind::Postgres);
    config.host = "localhost".into();
    config.user = Some("app".into());
    config.database = Some("shop".into());
    config
}

fn target(source: &Source) -> &str {
    source
        .target()
        .expect("a connection without ssh connects directly")
        .as_str()
}

#[test]
fn a_saved_connection_keeps_its_name_and_takes_the_password_it_is_given() {
    let config = shop();
    let source = Source::saved(&config, None).expect("postgres has a driver");
    assert_eq!(source.name, "Local shop");
    assert_eq!(target(&source), format_connection_url(&config, None));
    let password = Password::new("generated-test-password");
    let with = Source::saved(&config, Some(&password)).expect("postgres has a driver");
    assert_eq!(target(&with), format_connection_url(&config, Some(&password)));
    assert!(target(&with).contains("generated-test-password"));
    let demo = ConnectionConfig::new("Demo", DriverKind::Demo);
    assert!(Source::saved(&demo, None).is_none());
    assert!(!Source::supports(&demo) && Source::supports(&config));
}

#[test]
fn a_file_is_opened_by_its_path_or_its_url() {
    let open = |text: &str| Source::from_url(&Password::new(text));
    for (text, expected) in [
        ("/data/shop.db", "sqlite:///data/shop.db"),
        ("/data/a=b", "sqlite:///data/a%3Db"),
        ("sqlite:///data/shop.db?mode=ro", "sqlite:///data/shop.db?mode=ro"),
        ("sqlite::memory:", "sqlite::memory:"),
        ("~/shop.db", "sqlite:~/shop.db"),
    ] {
        let source = open(text).unwrap_or_else(|err| panic!("{text}: {err}"));
        assert_eq!(target(&source), expected, "{text}");
        assert!(source.unsaved.is_some(), "{text}");
    }
    let relative = open("shop.db").expect("a file in the current folder");
    assert_eq!(relative.name, "shop.db");
    assert!(target(&relative).starts_with("sqlite:///"), "{}", target(&relative));
    let postgres = open("host=localhost dbname=shop.db").expect("a connection string");
    assert_eq!(postgres.driver.kind(), DriverKind::Postgres);
    let refused = open("sqlite:shop.db?key=hunter2").err().expect("the option is refused");
    assert!(!refused.contains("hunter2"), "{refused}");
}

#[test]
fn a_source_says_what_marks_its_connection_and_a_bare_url_claims_no_environment() {
    let mut config = shop();
    config.colour = Some("#ff3b30".into());
    config.environment = Environment::Production;
    let source = Source::saved(&config, None).expect("postgres has a driver");
    assert_eq!(source.colour.as_deref(), Some("#ff3b30"));
    assert_eq!(source.environment, Some(Environment::Production));
    assert_eq!(source.database.as_deref(), Some("shop"));
    let url = Source::postgres("postgres://db.example/orders".into());
    assert_eq!((url.environment, url.colour), (None, None));
    assert_eq!(url.database.as_deref(), Some("orders"));
    assert_eq!(source.server.as_deref(), Some("localhost:5432"));
    assert_eq!(url.server.as_deref(), Some("db.example:5432"));
    assert_eq!(Source::demo().server, None);
}

#[test]
fn duckdb_opens_only_in_a_build_that_has_it() {
    let open = |text: &str| Source::from_url(&Password::new(text));
    for (text, expected) in [
        ("duckdb:///data/shop.db?mode=ro", "duckdb:///data/shop.db?mode=ro"),
        ("/data/shop.duckdb", "duckdb:///data/shop.duckdb"),
        ("/data/sales.csv", "duckdb:///data/sales.csv"),
        ("duckdb::memory:", "duckdb::memory:"),
    ] {
        match open(text) {
            Ok(source) => {
                assert!(duckdb::BUILT_IN, "{text}");
                assert_eq!(target(&source), expected, "{text}");
                assert_eq!(source.driver.kind(), DriverKind::DuckDb, "{text}");
            }
            Err(err) => {
                assert!(!duckdb::BUILT_IN, "{text}: {err}");
                assert_eq!(err, duckdb::LEFT_OUT, "{text}");
            }
        }
    }
    let kinds = |current| offered(current).any(|kind| kind == DriverKind::DuckDb);
    assert_eq!(kinds(DriverKind::Postgres), duckdb::BUILT_IN);
    assert!(kinds(DriverKind::DuckDb), "a saved connection keeps its kind");
}

#[test]
fn only_a_kind_without_a_driver_gives_a_reason_it_cannot_connect() {
    for driver in drivers() {
        assert_eq!(no_driver(driver.kind()), None);
    }
    for kind in offered(DriverKind::Postgres) {
        assert_eq!(no_driver(kind), None);
    }
    let reason = no_driver(DriverKind::Demo);
    assert_eq!(reason.as_deref(), Some("Quary cannot connect to Demo databases yet."));
}

#[test]
fn a_password_the_server_asks_for_and_did_not_get_is_explained() {
    let source = Source::saved(&shop(), None).expect("postgres has a driver");
    let explained = |source: &Source| source.explained(DbError::password_not_sent()).message;
    assert_eq!(
        explained(&source),
        "The server asks for a password, and Quary sent none: this connection has none."
    );
    for reason in ["access denied", "access denied."] {
        assert_eq!(
            explained(&source.clone().with_unread_password(reason.into())),
            "The server asks for a password, and Quary sent none: the saved one could not be read from the Keychain \
             (access denied)."
        );
    }
    let refused = DbError::new("password authentication failed for user \"app\"");
    assert_eq!(source.explained(refused.clone()), refused);
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Scratch {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "quary-source-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scratch directory");
    Scratch(dir)
}

/// A stand-in for the system ssh that runs `body` with ssh's arguments.
fn stand_in(dir: &Path, body: &str) -> TunnelOptions {
    let program = dir.join("ssh");
    fs::write(&program, format!("#!/bin/sh\n{body}\n")).expect("write the stand-in ssh");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("make the stand-in executable");
    TunnelOptions {
        program,
        ready_timeout: Duration::from_secs(10),
        ..TunnelOptions::default()
    }
}

/// Listens on the `-L` socket as ssh does, though what answers there is not a database.
fn listening(dir: &Path) -> TunnelOptions {
    stand_in(
        dir,
        r#"for arg; do [ "$prev" = -L ] && spec=$arg; prev=$arg; done
exec /usr/bin/nc -lkU "${spec%%:*}""#,
    )
}

fn refused_login(dir: &Path) -> TunnelOptions {
    stand_in(dir, "echo 'app@bastion: Permission denied (publickey).' >&2; exit 255")
}

/// A database host that counts as reached the moment anything connects to it.
fn watched_host() -> (TcpListener, ConnectionConfig) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    listener.set_nonblocking(true).expect("make the listener non-blocking");
    let mut config = shop();
    config.host = "127.0.0.1".into();
    config.port = Some(listener.local_addr().expect("the port").port());
    config.ssh = Some(SshSettings {
        host: "bastion".into(),
        ..SshSettings::default()
    });
    (listener, config)
}

fn never_reached(listener: &TcpListener) {
    match listener.accept() {
        Err(err) if err.kind() == ErrorKind::WouldBlock => {}
        other => panic!("the database host was reached directly: {other:?}"),
    }
}

fn alive(pid: u32) -> bool {
    let state = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    !state.is_empty() && !state.starts_with('Z')
}

fn gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn socket_dirs() -> Vec<PathBuf> {
    let prefix = format!("quary-tunnel-{}-", std::process::id());
    [std::env::temp_dir(), PathBuf::from("/tmp")]
        .iter()
        .filter_map(|base| fs::read_dir(base).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

#[test]
fn a_saved_connection_with_ssh_has_no_direct_target_and_opens_nothing_until_it_connects() {
    let dir = scratch();
    let (listener, config) = watched_host();
    let source = Source::saved_with(&config, None, listening(&dir.0)).expect("postgres has a driver");
    assert!(source.target().is_none());
    assert_eq!(source.tunnel_pid(), None);
    never_reached(&listener);
}

#[test]
fn a_tunnel_that_fails_is_the_error_and_the_host_is_never_tried() {
    let dir = scratch();
    let (listener, config) = watched_host();
    let source = Source::saved_with(&config, None, refused_login(&dir.0)).expect("postgres has a driver");
    let err = source.connect().err().expect("the tunnel refused the login");
    assert!(err.message.contains("SSH server refused the login"), "{}", err.message);
    let again = source.connect().err().expect("a second connect tries the tunnel again");
    assert_eq!(again.message, err.message);
    never_reached(&listener);
}

#[test]
fn a_workspace_whose_tunnel_fails_shows_why_without_connecting_directly() {
    let dir = scratch();
    let (listener, config) = watched_host();
    let source = Source::saved_with(&config, None, refused_login(&dir.0)).expect("postgres has a driver");
    let mut w = Workspace::new(WorkspaceId(0), source, None);
    w.connect();
    match &w.conn {
        Conn::Failed(err) => assert!(err.message.contains("SSH server refused the login"), "{err}"),
        other => panic!("the workspace shows the tunnel's failure, not {other:?}"),
    }
    never_reached(&listener);
}

#[test]
fn every_session_shares_one_tunnel_that_restarts_and_stops_with_its_workspace() {
    let dir = scratch();
    let (listener, config) = watched_host();
    let source = Source::saved_with(&config, None, listening(&dir.0)).expect("postgres has a driver");
    let socket = format!(".s.PGSQL.{}", config.port.unwrap_or_default());
    let mut w = Workspace::new(WorkspaceId(0), source.clone(), None);
    w.connect();
    assert!(matches!(w.conn, Conn::Failed(_)), "nc is not a database: {:?}", w.conn);
    let first = source.tunnel_pid().expect("connecting opened the tunnel");
    assert!(alive(first));
    let _ = source.connect();
    assert_eq!(source.tunnel_pid(), Some(first), "a second session reuses the tunnel");
    let opened: Vec<_> = socket_dirs().into_iter().filter(|d| d.join(&socket).exists()).collect();
    assert_eq!(opened.len(), 1, "{opened:?}");

    Command::new("/bin/kill")
        .args(["-KILL", &first.to_string()])
        .status()
        .expect("run kill");
    assert!(gone(first));
    let _ = source.connect();
    let second = source.tunnel_pid().expect("the next connect restarts ssh");
    assert_ne!(second, first);
    assert!(alive(second));

    let request = w.farewell();
    drop(w);
    assert!(alive(second), "a request to end a connection still goes through it");
    drop(request);
    assert!(gone(second), "ssh outlived its workspace");
    assert!(!opened[0].exists(), "the socket directory outlived its workspace");
    let closed = source.connect().err().expect("a closed tunnel does not open again");
    assert_eq!(closed.message, "The SSH tunnel was closed.");
    never_reached(&listener);
}

#[test]
fn cancelling_the_connect_ends_its_tunnel_and_a_retry_opens_another() {
    let dir = scratch();
    let (listener, config) = watched_host();
    let source = Source::saved_with(&config, None, listening(&dir.0)).expect("postgres has a driver");
    let mut w = Workspace::new(WorkspaceId(0), source, None);
    w.connect();
    let first = w.source.tunnel_pid().expect("connecting opened the tunnel");
    w.conn = Conn::starting(true);
    w.cancel_connecting();
    assert_eq!(w.conn, Conn::Cancelled);
    assert!(gone(first), "ssh outlived the cancelled connect");
    assert_eq!(w.source.tunnel_pid(), None);
    w.connect_again(Again::Retry);
    assert!(matches!(w.conn, Conn::Failed(_)), "nc is not a database: {:?}", w.conn);
    let second = w.source.tunnel_pid().expect("the retry opened a tunnel");
    assert!(second != first && alive(second));
    never_reached(&listener);
}

/// Opens a saved connection with SSH as the welcome window does, through an sshd and Postgres.
/// Ignored by default and skipped unless an sshd is named, as in `quary-testkit`'s `ssh_tunnel`:
/// `QUARY_TEST_SSH_CONFIG=<ssh config> QUARY_TEST_SSH_HOST=<host alias in it>
/// QUARY_TEST_SSH_DB=<postgres host:port seen from sshd> cargo test -p quary-app -- --ignored`.
#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_saved_connection_with_ssh_opens_through_a_real_tunnel() {
    let Some(server) = quary_testkit::ssh::ssh_server() else {
        return;
    };
    let mut config = ConnectionConfig::new("Through the bastion", DriverKind::Postgres);
    config.host = server.db_host.clone();
    config.port = Some(server.db_port);
    config.user = Some("quary".into());
    config.database = Some("quary".into());
    config.ssh = Some(server.settings());
    let options = server.options();
    let password = Password::new("quary");
    let source = Source::saved_with(&config, Some(&password), options.clone()).expect("postgres has a driver");
    let mut w = Workspace::new(WorkspaceId(0), source.clone(), None);
    w.connect();
    assert_eq!(w.conn, Conn::Ready("quary".into()));
    let pid = source.tunnel_pid().expect("the workspace opened the tunnel");
    let mut session = source
        .connect()
        .expect("another session connects through the same tunnel");
    assert_eq!(
        quary_testkit::scalar(&mut *session, "SELECT count(*) FROM big_table"),
        Some(quary_testkit::BIG_TABLE_ROWS.to_string())
    );
    assert_eq!(source.tunnel_pid(), Some(pid));
    drop(session);
    drop(w);
    assert!(gone(pid), "ssh outlived its workspace");

    let mut unreachable = config.clone();
    unreachable.ssh = Some(SshSettings {
        host: "quary-no-such-host.invalid".into(),
        ..SshSettings::default()
    });
    let failing = Source::saved_with(&unreachable, Some(&password), options).expect("postgres has a driver");
    let mut w = Workspace::new(WorkspaceId(1), failing, None);
    w.connect();
    assert!(matches!(w.conn, Conn::Failed(_)), "{:?}", w.conn);
}

#[test]
fn a_url_from_outside_opens_a_temporary_connection_that_can_be_saved() {
    let url = Password::new("postgres://app:generated-test-password@localhost:6543/shop");
    let source = Source::from_url(&url).expect("the URL opens");
    assert_eq!(source.name, "shop");
    assert_eq!(target(&source), url.expose());
    let unsaved = source.unsaved.expect("it can be saved");
    assert_eq!(
        unsaved.draft.url(),
        "postgres://app@localhost:6543/shop",
        "the password is kept apart"
    );
    assert_eq!(unsaved.password, Some(Password::new("generated-test-password")));
    let string = Password::new("host=localhost dbname=shop");
    let source = Source::from_url(&string).expect("a connection string opens");
    assert_eq!(target(&source), string.expose());
    assert!(source.unsaved.is_none());
}

#[test]
fn a_url_opens_with_the_driver_its_scheme_names() {
    for (text, kind) in [
        ("mysql://app@localhost/shop?ssl-mode=REQUIRED", DriverKind::MySql),
        ("mariadb://app@localhost/shop", DriverKind::MariaDb),
        ("postgres://app@localhost/shop", DriverKind::Postgres),
    ] {
        let source = Source::from_url(&Password::new(text)).expect("the URL opens");
        assert_eq!((source.driver.kind(), source.name.as_str()), (kind, "shop"));
        assert_eq!(target(&source), text);
        assert_eq!(source.unsaved.map(|unsaved| unsaved.draft.driver), Some(kind));
    }
}

#[test]
fn a_url_that_does_not_open_says_why_without_its_secrets() {
    for url in [
        "postgres://app:hunter2@localhost:port/shop",
        "mysql://app:hunter2@localhost/shop?schema=public",
        "https://app:hunter2@localhost/shop",
        "postgres://app@localhost/shop?sslpassword=hunter2",
        "postgres://app:hunter2@localhost/shop?schema=public",
        "postgres://app:hunter2@localhost/shop?schema=public&hostaddr=127.0.0.1",
        "hunter2",
    ] {
        let err = Source::from_url(&Password::new(url)).err().expect("it is refused");
        assert!(!err.contains("hunter2"), "{err}");
    }
}

#[test]
fn a_saved_connection_with_an_option_that_names_a_field_reaches_no_server() {
    let dir = scratch();
    for option in ["host", "HostAddr", "p%6Frt", "sslmode"] {
        let (listener, tunnelled) = watched_host();
        let mut direct = tunnelled.clone();
        direct.ssh = None;
        direct.tls.mode = TlsMode::VerifyFull;
        for mut config in [direct, tunnelled] {
            config.options.insert(option.to_owned(), "127.0.0.1".to_owned());
            let source = Source::saved_with(&config, Some(&Password::new("hunter2")), listening(&dir.0))
                .expect("postgres has a driver");
            assert!(source.target().is_none(), "{option}");
            let err = source.connect().err().expect("it is refused");
            assert!(err.message.contains("remove the option"), "{}", err.message);
            assert_eq!(source.tunnel_pid(), None, "{option}");
        }
        never_reached(&listener);
    }
}

#[test]
fn a_connection_string_is_checked_when_it_opens_and_cannot_be_saved() {
    for text in [
        "host=localhost dbname=shop password='correct hunter2'",
        "postgres://app:hunter2@localhost/shop?hostaddr=127.0.0.1",
    ] {
        let source = Source::from_url(&Password::new(text)).expect("it reads");
        assert!(source.unsaved.is_none(), "{text}");
    }
    for text in [
        "host=localhost password=correct hunter2",
        "host=localhost password=correct hunter2=horse",
        "app:hunter2@tcp(localhost:3306)/shop?parseTime=true",
    ] {
        let err = Source::from_url(&Password::new(text)).err().expect("it is refused");
        assert!(!err.contains("hunter2"), "{err}");
    }
}

#[test]
fn a_source_knows_the_database_it_asks_for_before_it_connects() {
    let asked = |config: &ConnectionConfig| Source::saved(config, None).and_then(|source| source.database);
    let mut config = shop();
    assert_eq!(asked(&config).as_deref(), Some("shop"));
    config.database = None;
    assert_eq!(asked(&config), None);
    let url = Source::postgres("postgres://app@localhost/orders".to_owned());
    assert_eq!(url.database.as_deref(), Some("orders"));
}
