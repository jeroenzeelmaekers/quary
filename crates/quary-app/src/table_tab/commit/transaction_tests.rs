//! A commit of edits leaves no transaction on the session its tab reads pages with, nor on the server
//! once the tab is closed.

use std::sync::Arc;
use std::time::Duration;

use quary_core::object::{ObjectKind, ObjectRef};

use crate::session::fake::{Fault, Server, items};
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::edit::tests::{at, edit};
use crate::workspace::disconnect_tests::on_a_worker;
use crate::workspace::{TabId, Workspace};

fn open_items(w: &mut Workspace, server: &Arc<Server>) {
    server.state().structure = Some(items());
    w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("public"), "items"));
}

fn edit_name(w: &mut Workspace) -> TabId {
    edit(w.active_table_mut().expect("a table is shown"), at(0, 1), "grace");
    w.active_tab.expect("a tab is active")
}

/// A table on `server` in the tab returned, with the name of its first row edited.
fn edited(s: &mut AppState, server: &Arc<Server>) -> TabId {
    let id = s.open(server.source());
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    open_items(w, server);
    edit_name(w)
}

fn table(w: &Workspace) -> &TableTab {
    w.active_table().expect("a table is shown")
}

#[test]
fn a_commit_that_fails_leaves_the_next_page_a_session_without_a_transaction() {
    for (statement, fault, keeps_transactions, replaced, says) in [
        ("UPDATE", Fault::Refused, false, 0, "Nothing was committed. id 1"),
        ("UPDATE", Fault::Refused, true, 1, "Nothing was committed. id 1"),
        ("UPDATE", Fault::Closed, false, 1, "Nothing was committed. id 1"),
        ("UPDATE", Fault::Panic, false, 1, "Quary failed before"),
        ("COMMIT", Fault::Unanswered, false, 1, "The connection dropped before"),
        ("COMMIT", Fault::Idle, false, 1, "The connection dropped before"),
        ("COMMIT", Fault::Closed, false, 1, "The connection dropped before"),
    ] {
        let case = format!("{statement} {fault:?} {keeps_transactions}");
        let server = Arc::new(Server::default());
        let mut s = AppState::new(None);
        let tab = edited(&mut s, &server);
        let w = s.workspaces.first_mut().expect("the workspace is open");
        let before = server.state().connects;
        server.state().fault = Some((statement, fault));
        server.state().keeps_transactions = keeps_transactions;
        assert!(w.request_commit(tab).is_ok(), "{case}");
        assert!(!table(w).is_committing(), "{case}");
        let line = table(w).commit_line().unwrap_or_default();
        assert!(line.starts_with(says), "{case}: {line}");

        w.table_do(tab, TableTab::next);
        assert_eq!(server.state().connects - before, replaced, "{case}");
        assert_eq!(table(w).error(), None, "{case}");
        assert_ne!(table(w).grid.value(0, 0), Some("1"), "{case}");
        w.table_do(tab, TableTab::previous);
        assert_eq!(table(w).grid.value(0, 0), Some("1"), "{case}");
        assert!(table(w).changed(0, 1).is_some(), "{case}");
        assert_eq!(table(w).edited_rows(), 1, "{case}");
        assert!(server.state().saved.is_empty(), "{case}");

        server.state().fault = None;
        server.state().keeps_transactions = false;
        let is_known = statement == "UPDATE" && fault != Fault::Panic;
        assert_eq!(w.request_commit(tab).is_ok(), is_known, "{case}");
        assert_eq!(server.state().saved.len(), usize::from(is_known), "{case}");
    }
}

#[test]
fn comparing_after_a_lost_commit_lets_it_be_sent_once_more() {
    let server = Arc::new(Server::default());
    let mut s = AppState::new(None);
    let tab = edited(&mut s, &server);
    let w = s.workspaces.first_mut().expect("the workspace is open");
    server.state().fault = Some(("COMMIT", Fault::Closed));
    assert!(w.request_commit(tab).is_ok());
    assert_eq!(table(w).state_word(), "not confirmed");
    server.state().fault = None;
    w.table_do(tab, |table, tab| {
        table.compare(tab).expect("the rows can be asked about")
    });
    assert_eq!(table(w).state_word(), "not committed");
    assert!(w.request_commit(tab).is_ok());
    assert_eq!((table(w).edited_rows(), server.state().saved.len()), (0, 1));
}

#[test]
fn an_edit_is_kept_over_the_name_someone_else_gave_the_row() {
    let server = Arc::new(Server::default());
    let mut s = AppState::new(None);
    let tab = edited(&mut s, &server);
    let w = s.workspaces.first_mut().expect("the workspace is open");
    server.state().fault = Some(("UPDATE", Fault::Missed));
    server.state().renamed = Some("alan");
    assert!(w.request_commit(tab).is_ok());
    assert_eq!(table(w).clash_lines(), ["name: was 1, theirs alan, mine grace"]);
    server.state().fault = None;
    w.table_do(tab, TableTab::keep_mine);
    assert_eq!(table(w).grid.value(0, 1), Some("alan"));
    assert!(server.state().saved.is_empty(), "nothing is sent by itself");
    assert!(w.request_commit(tab).is_ok());
    let saved = server.state().saved.join("\n");
    assert!(saved.contains("'grace'") && saved.contains("'alan'"), "{saved}");
}

#[test]
fn closing_a_tab_during_its_commit_ends_the_connection_and_its_locks() {
    let server = Arc::new(Server::default());
    let mut s = AppState::new(None);
    let id = s.open(server.source());
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    let reports = on_a_worker(w, &server);
    open_items(w, &server);
    while w.active_table().is_none_or(TableTab::is_loading) {
        w.receive(
            reports
                .recv_timeout(Duration::from_secs(5))
                .expect("the worker answers"),
        );
    }
    let tab = edit_name(w);
    server.state().fault = Some(("UPDATE", Fault::Held));
    assert!(w.request_commit(tab).is_ok());
    server.until_waiting();
    w.table_do(tab, TableTab::refresh);
    w.close_tab(tab);
    assert_eq!(server.state().disconnects, 1, "also with a page asked for after it");
    assert!(server.state().saved.is_empty());
}
