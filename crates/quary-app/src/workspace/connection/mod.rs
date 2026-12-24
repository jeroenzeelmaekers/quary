//! A workspace's connection: opening it with Cancel, saying why it failed, coming back after a
//! drop, and connecting again with other settings while the tabs keep what they hold.

mod commands;
mod machine;
pub mod scenes;
mod view;

use quary_core::driver::{ServerInfo, Transaction};
use quary_core::error::DbError;
use quary_core::object::DbObject;
use quary_core::session::Health;

use crate::session::Sessions;
use crate::source::Source;

use super::{Tab, TabKind, Workspace};

pub use commands::{COMMANDS, missing};
pub use machine::Conn;
#[cfg(test)]
pub(super) use machine::Stage;
pub(super) use view::{banner, page};

use machine::{Effect, Event, step};

/// How a workspace that is down connects again.
pub enum Again {
    /// With the sessions it has: one that is still open keeps its transaction.
    Retry,
    /// With new sessions to this source, which ends the ones before.
    With(Source),
}

impl Workspace {
    /// Opens new sessions for the source, closing any before them, and lists the tables. Runs
    /// after the first frame.
    pub fn connect(&mut self) {
        self.replace_sessions();
        self.catalog.refresh();
        self.sidebar.rebuild(&self.catalog);
        let tunnel = self.source.has_tunnel();
        self.connection(Event::Connect { tunnel });
        self.drain();
    }

    /// The one way an open window connects again: Retry, Reconnect and Edit Connection.
    pub fn connect_again(&mut self, how: Again) {
        match how {
            Again::Retry => {
                let tunnel = self.source.has_tunnel();
                self.connection(Event::Retry { tunnel });
                self.drain();
            }
            Again::With(source) => {
                self.source.close();
                self.source = source;
                self.connect();
            }
        }
    }

    /// Stops opening the workspace: its sessions end, and its tunnel with them.
    pub fn cancel_connecting(&mut self) {
        self.connection(Event::Cancel);
        self.drain();
    }

    /// Whether a query tab's session holds a transaction that ending the session would roll back.
    pub fn has_transaction(&self) -> bool {
        let mut queries = self.tabs.iter().filter_map(Tab::as_query);
        queries.any(|query| query.transaction != Transaction::Idle)
    }

    /// Whether `source` may take the place of the workspace's own under its open tabs.
    pub fn takes(&self, source: &Source) -> bool {
        !self.conn.is_ready() && !self.has_transaction() && self.source.driver.kind() == source.driver.kind()
    }

    pub(super) fn opened(&mut self, result: Result<(ServerInfo, Vec<DbObject>), DbError>) {
        let result = result.map(|(info, tables)| {
            self.tables = tables;
            info.database
        });
        self.connection(Event::Opened(result));
    }

    pub(super) fn tunnel_opened(&mut self) {
        self.connection(Event::TunnelOpened);
    }

    pub(super) fn health(&mut self, health: Health) {
        self.connection(Event::Health(health));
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
                    self.source.close();
                    self.source = self.source.renewed();
                    self.replace_sessions();
                }
                Effect::Reload => {
                    self.catalog.set_has_schemas(self.capabilities().schemas);
                    self.refresh_catalog();
                }
                Effect::Resume => self.sync_sidebar(),
            }
        }
    }

    /// Ends every session with the work on it, which none of them can report any more.
    fn replace_sessions(&mut self) {
        for tab in &mut self.tabs {
            match &mut tab.kind {
                TabKind::Query(query) => query.cancel(),
                TabKind::Table(table) => table.disconnected(),
            }
        }
        self.sessions = Sessions::new(self.source.clone(), self.handle.clone(), self.id);
    }
}

#[cfg(test)]
mod tests;
