//! What the sidebar can be asked to do, by its keys, the menu bar or a row's context menu: each
//! acts on the row the tree's cursor is on in the focused workspace.

use crate::commands::Command;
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
        run: |s, tx| {
            if let Some(w) = s.current_mut() {
                w.sidebar.pane.set_open(true);
                tx.focus(FILTER, true);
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
                w.open_object(object.kind, &object.object);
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
