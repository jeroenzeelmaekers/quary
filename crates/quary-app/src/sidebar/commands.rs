//! What the sidebar can be asked to do, by its keys, the menu bar or a row's context menu: each
//! acts on the row the tree's cursor is on in the focused workspace.

use rune::{Chord, KeyEvent, Tx};

use crate::commands::{self, Command};
use crate::state::AppState;
use crate::workspace::{Conn, Workspace};
use quary_core::schema::SchemaObject;

use super::{FILTER, Node};

pub const TOGGLE: &str = "sidebar.toggle";
pub const SEARCH: &str = "sidebar.search";
pub const OPEN: &str = "sidebar.open";
pub const COPY_NAME: &str = "sidebar.copy_name";
pub const COPY_QUALIFIED: &str = "sidebar.copy_qualified_name";
pub const COPY_SELECT: &str = "sidebar.copy_select";
pub const REFRESH: &str = "sidebar.refresh";
pub const REFRESH_ALL: &str = "sidebar.refresh_all";

/// The keys that refresh the row under the cursor while the sidebar or its context menu has
/// focus, where the query's Run would otherwise take them.
pub const REFRESH_KEYS: &str = "mod+r";

pub fn refresh_keys(ev: &KeyEvent, tx: &Tx) -> bool {
    Chord::parse(REFRESH_KEYS).is_ok_and(|chord| chord.matches_tx(ev, tx))
}

/// A key no control in the open context menu took, in the focused workspace: [`REFRESH_KEYS`]
/// refresh the menu's row and close the menu (`Some(true)`). `Some(false)` says the menu is open
/// and the key is still free; `None` that no menu is open.
pub fn menu_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
    let w = s.current_mut().filter(|w| w.sidebar.menu.is_some())?;
    if !refresh_keys(ev, tx) {
        return Some(false);
    }
    w.sidebar.close_menu(tx);
    commands::invoke(s, REFRESH, tx);
    Some(true)
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: TOGGLE,
        title: "Toggle Sidebar",
        category: "View",
        default_keys: "ctrl+mod+s, mod+shift+b",
        enabled: |s| s.current().is_some(),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.sidebar.pane.toggle();
            }
        },
    },
    Command {
        id: SEARCH,
        title: "Find in Sidebar",
        category: "View",
        default_keys: "mod+shift+f",
        enabled: |s| s.current().is_some(),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.sidebar.pane.set_open(true);
                w.sidebar.filter.focused = true;
                if let Some(q) = w.active_query_mut() {
                    q.sql.focused = false;
                }
            }
        },
    },
    Command {
        id: OPEN,
        title: "Open in New Tab",
        category: "File",
        default_keys: "",
        enabled: |s| openable(s).is_some(),
        run: |s, _| {
            if let Some(w) = s.current_mut()
                && let Some(object) = w.sidebar.target().and_then(Node::object).cloned()
                && object.kind.has_rows()
            {
                w.open_object_in_new_tab(object.kind, &object.object);
            }
        },
    },
    Command {
        id: COPY_NAME,
        title: "Copy Name",
        category: "Edit",
        default_keys: "",
        enabled: |s| target(s).is_some_and(|n| matches!(n, Node::Schema(_) | Node::Object(_))),
        run: |s, tx| {
            let name = target(s).and_then(|node| match node {
                Node::Schema(name) => Some(name.clone()),
                Node::Object(object) => Some(object.object.name.clone()),
                _ => None,
            });
            if let Some(name) = name {
                tx.copy(name);
            }
        },
    },
    Command {
        id: COPY_QUALIFIED,
        title: "Copy Qualified Name",
        category: "Edit",
        default_keys: "",
        enabled: |s| object(s).is_some(),
        run: |s, tx| {
            if let Some(w) = s.current()
                && let Some(object) = w.sidebar.target().and_then(Node::object)
            {
                tx.copy(w.source.driver.dialect().qualified(&object.object));
            }
        },
    },
    Command {
        id: COPY_SELECT,
        title: "Copy SELECT Statement",
        category: "Edit",
        default_keys: "",
        enabled: |s| openable(s).is_some(),
        run: |s, tx| {
            if let Some(w) = s.current()
                && let Some(object) = w.sidebar.target().and_then(Node::object)
                && object.kind.has_rows()
            {
                tx.copy(w.source.driver.dialect().select_all(&object.object));
            }
        },
    },
    Command {
        id: REFRESH,
        title: "Refresh",
        category: "View",
        default_keys: "",
        enabled: connected,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                match w.sidebar.target().and_then(Node::schema).map(str::to_owned) {
                    Some(schema) => w.refresh_schema(&schema),
                    None => w.refresh_catalog(),
                }
            }
        },
    },
    Command {
        id: REFRESH_ALL,
        title: "Refresh All",
        category: "View",
        default_keys: "",
        enabled: connected,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.refresh_catalog();
            }
        },
    },
];

fn target(s: &AppState) -> Option<&Node> {
    s.current()?.sidebar.target()
}

fn object(s: &AppState) -> Option<&SchemaObject> {
    target(s)?.object()
}

fn openable(s: &AppState) -> Option<&SchemaObject> {
    object(s).filter(|o| o.kind.has_rows())
}

fn connected(s: &AppState) -> bool {
    s.current()
        .is_some_and(|w: &Workspace| matches!(w.conn, Conn::Ready(_)))
}

/// The sidebar's commands for a row, in the order its context menu lists them; `None` stands for
/// a separator.
pub fn menu_for(node: &Node) -> Vec<Option<&'static str>> {
    let mut items = match node {
        Node::Object(object) if object.kind.has_rows() => {
            vec![
                Some(OPEN),
                None,
                Some(COPY_NAME),
                Some(COPY_QUALIFIED),
                Some(COPY_SELECT),
            ]
        }
        Node::Object(_) => vec![Some(COPY_NAME), Some(COPY_QUALIFIED)],
        Node::Schema(_) => vec![Some(COPY_NAME)],
        Node::Group { .. } | Node::Loading | Node::Failed(_) | Node::Empty => Vec::new(),
    };
    if !items.is_empty() {
        items.push(None);
    }
    items.extend([Some(REFRESH), Some(REFRESH_ALL)]);
    items
}
