use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use quary_core::capabilities::Capabilities;
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session};
use quary_core::object::DbObject;
use quary_core::schema::SchemaInfo;
use quary_core::split::RunScope;
use rune::TextEdit;

use super::*;
use crate::windows;

thread_local! {
    /// What this test's thread logged.
    pub static NOTED: RefCell<Vec<Noted>> = const { RefCell::new(Vec::new()) };
}

fn noted() -> String {
    lines(|noted| &noted.line).join("\n")
}

fn lines(form: fn(&Noted) -> &String) -> Vec<String> {
    NOTED.with_borrow(|noted| noted.iter().map(|noted| form(noted).clone()).collect())
}

/// Repeats what it was given in its errors, as a careless driver or server would.
struct Echo {
    connects: bool,
}

struct EchoSession;

impl Driver for Echo {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    fn capabilities(&self) -> Capabilities {
        crate::demo::DemoDriver.capabilities()
    }

    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        if self.connects {
            return Ok(Box::new(EchoSession));
        }
        Err(DbError::new(format!(
            "cannot reach {} with password hunt er/2 or hunt%20er%2F2",
            target.as_str()
        )))
    }
}

impl Session for EchoSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Ok(Vec::new())
    }

    fn run(&mut self, sql: &str, _: &RunOptions, _: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        Err(DbError {
            detail: Some("Key (email)=(ada@example.com) already exists.".into()),
            sqlstate: Some("23505".into()),
            ..DbError::new(format!("duplicate key in {sql}"))
        })
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(Nothing)
    }
}

struct Nothing;

impl Cancel for Nothing {
    fn cancel(&self) {}
}

fn open(connects: bool) -> AppState {
    let target = ConnectionTarget::new("postgres://app:hunt%20er%2F2@localhost:5432/shop");
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::direct(Arc::new(Echo { connects }), target, "Shop"));
    s
}

#[test]
fn a_password_in_a_connection_error_is_redacted() {
    open(false);
    let log = noted();
    assert!(log.contains("WARN Could not connect: cannot reach "), "{log}");
    assert!(log.contains("[redacted]"), "{log}");
    for secret in ["hunt", "er/2", "er%2F2", "app:"] {
        assert!(!log.contains(secret), "{secret} is in {log}");
    }
}

#[test]
fn a_failed_statement_logs_its_sqlstate_and_no_sql_or_row() {
    let mut s = open(true);
    if let Some(w) = s.current_mut() {
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("INSERT INTO people VALUES ('Ada')");
        }
        w.run_active(RunScope::All);
    }
    let log = noted();
    assert!(log.contains("INFO A session connected"), "{log}");
    assert!(log.contains("WARN A statement failed with SQLSTATE 23505"), "{log}");
    for data in ["INSERT", "Ada", "ada@", "duplicate", "email"] {
        assert!(!log.contains(data), "{data} is in {log}");
    }
}

#[test]
fn an_sqlstate_that_is_none_is_not_repeated() {
    let mut err = DbError::new("x");
    err.sqlstate = Some("Ada's".into());
    statement_failed(&err);
    assert!(noted().ends_with("WARN A statement failed"));
}

#[test]
fn only_the_app_itself_keeps_a_log() {
    let starts = |args: &[&str]| starts_the_app(&args.iter().map(|&a| a.to_owned()).collect::<Vec<_>>());
    assert!(starts(&["quary"]));
    assert!(starts(&["quary", "--demo"]));
    assert!(starts(&["quary", "--url", "postgres://localhost/shop"]));
    assert!(starts(&["quary", "--url=postgres://localhost/shop"]));
    assert!(!starts(&["quary", "--scene", "demo", "--snap", "out.png"]));
    assert!(!starts(&["quary", "--list-scenes"]));
    assert!(!starts(&["quary", "-h"]));
    assert!(starts(&["quary", "-ApplePersistenceIgnoreState", "YES"]));
}

#[test]
fn copied_diagnostics_name_no_connection_server_or_user() {
    let s = open(true);
    let err = DbError {
        sqlstate: Some("28P01".into()),
        ..DbError::new("db.example.com: password authentication failed for user \"alice\"")
    };
    connect_failed(&s.workspaces[0].source, &err);
    assert!(noted().contains("db.example.com: password authentication failed for user \"alice\""));
    let text = commands::summary(&s, "macOS 26.1, aarch64", &lines(|noted| &noted.public));
    assert!(text.starts_with(concat!("Quary ", env!("CARGO_PKG_VERSION"))), "{text}");
    assert!(
        text.contains("System: macOS 26.1, aarch64\nOpen connections: Postgre"),
        "{text}"
    );
    assert!(
        text.ends_with("WARN A connection failed with SQLSTATE 28P01\n"),
        "{text}"
    );
    for name in ["Shop", "localhost", "example.com", "alice"] {
        assert!(!text.contains(name), "{name} is in {text}");
    }
}

#[test]
fn a_long_connection_message_is_cut_after_its_password_is_hidden() {
    let s = open(true);
    let banner = "x".repeat(MESSAGE_CHARS - 25);
    connect_failed(
        &s.workspaces[0].source,
        &DbError::new(format!("{banner} hunt er/2 {banner}")),
    );
    let log = noted();
    let last = log.lines().last().unwrap_or_default();
    assert!(last.ends_with('…') && last.len() < MESSAGE_CHARS + 60, "{last}");
    assert!(!last.contains("hunt"), "{last}");
}

#[test]
fn a_file_is_revealed_and_a_missing_one_opens_its_folder() {
    let here = std::env::temp_dir();
    assert_eq!(reveal_args(&here), [PathBuf::from("-R"), here.clone()]);
    assert_eq!(reveal_args(&here.join("quary-no-such-file")), [here]);
}

#[test]
fn only_a_panic_message_from_the_source_is_repeated() {
    type Caught = (String, Option<&'static str>);
    let seen: Arc<Mutex<Vec<Caught>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        if let Ok(mut seen) = sink.lock() {
            seen.push((thread, panic::fixed_message(info)));
        }
    }));
    let row = String::from("Ada");
    let run = |name: &str, body: Box<dyn FnOnce() + Send>| {
        let thread = std::thread::Builder::new().name(name.to_owned()).spawn(body);
        assert!(thread.expect("a thread starts").join().is_err());
    };
    run("quary-fixed", Box::new(|| panic!("fixed words")));
    run("quary-value", Box::new(move || panic!("bad value {row}")));
    std::panic::set_hook(previous);
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    let of = |name: &str| {
        seen.iter()
            .find(|(thread, _)| thread == name)
            .map(|(_, message)| *message)
    };
    assert_eq!(of("quary-fixed"), Some(Some("fixed words")));
    assert_eq!(of("quary-value"), Some(None));
}

#[test]
fn a_connection_that_may_not_have_ended_is_logged() {
    disconnected(Disconnected::Ended);
    assert_eq!(noted(), "");
    disconnected(Disconnected::Unconfirmed);
    assert!(noted().contains("A connection may not have ended"), "{}", noted());
}
