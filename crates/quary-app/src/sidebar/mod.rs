//! The sidebar: the database's objects as a tree of schemas and kinds, read lazily from the
//! workspace's [`SchemaCache`], with a filter above it and a context menu on every row.

mod commands;
mod outline;
pub mod scenes;
mod view;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{Load, SchemaCache};
use rune::{PointerPress, TextEdit, Tx};
use rune_kit::TreeModel;
use rune_kit::shell::PaneState;

use crate::state::AppState;
use crate::ui::theme::SIZE;
use crate::workspace::{Workspace, WorkspaceId};

pub use commands::{COMMANDS, REFRESH_ALL, TOGGLE, menu_key};
pub use outline::Node;
pub use view::view;

/// The key of the tree, which focus and scripts reach it by.
pub const TREE: &str = "sidebar-tree";
/// The key of the filter field.
pub const FILTER: &str = "sidebar-filter";

pub struct Sidebar {
    pub pane: PaneState,
    pub tree: TreeModel<Node>,
    pub filter: TextEdit,
    /// The nodes left open, kept while the tree is built again from a fresher catalog.
    expanded: BTreeSet<String>,
    /// Whether the nodes a connection first shows open have been opened.
    seeded: bool,
    /// The row the cursor goes back to once it shows again, after a reload took it away.
    cursor: Option<String>,
    /// The row a context menu is open on, and where.
    pub menu: Option<(String, PointerPress)>,
}

impl Default for Sidebar {
    fn default() -> Sidebar {
        Sidebar {
            pane: PaneState::new(SIZE.sidebar).range(SIZE.sidebar_min, SIZE.sidebar_max),
            tree: TreeModel::new().key(TREE),
            filter: TextEdit::new(""),
            expanded: BTreeSet::new(),
            seeded: false,
            cursor: None,
            menu: None,
        }
    }
}

impl Sidebar {
    /// Takes the context menu away at once rather than fading it: a menu still fading out while
    /// its command swaps the tab beside it trips Rune's layout.
    pub fn close_menu(&mut self, tx: &mut Tx) {
        tx.instant();
        self.menu = None;
    }

    /// Builds the tree again from what `cache` holds, keeping the open nodes, the row the
    /// cursor is on and the filter. A context menu goes with the row it was open on.
    pub fn rebuild(&mut self, cache: &SchemaCache) {
        let cursor = self.tree.cursor().map(str::to_owned).or(self.cursor.take());
        self.tree.clear();
        for entry in outline::outline(cache) {
            let parent = entry.parent.as_deref();
            if entry.branch {
                self.tree.insert_branch(parent, entry.id, entry.node);
            } else {
                self.tree.insert(parent, entry.id, entry.node);
            }
        }
        for id in &self.expanded {
            if self.tree.contains(id) {
                self.tree.set_expanded(id, true);
            }
        }
        if let Some((node, _)) = &self.menu
            && !self.tree.contains(node)
        {
            self.menu = None;
        }
        self.apply_filter();
        match cursor {
            Some(cursor) if self.tree.contains(&cursor) => self.tree.select(&cursor),
            cursor => self.cursor = cursor,
        }
    }

    /// Opens the nodes a connection first shows open, once its schemas are known, or at once
    /// when it has none.
    pub fn seed(&mut self, cache: &SchemaCache) {
        if self.seeded {
            return;
        }
        let open = match cache.schemas() {
            _ if !cache.has_schemas() => vec![outline::group_id(None, outline::Group::Tables)],
            Some(Load::Loaded(schemas)) => outline::first_expanded(schemas),
            _ => return,
        };
        self.expanded.extend(open);
        self.seeded = true;
    }

    /// Narrows the tree to the objects whose names match the filter field, keeping rows that are
    /// still loading.
    pub fn apply_filter(&mut self) {
        let query = self.query().to_owned();
        if query.is_empty() {
            self.tree.clear_filter();
        } else {
            self.tree.filter(|node| *node == Node::Loading || node.matches(&query));
        }
    }

    pub fn query(&self) -> &str {
        self.filter.text.trim()
    }

    /// Remembers that the node `id` was opened or closed.
    pub fn toggled(&mut self, id: &str, open: bool) {
        if open {
            self.expanded.insert(id.to_owned());
        } else {
            self.expanded.remove(id);
        }
    }

    /// The schemas whose objects should load now and have not started to: the one a flat tree
    /// shows, the open ones, and every one while the filter looks for a name. `None` stands for
    /// the whole of a database without schemas.
    pub fn wanted(&self, cache: &SchemaCache) -> Vec<Option<String>> {
        if !cache.has_schemas() {
            return match cache.objects(None) {
                None => vec![None],
                Some(_) => Vec::new(),
            };
        }
        let Some(Load::Loaded(schemas)) = cache.schemas() else {
            return Vec::new();
        };
        let all = outline::is_flat(schemas) || !self.query().is_empty();
        schemas
            .iter()
            .filter(|s| all || self.expanded.contains(&outline::schema_id(&s.name)))
            .filter(|s| cache.objects(Some(&s.name)).is_none())
            .map(|s| Some(s.name.clone()))
            .collect()
    }

    /// The row the keyboard cursor is on, which the context menu and the sidebar's commands act
    /// on.
    pub fn target(&self) -> Option<&Node> {
        self.tree.get(self.tree.cursor()?)
    }

    /// The object the cursor is on.
    #[cfg(test)]
    pub fn selected_object(&self) -> Option<&ObjectRef> {
        Some(&self.target()?.object()?.object)
    }

    /// Moves the cursor and the focus from the filter field to the first object it kept.
    pub fn select_first_match(&mut self, tx: &mut Tx) {
        let first = (0..self.tree.visible_len())
            .filter_map(|row| self.tree.visible_id(row))
            .find(|id| self.tree.get(id).is_some_and(|n| n.object().is_some()))
            .map(str::to_owned);
        if let Some(first) = first {
            self.tree.reveal(&first, tx);
            tx.focus(TREE, true);
        }
    }

    /// Puts the cursor on `object`, opening the nodes above it.
    pub fn select_object(&mut self, kind: ObjectKind, object: &ObjectRef) {
        let id = outline::object_key(kind, object, None);
        if self.tree.contains(&id) {
            self.tree.expand_to(&id);
            self.tree.select(&id);
        }
    }
}

/// Closes the sidebar of `w`, for another panel that takes its room.
pub fn hide(w: &mut Workspace) {
    w.sidebar.pane.set_open(false);
    w.sidebar.filter.focused = false;
}

/// The lens the split view resizes and collapses the sidebar through.
pub fn pane_mut(s: &mut AppState, id: WorkspaceId) -> &mut PaneState {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => &mut workspace.sidebar.pane,
        None => &mut detached.pane,
    }
}

/// The lens the tree reads its model through.
fn tree(s: &AppState, id: WorkspaceId) -> &TreeModel<Node> {
    match s.workspace(id) {
        Some(workspace) => &workspace.sidebar.tree,
        None => &s.detached.tree,
    }
}

fn tree_mut(s: &mut AppState, id: WorkspaceId) -> &mut TreeModel<Node> {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => &mut workspace.sidebar.tree,
        None => &mut detached.tree,
    }
}
