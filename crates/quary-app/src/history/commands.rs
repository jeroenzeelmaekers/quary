//! What the history panel can be asked to do, by its keys, the menu bar, its buttons or a row's
//! context menu, in the window in front.

use rune::{PopupItem, PopupMenu, Tx};

use crate::commands::Command;
use crate::state::AppState;

use super::Panel;

pub const TOGGLE: &str = "history.toggle";
pub const INSERT: &str = "history.insert";
pub const OPEN: &str = "history.open";
pub const DELETE: &str = "history.delete";
pub const CLEAR: &str = "history.clear";
pub const RECORD: &str = "history.record";

pub const COMMANDS: &[Command] = &[
    Command {
        id: TOGGLE,
        title: "Toggle Query History",
        category: "View",
        default_keys: "mod+y",
        enabled: |s| s.current().is_some(),
        run: |s, tx| {
            if let Some(w) = s.current_mut() {
                w.toggle_history(tx);
            }
        },
    },
    Command {
        id: INSERT,
        title: "Insert from History",
        category: "Query",
        default_keys: "",
        enabled: has_current,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.insert_from_history();
            }
        },
    },
    Command {
        id: OPEN,
        title: "Open from History in New Tab",
        category: "Query",
        default_keys: "",
        enabled: has_current,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.open_from_history();
            }
        },
    },
    Command {
        id: DELETE,
        title: "Delete from History",
        category: "Query",
        default_keys: "",
        enabled: has_current,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.history.delete_current();
            }
        },
    },
    Command {
        id: CLEAR,
        title: "Clear History…",
        category: "Query",
        default_keys: "",
        enabled: |s| panel(s).is_some_and(|panel| !panel.clearing && !panel.journal.is_empty()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.history.clearing = true;
            }
        },
    },
    Command {
        id: RECORD,
        title: "Record History",
        category: "Query",
        default_keys: "",
        enabled: |s| s.current().is_some(),
        run: |s, _: &mut Tx| super::toggle_recording(s),
    },
];

/// What a row's context menu lists, in order; `None` is a separator.
const CONTEXT: [Option<&str>; 4] = [Some(INSERT), Some(OPEN), None, Some(DELETE)];

fn panel(s: &AppState) -> Option<&Panel> {
    Some(&s.current()?.history)
}

fn has_current(s: &AppState) -> bool {
    panel(s).is_some_and(|panel| panel.current().is_some())
}

/// The context menu of the current entry: each item a command.
pub fn context_menu(s: &AppState) -> PopupMenu {
    CONTEXT.iter().fold(PopupMenu::new(), |menu, entry| {
        match entry.and_then(crate::commands::find) {
            Some(command) => menu.item(
                PopupItem::new(command.id, command.title)
                    .enabled((command.enabled)(s))
                    .destructive(command.id == DELETE),
            ),
            None => menu.separator(),
        }
    })
}
