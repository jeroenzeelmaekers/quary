//! A workspace's connection: opening it with Cancel, saying why it failed, coming back after a
//! drop, and connecting again with other settings while the tabs keep what they hold.

mod commands;
mod machine;
pub mod scenes;
mod view;

use std::sync::Arc;

use quary_core::connection::ConnectionConfig;
use quary_core::driver::{ServerInfo, Transaction};
use quary_core::error::DbError;
use quary_core::object::DbObject;
use quary_core::session::Health;
use rune::{LiveRegion, Tx};

use crate::query_tab::QueryTab;
use crate::session::Sessions;
use crate::source::Source;
use crate::table_tab::TableTab;

use super::{Tab, TabId, TabKind, Tunnel, Workspace};

pub use commands::{COMMANDS, missing};
pub use machine::Conn;
#[cfg(test)]
pub(super) use machine::Stage;
pub use view::connection_key;
pub(super) use view::{banner, page};

use machine::{Effect, Event, step};

/// How a workspace that is down connects again.
pub enum Again {
    /// With the sessions it has: one that is still open keeps its transaction.
    Retry,
    /// With new sessions to this source, which ends the ones before.
    With(Box<Source>),
}

/// Makes `change`, and says so when it brought a dropped connection back: the banner that told
/// of the drop only goes away.
pub fn announce_return(w: &mut Workspace, tx: &mut Tx, change: impl FnOnce(&mut Workspace, &mut Tx)) {
    let was_gone = matches!(w.conn, Conn::Reconnecting { .. } | Conn::Lost { .. });
    change(w, tx);
    if was_gone && w.conn.is_ready() {
        tx.announce(format!("Connected to {} again.", w.source.name), LiveRegion::Polite);
    }
}

impl Workspace {
    /// Opens new sessions for the source, closing any before them with the transactions they hold,
    /// and lists the tables. Runs after the first frame, when there are none: a command that
    /// connects again has to ask first, as closing the window does.
    pub fn connect(&mut self) {
        self.connect_to(self.source.clone());
    }

    fn connect_to(&mut self, source: Source) {
        self.replace_sessions(source);
        self.server = None;
        self.catalog.refresh();
        self.sidebar.rebuild(&self.catalog);
        let tunnel = self.source.has_tunnel();
        self.connection(Event::Connect { tunnel });
        self.drain();
    }

    /// The one way an open window connects again: Retry and Edit Connection.
    pub fn connect_again(&mut self, how: Again) {
        match how {
            Again::Retry => {
                let tunnel = self.source.has_tunnel();
                self.connection(Event::Retry { tunnel });
                self.look_at_transactions();
                self.drain();
            }
            Again::With(source) => self.connect_to(*source),
        }
    }

    /// Stops opening the workspace: its sessions end, and its tunnel with them.
    pub fn cancel_connecting(&mut self) {
        self.connection(Event::Cancel);
        self.drain();
    }

    /// What ending every session would take from the user, and how to go on: a transaction, a commit
    /// of edits, or a query running on a connection that still works. One that waits for a connection runs
    /// nowhere yet.
    pub fn in_use(&self) -> Option<&'static str> {
        let holds = |tab: &Tab| {
            tab.as_query()
                .is_some_and(|query| query.transaction != Transaction::Idle)
        };
        let runs = |tab: &Tab| tab.as_query().is_some_and(QueryTab::is_running) && self.sessions.is_open(tab.id);
        if self.tabs.iter().any(holds) {
            return Some("A tab holds a transaction open: commit it or roll it back first.");
        }
        if self.sql_file.is_running() {
            return Some("A SQL file is still running: wait for it or stop it first.");
        }
        let commits = |tab: &Tab| tab.as_table().is_some_and(TableTab::is_committing) && self.sessions.is_open(tab.id);
        if self.tabs.iter().any(commits) {
            return Some("A tab is still committing its edits: wait for it or stop it first.");
        }
        self.tabs
            .iter()
            .any(runs)
            .then_some("A tab is still running a query: wait for it or stop it first.")
    }

    /// Why the window cannot connect as `config` says: a tab has edits, staged or still being typed,
    /// that were made on another server or database, and would be committed there.
    pub fn edits_elsewhere(&self, config: &ConnectionConfig) -> Option<String> {
        let is_edited = |tab: &Tab| tab.as_table().is_some_and(TableTab::holds_edits);
        let own = self.source.saved_config();
        if own.is_some_and(|own| own.same_database(config)) || !self.tabs.iter().any(is_edited) {
            return None;
        }
        let place = match (self.database(), &self.source.server) {
            (Some(database), Some(server)) => format!("{database} on {server}"),
            (None, Some(server)) => server.clone(),
            (_, None) => self.source.name.clone(),
        };
        Some(format!(
            "This window has edits made on {place}. Commit or discard them first, or open the connection in a new \
             window."
        ))
    }

    /// Whether `source` may take the place of the workspace's own under its open tabs.
    pub fn takes(&self, source: &Source) -> bool {
        let keeps_edits = source
            .saved_config()
            .is_none_or(|config| self.edits_elsewhere(config).is_none());
        !self.conn.is_ready()
            && self.in_use().is_none()
            && self.source.driver.kind() == source.driver.kind()
            && keeps_edits
    }

    pub(super) fn opened(&mut self, result: Result<(ServerInfo, Vec<DbObject>), DbError>) {
        let result = result.map(|(info, tables)| {
            self.tables = tables;
            let database = info.database.clone();
            self.server = Some(info);
            let dialect = self.dialect();
            for table in self.tabs.iter_mut().filter_map(Tab::as_table_mut) {
                table.speak(dialect);
            }
            database
        });
        self.connection(Event::Opened(result));
    }

    pub(super) fn tunnel_opened(&mut self) {
        self.connection(Event::TunnelOpened);
    }

    /// A drop in one session says that the others may be gone too, with the transactions they
    /// held, so those are looked at.
    pub(super) fn health(&mut self, health: Health) {
        let dropped = matches!(health, Health::Reconnecting | Health::Lost(_));
        self.connection(Event::Health(health));
        if dropped {
            self.look_at_transactions();
        }
    }

    fn look_at_transactions(&mut self) {
        let held = |tab: &Tab| {
            let query = tab.as_query()?;
            (query.transaction != Transaction::Idle && !query.is_running()).then_some(tab.id)
        };
        let holding: Vec<TabId> = self.tabs.iter().filter_map(held).collect();
        for tab in holding {
            self.sessions.check_transaction(tab);
        }
    }

    fn connection(&mut self, event: Event) {
        for effect in step(&mut self.conn, event) {
            match effect {
                Effect::Open => {
                    if let Err(err) = self.sessions.open() {
                        let error = DbError::new(format!("could not start a worker thread: {err}"));
                        self.connection(Event::Opened(Err(error)));
                    }
                }
                Effect::Close => {
                    self.replace_sessions(self.source.renewed());
                }
                Effect::Reload => {
                    self.catalog.set_has_schemas(self.capabilities().schemas);
                    self.refresh_catalog();
                }
                Effect::Resume => {
                    self.reconnected();
                }
                Effect::Hurry => self.sessions.hurry(),
            }
        }
    }

    /// Ends every session with the work on it, which none of them can report any more, and goes on
    /// with new ones to `source`. The tunnel of another source stays open until the server was asked
    /// to end what ran through it.
    fn replace_sessions(&mut self, source: Source) {
        self.end_runs();
        if !self.source.shares_tunnel(&source) {
            self.tunnel = Arc::new(Tunnel(source.clone()));
        }
        self.source = source;
        for tab in &mut self.tabs {
            match &mut tab.kind {
                TabKind::Query(query) => query.let_go(),
                TabKind::Table(table) => {
                    table.let_commit_go();
                    table.disconnected();
                }
            }
        }
        self.sessions = Sessions::replacing(&self.sessions, self.source.clone(), self.handle.clone(), self.id);
    }
}

#[cfg(test)]
mod tests;
