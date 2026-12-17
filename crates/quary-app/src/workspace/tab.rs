//! One tab of a workspace: what every kind of tab has, around the state of its own kind.

use rune::Icon;
use rune_kit::glyphs;

use crate::query_tab::{self, QueryTab};

use super::WorkspaceId;

/// Names a tab within its workspace, for as long as the workspace is open: never given to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

/// Where a tab is in the state tree, for a handler or a worker thread to find it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabAt {
    pub workspace: WorkspaceId,
    pub tab: TabId,
}

pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub kind: TabKind,
}

/// What a tab shows, with the state only that kind of tab has.
pub enum TabKind {
    Query(QueryTab),
}

impl Tab {
    pub fn query(id: TabId) -> Tab {
        Tab {
            id,
            title: query_tab::TITLE.to_owned(),
            kind: TabKind::Query(QueryTab::default()),
        }
    }

    pub fn as_query(&self) -> Option<&QueryTab> {
        match &self.kind {
            TabKind::Query(query) => Some(query),
        }
    }

    pub fn as_query_mut(&mut self) -> Option<&mut QueryTab> {
        match &mut self.kind {
            TabKind::Query(query) => Some(query),
        }
    }

    /// The icon the tab strip shows for this kind of tab.
    pub fn icon(&self) -> &'static Icon {
        match &self.kind {
            TabKind::Query(_) => &glyphs::FILE_CODE,
        }
    }

    /// Holds changes that closing it would lose.
    pub fn is_dirty(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.is_dirty(),
        }
    }

    /// Has a run in flight.
    pub fn is_running(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.is_running(),
        }
    }

    /// Closing it asks first: it holds unsaved changes or a run in flight.
    pub fn asks_before_closing(&self) -> bool {
        self.is_dirty() || self.is_running()
    }

    /// The key the tab strip names it by, and that scopes the elements of its pane.
    pub fn key(id: TabId) -> String {
        format!("tab-{}", id.0)
    }

    /// The tab a key from [`Tab::key`] names.
    pub fn parse_key(key: &str) -> Option<TabId> {
        key.strip_prefix("tab-")?.parse().ok().map(TabId)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::split::{Flavor, RunScope};
    use rune::TextEdit;

    #[test]
    fn a_tab_key_names_its_tab_and_nothing_else() {
        assert_eq!(Tab::key(TabId(12)), "tab-12");
        assert_eq!(Tab::parse_key("tab-12"), Some(TabId(12)));
        assert_eq!(Tab::parse_key("tab-"), None);
        assert_eq!(Tab::parse_key("tabs"), None);
        assert_eq!(Tab::parse_key("12"), None);
    }

    #[test]
    fn a_tab_asks_before_closing_while_it_is_edited_or_running() {
        let mut tab = Tab::query(TabId(0));
        assert!(!tab.asks_before_closing());
        if let Some(q) = tab.as_query_mut() {
            q.sql = TextEdit::new("SELECT 1");
        }
        assert!(tab.is_dirty() && !tab.is_running());
        assert!(tab.asks_before_closing());
        if let Some(q) = tab.as_query_mut() {
            q.mark_saved();
            q.start(TabId(0), RunScope::All, Flavor::Postgres);
        }
        assert!(!tab.is_dirty() && tab.is_running());
        assert!(tab.asks_before_closing());
    }
}
