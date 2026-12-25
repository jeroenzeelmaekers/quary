//! What the focused window's connection can be asked to do while it is not open.

use rune::Tx;

use crate::commands::Command;
use crate::state::AppState;
use crate::{connection_form, welcome, windows};

use super::{Again, Conn, Workspace};

pub const RETRY: &str = "connection.retry";
pub const CANCEL: &str = "connection.cancel";
pub const EDIT: &str = "connection.edit";

const CATEGORY: &str = "Connection";

pub const COMMANDS: &[Command] = &[
    Command {
        id: RETRY,
        title: "Retry Connection",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| {
            s.current()
                .is_some_and(|w| w.conn.is_down() || matches!(w.conn, Conn::Reconnecting { .. }))
        },
        run: |s, _| retry(s),
    },
    Command {
        id: CANCEL,
        title: "Cancel Connecting",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| s.current().is_some_and(|w| is_waiting(w) && w.in_use().is_none()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.cancel_connecting();
            }
        },
    },
    Command {
        id: EDIT,
        title: "Edit This Window's Connection…",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| s.current().is_some_and(|w| !w.conn.is_ready()) && cannot_edit(s).is_none(),
        run: edit,
    },
];

/// Whether the window waits for a connection by itself, which Cancel ends.
fn is_waiting(w: &Workspace) -> bool {
    matches!(w.conn, Conn::Connecting(_) | Conn::Reconnecting { .. })
}

/// Connects again; without a password only because the Keychain refused it, it is read again, unless
/// the saved connection goes elsewhere by now than the window's edits.
fn retry(s: &mut AppState) {
    let unread = s
        .current()
        .filter(|w| w.source.password_unread().is_some() && w.in_use().is_none())
        .and_then(|w| {
            let config = s.welcome.store()?.connection(w.source.saved_id()?)?;
            w.edits_elsewhere(config).is_none().then(|| (w.id, config.id.clone()))
        });
    if let Some((window, id)) = unread {
        welcome::reconnect(s, &id, window, false);
    } else if let Some(w) = s.current_mut() {
        w.connect_again(Again::Retry);
    }
}

/// Opens the form on the window's connection, which connects the window again once it is saved.
fn edit(s: &mut AppState, tx: &mut Tx) {
    let Some(w) = s.current() else { return };
    let (workspace, Some(saved)) = (w.id, w.source.saved_id().cloned()) else {
        return;
    };
    windows::show_welcome(s, tx);
    connection_form::open_for(s, &saved, workspace);
}

fn cannot_edit(s: &AppState) -> Option<String> {
    let w = s.current()?;
    let Some(saved) = w.source.saved_id() else {
        return Some("This window was not opened from a saved connection.".to_owned());
    };
    if s.welcome.store().is_some_and(|store| store.connection(saved).is_none()) {
        return Some("This connection is no longer saved.".to_owned());
    }
    if s.welcome.form.is_some() {
        return Some("Finish the connection open in the welcome window first.".to_owned());
    }
    w.in_use().map(str::to_owned)
}

/// Why the window's connection cannot be edited or cancelled now.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    match id {
        EDIT => cannot_edit(s),
        CANCEL => s.current().and_then(Workspace::in_use).map(str::to_owned),
        _ => None,
    }
}
