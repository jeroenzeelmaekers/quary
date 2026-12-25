//! The headless scenes of a workspace on the demo's data: the connections it is shown on, one of
//! them through a pooler, and closing with transactions open: the question for one tab and for a
//! window, the wait for its commits, a commit that did not go through, and a server that does not
//! answer a stop. The server's replies are generated here.

use std::time::Duration;

use quary_core::changes::ApplyError;
use quary_core::connection::Environment;
use quary_core::driver::{Disconnected, Event, Finish, ServerInfo, ServerProfile, Transaction};
use quary_core::error::DbError;
use quary_core::split::{Flavor, RunScope};
use rune::TextEdit;

use crate::session::RunUpdate;

use super::commits::Event as CommitEvent;
use super::confirm::told;
use super::{Tab, TabAt, TabId, Workspace};

const UPDATE: &str = "BEGIN;\nUPDATE orders SET status = 'packed' WHERE customer_id = 7;";
const SLOW: &str = "BEGIN;\nDELETE FROM order_lines WHERE order_id = 2;";

fn connected(w: &mut Workspace, name: &str, colour: &str, environment: Environment) {
    w.source.name = name.to_owned();
    w.source.colour = Some(colour.to_owned());
    w.source.environment = Some(environment);
    w.source.server = Some("db.example.com:5432".to_owned());
    w.server = Some(ServerInfo {
        database: "shop".to_owned(),
        version: "17.2".to_owned(),
        profile: None,
    });
}

pub fn local(w: &mut Workspace) {
    connected(w, "Local shop", "#30b0c7", Environment::Local);
}

pub fn production(w: &mut Workspace) {
    connected(w, "Shop production", "#ff3b30", Environment::Production);
}

/// A name and a database too long for the pill, on production.
pub fn long_name(w: &mut Workspace) {
    connected(
        w,
        "Shop production, read replica in the second region",
        "#ff3b30",
        Environment::Production,
    );
    if let Some(server) = &mut w.server {
        server.database = "shop_orders_archive_2026_q4".to_owned();
    }
}

/// [`long_name`] with the sidebar as wide as it goes.
pub fn wide_sidebar(w: &mut Workspace) {
    long_name(w);
    let widest = w.sidebar.pane.max_width();
    w.sidebar.pane.set_width(widest);
}

/// The production connection with the pill's popover open.
pub fn info(w: &mut Workspace) {
    production(w);
    w.info_open = true;
}

/// Opens a query tab whose run of `sql` left its transaction as `transaction`, or is still going.
fn holding(w: &mut Workspace, sql: &str, transaction: Transaction, running: bool) -> TabId {
    let id = w.open_query_tab();
    let Some(q) = w.active_query_mut() else { return id };
    q.sql = TextEdit::new(sql);
    q.mark_saved();
    let Some(job) = q.start(id, RunScope::All, Flavor::Postgres) else {
        return id;
    };
    let took = Duration::from_millis(2);
    let mut updates = vec![
        RunUpdate::Event(Event::Statement(0)),
        RunUpdate::Event(Event::Transaction(Transaction::Open)),
        RunUpdate::Event(Event::Finished(Finish::Changed(0, took))),
        RunUpdate::Event(Event::Statement(1)),
        RunUpdate::Event(Event::Transaction(transaction)),
    ];
    if !running {
        updates.push(RunUpdate::Event(match transaction {
            Transaction::Failed => Event::Failed(DbError::new("deadlock detected")),
            _ => Event::Finished(Finish::Changed(3, took)),
        }));
        updates.push(RunUpdate::Ended(Ok(())));
    }
    for update in updates {
        q.apply(job.job, update);
    }
    id
}

/// Closing a tab whose transaction is open offers to commit it.
pub fn close_transaction(w: &mut Workspace) {
    let id = holding(w, UPDATE, Transaction::Open, false);
    w.request_close(id);
}

/// Closing the window asks about an open, a failed and a running transaction and unsaved SQL.
pub fn close_transactions(w: &mut Workspace) {
    holding(w, UPDATE, Transaction::Open, false);
    holding(w, UPDATE, Transaction::Failed, false);
    holding(w, SLOW, Transaction::Open, true);
    w.open_query_tab();
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT status, count(*) FROM orders GROUP BY status");
    }
    w.request_close_window();
}

fn step(w: &mut Workspace, event: CommitEvent) {
    if let Some(asking) = &mut w.confirm {
        asking.step(event, 0);
    }
}

/// Two commits the window waits for before it closes.
fn waiting(w: &mut Workspace) -> [TabAt; 2] {
    let workspace = w.id;
    let tabs = [(); 2].map(|()| TabAt {
        workspace,
        tab: holding(w, UPDATE, Transaction::Open, false),
    });
    w.request_close_window();
    let named = tabs.iter().map(|at| {
        let title = w.tab(at.tab).map(|tab| tab.title.clone());
        (*at, title.unwrap_or_default())
    });
    let start = CommitEvent::Start {
        tabs: named.collect(),
        accepted: Vec::new(),
    };
    step(w, start);
    for at in tabs {
        if let Some(q) = w.tab_mut(at.tab).and_then(Tab::as_query_mut) {
            q.start_commit(at.tab);
        }
    }
    tabs
}

/// The server has confirmed one of two commits.
pub fn committing(w: &mut Workspace) {
    let [first, _] = waiting(w);
    step(
        w,
        CommitEvent::Answered {
            at: first,
            answer: Ok(()),
        },
    );
}

/// The server refused one of two commits, and the connection of the other dropped.
pub fn not_committed(w: &mut Workspace) {
    let [refused, lost] = waiting(w);
    let refusal = DbError::new("insert or update on table \"orders\" violates foreign key constraint");
    for (at, error) in [
        (refused, ApplyError::NotCommitted(Box::new(refusal))),
        (
            lost,
            ApplyError::Unconfirmed(Box::new(DbError::new("connection closed"))),
        ),
    ] {
        let answer = told(&Err(error));
        step(w, CommitEvent::Answered { at, answer });
    }
}

/// A connection through a pooler that gives each transaction another server session.
pub fn pooled(w: &mut Workspace) {
    let profile = ServerProfile {
        capabilities: w.capabilities(),
        dialect: w.dialect(),
        note: Some(quary_pg::POOLER_NOTE),
    };
    w.server.get_or_insert_default().profile = Some(profile);
}

/// Stop a second time, while the server has not answered the first.
pub fn disconnect(w: &mut Workspace) {
    holding(w, SLOW, Transaction::Open, true);
    w.cancel_active();
    w.cancel_active();
}

/// The server did not confirm that it ended the tab's connection.
pub fn unconfirmed(w: &mut Workspace) {
    holding(w, SLOW, Transaction::Open, true);
    if let Some(q) = w.active_query_mut() {
        let asked = q.disconnect();
        q.disconnected(asked, Disconnected::Unconfirmed);
    }
}
