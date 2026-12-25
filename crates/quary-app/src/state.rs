//! The root of the state tree: the open workspaces, the windows that show them, and the way from
//! a handler back to one of them.

use quary_core::connection::ConnectionConfig;
use rune::{LiveRegion, Tx};
use rune_kit::shell::{PaneState, TabDragState};
use rune_kit::{SelectState, TableState, TreeModel};

use crate::commands::Keymap;
use crate::diagnostics::Diagnostics;
use crate::grid::Copying;
use crate::history::{Histories, Panel};
use crate::incoming::Incoming;
use crate::prefs::{News, Prefs, Problem};
use crate::query_tab::QueryTab;
use crate::session::Farewells;
use crate::settings::SettingsWindow;
use crate::sidebar::Node;
use crate::source::Source;
use crate::ui::Gallery;
use crate::welcome::Welcome;
use crate::windows::{Host, Windows};
use crate::workspace::{Tab, TabAt, Workspace, WorkspaceId};

pub struct AppState {
    /// `None` in tests, where no window opens and nothing runs off the UI thread.
    pub host: Option<Host>,
    pub workspaces: Vec<Workspace>,
    /// The requests to end connections of every workspace, also of those that closed.
    pub farewells: Farewells,
    /// Counts workspaces ever opened, so an id is never used twice.
    next_workspace: u64,
    pub windows: Windows,
    pub welcome: Welcome,
    pub settings: SettingsWindow,
    /// The query histories of the connections with a window open.
    pub histories: Histories,
    pub incoming: Incoming,
    pub diagnostics: Diagnostics,
    pub detached: Detached,
    pub keymap: Keymap,
    /// Kept in memory unless the app opens the saved ones.
    pub prefs: Prefs,
    /// What went wrong reading or saving the preferences, shown in every window until dismissed
    /// or over.
    pub prefs_problems: Vec<Problem>,
    pub copying: Copying,
    /// Shows samples in place of the workspace: only the `gallery` and `cells` scenes set it.
    pub gallery: Option<Gallery>,
}

/// Where a pane or table handler writes once its workspace or tab has closed, as one queued in a
/// window that has since closed can: the lenses Rune's `SplitView` and `Table` take cannot decline.
pub struct Detached {
    pub pane: PaneState,
    pub table: TableState,
    pub select: SelectState,
    pub tab_drag: TabDragState,
    pub tree: TreeModel<Node>,
}

impl AppState {
    pub fn new(host: Option<Host>) -> AppState {
        AppState {
            host,
            workspaces: Vec::new(),
            farewells: Farewells::default(),
            next_workspace: 0,
            windows: Windows::default(),
            welcome: Welcome::default(),
            settings: SettingsWindow::default(),
            histories: Histories::default(),
            incoming: Incoming::default(),
            diagnostics: Diagnostics::default(),
            detached: Detached {
                pane: PaneState::new(0.0),
                table: TableState::new(),
                select: SelectState::default(),
                tab_drag: TabDragState::new(),
                tree: TreeModel::new(),
            },
            keymap: Keymap::default(),
            prefs: Prefs::memory(),
            prefs_problems: Vec::new(),
            copying: Copying::default(),
            gallery: None,
        }
    }

    /// Shows and announces a problem with the preferences, in place of an earlier one of its
    /// kind, or takes the ones that are over off screen.
    pub fn prefs_news(&mut self, news: News, tx: &mut Tx) {
        match news {
            News::Problem(problem) => {
                self.prefs_problems
                    .retain(|shown| shown.file != problem.file || shown.until_saved != problem.until_saved);
                tx.announce(problem.text.clone(), LiveRegion::Polite);
                self.prefs_problems.push(problem);
            }
            News::Saved(file) => self
                .prefs_problems
                .retain(|shown| shown.file != file || !shown.until_saved),
        }
    }

    /// What is wrong with the preferences, a line for each problem.
    pub fn prefs_notice(&self) -> Option<String> {
        let texts: Vec<&str> = self
            .prefs_problems
            .iter()
            .map(|problem| problem.text.as_str())
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    }

    /// Adds a workspace for `source`, not yet connected and in no window.
    pub fn open(&mut self, source: Source) -> WorkspaceId {
        let id = WorkspaceId(self.next_workspace);
        self.next_workspace += 1;
        let handle = self.host.as_ref().map(|host| host.app.clone());
        let connection = source.saved_id();
        let recording = connection
            .and_then(|id| self.welcome.store()?.connection(id))
            .is_none_or(|config| !config.no_history);
        let journal = self.histories.journal(connection, recording);
        let mut workspace = Workspace::new(id, source, handle);
        workspace.history = Panel::new(journal);
        workspace.prefs = self.prefs.clone();
        workspace.farewells = self.farewells.clone();
        self.workspaces.push(workspace);
        id
    }

    /// Drops the workspace `id`: its runs in flight are asked to stop and its sessions close on
    /// their own threads, so nothing here waits for the server.
    pub fn close_workspace(&mut self, id: WorkspaceId) {
        self.workspaces.retain(|w| w.id != id);
    }

    /// Marks the open workspaces of a saved connection after an edit from `before` to `after`.
    pub fn connection_edited(&mut self, before: &ConnectionConfig, after: &ConnectionConfig) {
        for workspace in &mut self.workspaces {
            workspace.source.follow(before, after);
        }
    }

    /// The workspace of the focused window, which commands act on.
    pub fn current(&self) -> Option<&Workspace> {
        self.workspace(self.windows.current_workspace()?)
    }

    pub fn current_mut(&mut self) -> Option<&mut Workspace> {
        self.workspace_mut(self.windows.current_workspace()?)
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
        s.close_workspace(first);
        let second = s.open(Source::demo());
        assert_ne!(first, second);
        assert!(s.workspace(first).is_none());
        assert_eq!(s.workspaces.iter().map(|w| w.id).collect::<Vec<_>>(), [second]);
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
