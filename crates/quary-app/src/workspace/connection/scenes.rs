//! A window's connection in each state that is not open, for the headless scenes.

use quary_core::error::DbError;
use rune::TextEdit;

use super::Conn;
use super::machine::Stage;
use crate::workspace::Workspace;

fn refused() -> DbError {
    DbError {
        hint: Some("Check that the server is running, and its host and port.".to_owned()),
        ..DbError::new("error connecting to server: Connection refused (os error 61)")
    }
}

pub fn tunnel(w: &mut Workspace) {
    w.conn = Conn::Connecting(Stage::Tunnel);
}

pub fn schema(w: &mut Workspace) {
    w.conn = Conn::Connecting(Stage::Schema);
}

pub fn failed(w: &mut Workspace) {
    w.conn = Conn::Failed(refused());
}

pub fn cancelled(w: &mut Workspace) {
    w.conn = Conn::Cancelled;
}

/// A window that never connected, whose tab already holds a query.
pub fn failed_with_query(w: &mut Workspace) {
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT * FROM orders");
    }
    failed(w);
}

pub fn reconnecting(w: &mut Workspace) {
    if let Some(database) = w.conn.database().map(str::to_owned) {
        w.conn = Conn::Reconnecting { database };
    }
}

pub fn lost(w: &mut Workspace) {
    if let Some(database) = w.conn.database().map(str::to_owned) {
        w.conn = Conn::Lost {
            database,
            error: refused(),
        };
    }
}
