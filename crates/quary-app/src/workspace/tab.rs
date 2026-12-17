//! One tab of a workspace: what every kind of tab has, around the state of its own kind.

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
}
