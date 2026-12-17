//! The root of the state tree: the open workspaces, and the way from a handler back to one of them.

use rune::AppHandle;
use rune_kit::TableState;
use rune_kit::shell::PaneState;

use crate::commands::Keymap;
use crate::query_tab::QueryTab;
use crate::source::Source;
use crate::workspace::{Tab, TabAt, Workspace, WorkspaceId};

pub struct AppState {
    /// `None` in tests, where nothing runs off the UI thread.
    handle: Option<AppHandle<AppState>>,
    pub workspaces: Vec<Workspace>,
    /// Counts workspaces ever opened, so an id is never used twice.
    next_workspace: u64,
    pub detached: Detached,
    pub keymap: Keymap,
    /// Shows the component gallery in place of the workspace: only the `gallery` scene sets it.
    pub gallery: bool,
}

/// Where a pane or table handler writes once its workspace or tab has closed: the lenses Rune's
/// `SplitView` and `Table` take cannot decline.
pub struct Detached {
    pub pane: PaneState,
    pub table: TableState,
}

impl AppState {
    pub fn new(handle: Option<AppHandle<AppState>>) -> AppState {
        AppState {
            handle,
            workspaces: Vec::new(),
            next_workspace: 0,
            detached: Detached {
                pane: PaneState::new(0.0),
                table: TableState::new(),
            },
            keymap: Keymap::default(),
            gallery: false,
        }
    }

    /// Adds a workspace for `source`, not yet connected.
    pub fn open(&mut self, source: Source) -> WorkspaceId {
        let id = WorkspaceId(self.next_workspace);
        self.next_workspace += 1;
        self.workspaces.push(Workspace::new(id, source, self.handle.clone()));
        id
    }

    /// The workspace the window shows.
    pub fn front(&self) -> Option<&Workspace> {
        self.workspaces.first()
    }

    pub fn front_mut(&mut self) -> Option<&mut Workspace> {
        self.workspaces.first_mut()
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    pub fn tab(&self, at: TabAt) -> Option<&Tab> {
        self.workspace(at.workspace)?.tab(at.tab)
    }

    pub fn tab_mut(&mut self, at: TabAt) -> Option<&mut Tab> {
        self.workspace_mut(at.workspace)?.tab_mut(at.tab)
    }

    pub fn query(&self, at: TabAt) -> Option<&QueryTab> {
        self.tab(at)?.as_query()
    }

    pub fn query_mut(&mut self, at: TabAt) -> Option<&mut QueryTab> {
        self.tab_mut(at)?.as_query_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::TabId;

    #[test]
    fn a_workspace_id_is_not_used_again_after_its_workspace_closed() {
        let mut s = AppState::new(None);
        let first = s.open(Source::demo());
        s.workspaces.clear();
        let second = s.open(Source::demo());
        assert_ne!(first, second);
        assert!(s.workspace(first).is_none());
        assert_eq!(s.front().map(|w| w.id), Some(second));
    }

    #[test]
    fn a_tab_is_found_by_its_workspace_and_its_own_id() {
        let mut s = AppState::new(None);
        let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
        let tab = s
            .workspace(b)
            .and_then(|w| w.active_tab)
            .expect("a workspace opens with a tab");
        let at = TabAt { workspace: b, tab };
        assert!(s.query(at).is_some());
        assert!(s.query_mut(at).is_some());
        assert!(
            s.tab(TabAt {
                workspace: b,
                tab: TabId(99)
            })
            .is_none()
        );
        s.workspaces.retain(|w| w.id == a);
        assert!(s.query_mut(at).is_none());
    }
}
