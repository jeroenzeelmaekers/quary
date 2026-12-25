use quary_core::connection::{ConnectionConfig, DriverKind, SshSettings};
use quary_core::schema::Load;
use quary_core::split::RunScope;
use rune::{Key, KeyEvent, Mods, TextEdit};

use super::machine::Stage;
use super::*;
use crate::commands::{invoke, is_enabled};
use crate::session::restarting::Server;
use crate::state::AppState;
use crate::windows;
use crate::workspace::WorkspaceId;

use super::commands::{CANCEL, EDIT, RETRY};

fn open(server: &Server) -> Workspace {
    let mut w = Workspace::new(WorkspaceId(0), server.source(), None);
    w.connect();
    w
}

fn run(w: &mut Workspace, sql: &str) {
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new(sql);
    }
    w.run_active(RunScope::All);
}

fn sql(w: &Workspace) -> Option<&str> {
    w.active_query().map(|q| q.sql.text.as_str())
}

fn shop() -> Conn {
    Conn::Ready("shop".into())
}

#[test]
fn a_schema_list_that_fails_is_read_once_until_it_is_refreshed() {
    let server = Server::default();
    server.refuse_schemas(true);
    let mut w = open(&server);
    assert_eq!(w.conn, shop());
    assert_eq!(server.schema_reads(), 1);
    assert!(matches!(w.catalog.schemas(), Some(Load::Failed(_))));
    w.sync_sidebar();
    assert_eq!(server.schema_reads(), 1);
    server.refuse_schemas(false);
    w.refresh_catalog();
    assert_eq!(server.schema_reads(), 2);
    assert!(matches!(w.catalog.schemas(), Some(Load::Loaded(_))));
}

#[test]
fn a_window_that_could_not_open_says_why_and_retry_opens_it() {
    let server = Server::default();
    server.refuse(true);
    let mut w = open(&server);
    assert_eq!(w.conn, Conn::Failed(DbError::new("connection refused")));
    w.connect_again(Again::Retry);
    assert_eq!(w.conn, Conn::Failed(DbError::new("connection refused")));
    server.refuse(false);
    w.connect_again(Again::Retry);
    assert_eq!(w.conn, shop());
}

#[test]
fn a_restart_under_an_open_window_recovers_with_the_next_run() {
    let server = Server::default();
    let mut w = open(&server);
    run(&mut w, "SELECT 1");
    server.restart();
    run(&mut w, "SELECT 2");
    assert_eq!(w.conn, shop());
    assert_eq!(server.ran(), ["SELECT 1", "SELECT 2 (read-only)"]);
    assert_eq!(sql(&w), Some("SELECT 2"));
}

#[test]
fn a_lost_connection_keeps_the_tabs_and_reconnects_when_asked() {
    let server = Server::default();
    let mut w = open(&server);
    run(&mut w, "SELECT 1");
    let tabs = w.tabs.len();
    w.health(Health::Lost(DbError::new("connection refused")));
    assert!(matches!(w.conn, Conn::Lost { .. }));
    w.connect_again(Again::Retry);
    assert_eq!(w.conn, shop());
    assert_eq!((w.tabs.len(), sql(&w)), (tabs, Some("SELECT 1")));
    assert_eq!(server.connects(), 2, "the sessions that still work are kept");
}

#[test]
fn another_source_takes_over_under_the_tabs_unless_a_transaction_is_open() {
    let (first, second) = (Server::default(), Server::default());
    let mut w = open(&first);
    run(&mut w, "BEGIN");
    assert!(!w.takes(&second.source()), "an open window keeps its connection");
    w.health(Health::Lost(DbError::new("connection refused")));
    assert!(w.in_use().is_some() && !w.takes(&second.source()));
    first.restart();
    w.health(Health::Lost(DbError::new("connection refused")));
    w.drain();
    let label = w.active_query().and_then(QueryTab::transaction_label);
    assert_eq!(label, Some("Transaction lost with its connection"));
    assert!(w.takes(&second.source()));
    w.connect_again(Again::With(Box::new(second.source())));
    assert_eq!((w.conn.clone(), sql(&w)), (shop(), Some("BEGIN")));
    assert_eq!(second.connects(), 1);
    run(&mut w, "SELECT 1");
    assert!(status(&w).contains("not run"), "{}", status(&w));
    run(&mut w, "SELECT 1");
    assert_eq!(second.ran(), ["SELECT 1"]);
}

fn status(w: &Workspace) -> String {
    w.active_query().map(QueryTab::status_line).unwrap_or_default()
}

#[test]
fn a_window_whose_server_stays_away_for_a_while_keeps_its_tabs_and_runs_a_change_once() {
    let server = Server::default();
    let mut w = open(&server);
    let first = w.active_tab.expect("a workspace opens with a tab");
    run(&mut w, "SELECT 1");
    let second = w.open_query_tab();
    run(&mut w, "SELECT 2");

    server.restart();
    server.refuse_next(2);
    run(&mut w, "SELECT 3");
    assert_eq!((w.conn.clone(), server.refusals()), (shop(), 2));
    assert_eq!(server.ran().last().map(String::as_str), Some("SELECT 3 (read-only)"));

    let changes = |server: &Server| server.ran().iter().filter(|sql| sql.starts_with("INSERT")).count();
    w.select(first);
    run(&mut w, "INSERT INTO orders VALUES (1)");
    assert!(status(&w).contains("not run"), "{}", status(&w));
    assert_eq!((w.conn.clone(), changes(&server)), (shop(), 0));
    run(&mut w, "INSERT INTO orders VALUES (1)");
    assert_eq!((w.conn.clone(), changes(&server)), (shop(), 1));
    assert_eq!(w.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [first, second]);
    assert_eq!(sql(&w), Some("INSERT INTO orders VALUES (1)"));
}

#[test]
fn a_restart_ends_another_tabs_transaction_and_the_tab_says_so() {
    let server = Server::default();
    let mut w = open(&server);
    let first = w.active_tab.expect("a workspace opens with a tab");
    run(&mut w, "BEGIN");
    w.open_query_tab();
    run(&mut w, "SELECT 1");
    server.restart();
    run(&mut w, "SELECT 1");
    w.select(first);
    let label = w.active_query().and_then(QueryTab::transaction_label);
    assert_eq!(label, Some("Transaction lost with its connection"));
    run(&mut w, "COMMIT");
    assert!(status(&w).contains("not run"), "{}", status(&w));
    assert!(!server.ran().contains(&"COMMIT".to_owned()));
}

#[test]
fn a_window_keeps_its_sessions_while_a_query_runs_on_one() {
    let server = Server::default();
    let mut w = open(&server);
    run(&mut w, "SELECT 1");
    let id = w.active_tab.expect("a workspace opens with a tab");
    if let Some(q) = w.active_query_mut() {
        q.start(id, RunScope::All, quary_core::split::Flavor::Postgres);
    }
    w.health(Health::Reconnecting);
    assert!(w.in_use().is_some_and(|why| why.contains("running")));
    assert!(!w.takes(&server.source()));
    w.close_tab(id);
    assert!(w.in_use().is_none() && w.takes(&server.source()));
}

#[test]
fn cancelling_a_reconnect_ends_the_sessions_and_a_retry_opens_new_ones() {
    let server = Server::default();
    let mut w = open(&server);
    let before = w.sessions.generation();
    w.health(Health::Reconnecting);
    w.cancel_connecting();
    assert!(matches!(w.conn, Conn::Lost { .. }));
    assert_ne!(w.sessions.generation(), before);
    w.connect_again(Again::Retry);
    assert_eq!(w.conn, shop());
}

#[test]
fn what_the_sidebar_could_not_read_is_read_again_once_the_connection_is_back() {
    let server = Server::default();
    server.refuse_schemas(true);
    let mut w = open(&server);
    assert!(matches!(w.catalog.schemas(), Some(Load::Failed(_))));
    server.refuse_schemas(false);
    w.health(Health::Reconnecting);
    w.health(Health::Connected);
    assert!(matches!(w.catalog.schemas(), Some(Load::Loaded(_))));
}

#[test]
fn cancelling_ends_a_run_and_leaves_the_window_to_be_tried_again() {
    let server = Server::default();
    let mut w = Workspace::new(WorkspaceId(0), server.source(), None);
    let id = w.active_tab.expect("a workspace opens with a tab");
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT 1");
        q.start(id, RunScope::All, quary_core::split::Flavor::Postgres);
    }
    let before = w.sessions.generation();
    w.cancel_connecting();
    assert_eq!(w.conn, Conn::Cancelled);
    assert_ne!(w.sessions.generation(), before);
    assert!(w.active_query().is_some_and(|q| !q.is_running()));
    assert_eq!(server.connects(), 0);
    w.connect_again(Again::Retry);
    assert_eq!(w.conn, shop());
}

#[test]
fn a_window_behind_a_tunnel_starts_with_the_tunnel() {
    let mut config = ConnectionConfig::new("Bastion", DriverKind::Postgres);
    config.host = "localhost".into();
    config.ssh = Some(SshSettings {
        host: "bastion.example.com".into(),
        ..SshSettings::default()
    });
    let source = Source::saved(&config, None).expect("postgres has a driver");
    let mut w = Workspace::new(WorkspaceId(0), source, None);
    assert_eq!(w.conn, Conn::Connecting(Stage::Tunnel));
    w.tunnel_opened();
    assert_eq!(w.conn, Conn::Connecting(Stage::Server));
}

#[test]
fn the_commands_follow_the_connection() {
    let server = Server::default();
    server.refuse(true);
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, server.source());
    assert!(is_enabled(&s, RETRY) && !is_enabled(&s, CANCEL));
    if let Some(w) = s.current_mut() {
        w.conn = Conn::Reconnecting {
            database: "shop".into(),
        };
    }
    assert!(is_enabled(&s, RETRY) && is_enabled(&s, CANCEL));
    if let Some(w) = s.current_mut() {
        w.conn = Conn::Failed(DbError::new("connection refused"));
    }
    assert!(!is_enabled(&s, EDIT));
    assert!(missing(&s, EDIT).is_some_and(|why| why.contains("saved connection")));
    server.refuse(false);
    assert!(invoke(&mut s, RETRY, &mut rune::Tx::default()));
    assert!(s.current().is_some_and(|w| w.conn == shop()));
    assert!(!is_enabled(&s, RETRY));
}

/// The keys and texts of the window that shows a workspace `scene` has set up.
fn drawn(scene: fn(&mut Workspace), typed: &str) -> (Vec<String>, Vec<String>) {
    let mut s = AppState::new(None);
    let id = s.open(Server::default().source());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    if let Some(w) = s.workspace_mut(id) {
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new(typed);
        }
        scene(w);
    }
    let mut rt = rune::Runtime::new(s, crate::view::view, (900.0, 700.0), rune::Env::new(false, 2.0));
    rt.frame(0.0);
    let elements = rt.elements();
    let keys = elements.iter().filter_map(|e| e.key.clone()).collect();
    (keys, elements.into_iter().filter_map(|e| e.text).collect())
}

#[test]
fn a_failure_fills_an_empty_window_and_is_a_banner_over_a_written_query() {
    let has = |list: &[String], what: &str| list.iter().any(|item| item.contains(what));
    let (keys, texts) = drawn(scenes::failed, "");
    assert!(has(&keys, "connection-page") && !has(&keys, "connection-banner"));
    assert!(has(&keys, RETRY) && has(&keys, EDIT) && !has(&keys, CANCEL));
    assert!(has(&texts, "Connection refused") && has(&texts, "Check that the server is running"));

    let (keys, texts) = drawn(scenes::failed, "SELECT 1");
    assert!(has(&keys, "connection-banner") && !has(&keys, "connection-page"));
    assert!(has(&keys, RETRY) && has(&keys, "sql"));
    assert!(has(&texts, "Connection refused"));

    let (keys, texts) = drawn(scenes::tunnel, "");
    assert!(has(&keys, CANCEL) && !has(&keys, RETRY));
    assert!(has(&keys, EDIT) && has(&texts, "Starting the SSH tunnel"));
}

#[test]
fn an_editor_that_was_typed_in_and_cleared_stays_on_screen() {
    let typed_and_cleared = |w: &mut Workspace| {
        scenes::failed(w);
        if let Some(q) = w.active_query_mut() {
            q.sql.replace_text_recorded("SELECT 1");
            q.sql.replace_text_recorded("");
        }
    };
    let (keys, _) = drawn(typed_and_cleared, "");
    let has = |key: &str| keys.iter().any(|k| k.contains(key));
    assert!(has("connection-banner") && has("sql") && !has("connection-page"));
}

#[test]
fn return_retries_from_the_page_and_escape_cancels() {
    let press = |s: &mut AppState, key: Key| {
        let plain = KeyEvent {
            key,
            mods: Mods::default(),
        };
        crate::commands::on_key(s, &plain, &mut Tx::default())
    };
    let server = Server::default();
    server.refuse(true);
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, server.source());
    assert!(!press(&mut s, Key::Escape), "nothing is being opened");
    server.refuse(false);
    assert!(press(&mut s, Key::Enter));
    assert!(s.current().is_some_and(|w| w.conn == shop()));
    assert!(!press(&mut s, Key::Enter), "an open window has no page");

    if let Some(w) = s.current_mut() {
        w.conn = Conn::Connecting(Stage::Server);
    }
    assert!(press(&mut s, Key::Escape));
    assert!(s.current().is_some_and(|w| w.conn == Conn::Cancelled));
}

#[test]
fn a_connection_that_comes_back_is_announced_once() {
    let mut w = open(&Server::default());
    let mut tx = Tx::default();
    for health in [Health::Reconnecting, Health::Connected, Health::Connected] {
        announce_return(&mut w, &mut tx, |w, _| w.health(health));
    }
    assert_eq!(tx.requested().announcements().count(), 1);
}

/// The whole window against a real server that restarts. Ignored by default, and it runs only
/// where this crate builds: `scripts/check integration` on a Mac.
#[test]
#[ignore = "needs a Postgres server it may stop"]
fn a_window_recovers_when_postgres_restarts_under_it() {
    let Some(server) = quary_testkit::restart::pg_restart() else {
        return;
    };
    let mut w = Workspace::new(WorkspaceId(0), Source::postgres(server.url.clone()), None);
    w.connect();
    assert_eq!(w.conn, Conn::Ready("quary".into()));
    let first = w.active_tab.expect("a workspace opens with a tab");
    run(&mut w, "CREATE TABLE IF NOT EXISTS restarts (n int)");
    run(&mut w, "TRUNCATE restarts");
    let second = w.open_query_tab();
    run(&mut w, "SELECT 'kept'");

    server.stop();
    run(&mut w, "SELECT 'back'");
    assert_eq!(w.conn, Conn::Ready("quary".into()));
    let shown = w.active_query().and_then(|q| q.grid()).map(|g| g.len());
    assert_eq!(shown, Some(1));
    w.select(first);
    run(&mut w, "INSERT INTO restarts VALUES (1)");
    assert_eq!(w.conn, Conn::Ready("quary".into()));
    assert!(status(&w).contains("not run"), "{}", status(&w));
    run(&mut w, "INSERT INTO restarts VALUES (1)");
    let mut session = server.connect();
    assert_eq!(
        quary_testkit::scalar(&mut *session, "SELECT count(*) FROM restarts").as_deref(),
        Some("1"),
        "the insert ran once, when it was asked for again"
    );
    assert_eq!(w.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [first, second]);
}
