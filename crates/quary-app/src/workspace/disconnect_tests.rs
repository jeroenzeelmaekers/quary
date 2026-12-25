//! What a workspace does until a server has said that it ended a connection, and when it never does.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use quary_core::driver::{Disconnected, Transaction};
use quary_core::split::RunScope;
use rune::TextEdit;

use crate::session::fake::Server;
use crate::session::{Report, Sessions};

use super::{Tab, TabId, Workspace, WorkspaceId};

const SOON: Duration = Duration::from_secs(5);

/// A server that leaves every request to disconnect unanswered until the test answers it.
pub fn silent() -> Arc<Server> {
    let server = Arc::new(Server::default());
    server.state().holds_disconnects = true;
    server
}

fn run(w: &mut Workspace, sql: &str) {
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new(sql);
        q.mark_saved();
    }
    w.run_active(RunScope::All);
}

/// Leaves a statement waiting inside a transaction in the active tab of `w`, on a worker, and
/// returns what the workers report.
pub fn wait_in_transaction(w: &mut Workspace, server: &Arc<Server>) -> Receiver<Report> {
    let reports = on_a_worker(w, server);
    run(w, "BEGIN");
    while w.active().is_some_and(Tab::is_running) {
        w.receive(reports.recv_timeout(SOON).expect("the worker answers"));
    }
    assert_eq!(w.active_query().map(|q| q.transaction), Some(Transaction::Open));
    run(w, "WAIT");
    server.until_waiting();
    reports
}

/// As [`wait_in_transaction`], in one script that commits once the statement returns.
pub fn wait_before_commit(w: &mut Workspace, server: &Arc<Server>) -> Receiver<Report> {
    let reports = on_a_worker(w, server);
    run(w, "BEGIN;\nWAIT;\nCOMMIT;");
    server.until_waiting();
    while let Ok(report) = reports.try_recv() {
        w.receive(report);
    }
    assert!(w.active_query().is_some_and(|q| q.may_save() && !q.is_saving()));
    reports
}

/// Gives `w` sessions on workers, and returns what they report.
pub fn on_a_worker(w: &mut Workspace, server: &Arc<Server>) -> Receiver<Report> {
    let (tx, reports) = mpsc::channel();
    let tx = Mutex::new(tx);
    w.sessions = Sessions::with_workers(
        server.source(),
        Arc::new(move |report| {
            let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(report);
        }),
    );
    reports
}

fn waiting(server: &Arc<Server>) -> (Workspace, TabId, Receiver<Report>) {
    let mut w = Workspace::new(WorkspaceId(0), server.source(), None);
    let reports = wait_in_transaction(&mut w, server);
    let id = w.active_tab.expect("a workspace opens with a tab");
    (w, id, reports)
}

fn label(w: &Workspace) -> Option<&'static str> {
    w.active_query().and_then(|q| q.transaction_label())
}

#[test]
fn a_disconnected_tab_says_so_until_the_server_ended_its_connection() {
    for (what, shown) in [
        (Disconnected::Ended, None),
        (Disconnected::Unconfirmed, Some("Transaction may still be open")),
    ] {
        let server = silent();
        let (mut w, id, reports) = waiting(&server);
        w.disconnect(id);
        assert_eq!(label(&w), Some("Ending the connection…"));
        server.answer_disconnects(what);
        while let Ok(report) = reports.recv_timeout(Duration::from_millis(200)) {
            w.receive(report);
        }
        assert_eq!(label(&w), shown);
        let line = w.active_query().map(|q| q.status_line()).unwrap_or_default();
        assert_eq!(line.contains("did not confirm"), shown.is_some(), "{line}");
        w.sessions = Sessions::new(server.source(), None, w.id);
        run(&mut w, "SELECT 1");
        assert_eq!(label(&w), None, "the next run is on a connection of its own");
    }
}

#[test]
fn an_answer_for_a_connection_before_the_last_one_changes_nothing() {
    let server = silent();
    let (mut w, id, _reports) = waiting(&server);
    w.disconnect(id);
    let q = w.active_query_mut().expect("it is a query tab");
    assert!(!q.disconnected(u64::MAX, Disconnected::Unconfirmed));
    assert_eq!(q.transaction_label(), Some("Ending the connection…"));
}

#[test]
fn closing_ends_a_script_before_its_commit_is_sent() {
    let server = Arc::new(Server::default());
    let mut w = Workspace::new(WorkspaceId(0), server.source(), None);
    let reports = wait_before_commit(&mut w, &server);
    drop(w);
    while reports.recv().is_ok() {}
    let state = server.state();
    assert_eq!(state.disconnects, 1);
    assert_eq!(state.ran, ["BEGIN", "WAIT"]);
}

#[test]
fn what_waits_for_a_closed_window_is_held_until_its_server_answered() {
    let server = silent();
    let (w, _, _reports) = waiting(&server);
    let farewells = w.farewells.clone();
    let waiting = Arc::new(());
    farewells.hold(waiting.clone());
    assert_eq!(Arc::strong_count(&waiting), 1, "nothing was asked yet");
    let tunnel = Arc::downgrade(&w.tunnel);
    drop(w);
    farewells.hold(waiting.clone());
    assert_eq!(Arc::strong_count(&waiting), 2);
    assert!(tunnel.upgrade().is_some(), "the request goes through the tunnel");
    server.answer_disconnects(Disconnected::Unconfirmed);
    assert_eq!(Arc::strong_count(&waiting), 1);
    assert!(tunnel.upgrade().is_none());
}
