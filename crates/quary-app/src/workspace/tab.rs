//! One tab of a workspace: what every kind of tab has, around the state of its own kind.

use quary_core::driver::Transaction;
use rune::Icon;
use rune_kit::glyphs;

use crate::query_tab::{self, QueryTab};
use crate::table_tab::TableTab;
use crate::ui::icons;

use super::{Risk, WorkspaceId};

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
    Query(Box<QueryTab>),
    Table(Box<TableTab>),
}

impl Tab {
    pub fn query(id: TabId) -> Tab {
        Tab {
            id,
            title: query_tab::TITLE.to_owned(),
            kind: TabKind::Query(Box::default()),
        }
    }

    pub fn as_query(&self) -> Option<&QueryTab> {
        match &self.kind {
            TabKind::Query(query) => Some(query),
            TabKind::Table(_) => None,
        }
    }

    pub fn as_query_mut(&mut self) -> Option<&mut QueryTab> {
        match &mut self.kind {
            TabKind::Query(query) => Some(query),
            TabKind::Table(_) => None,
        }
    }

    pub fn as_table(&self) -> Option<&TableTab> {
        match &self.kind {
            TabKind::Table(table) => Some(table),
            TabKind::Query(_) => None,
        }
    }

    pub fn as_table_mut(&mut self) -> Option<&mut TableTab> {
        match &mut self.kind {
            TabKind::Table(table) => Some(table),
            TabKind::Query(_) => None,
        }
    }

    /// The icon the tab strip shows for this kind of tab.
    pub fn icon(&self) -> &'static Icon {
        match &self.kind {
            TabKind::Query(query) => match &query.definition {
                Some(definition) => definition.icon().svg(),
                None => &glyphs::FILE_CODE,
            },
            TabKind::Table(table) => icons::Icon::of_kind(table.kind).svg(),
        }
    }

    /// Holds changes that closing it would lose.
    pub fn is_dirty(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.is_dirty(),
            TabKind::Table(table) => table.holds_edits(),
        }
    }

    /// Has a run in flight.
    pub fn is_running(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.is_running(),
            TabKind::Table(table) => table.is_loading() || table.waits_for_commit(),
        }
    }

    /// Whether the server still has to answer what it was asked to stop, or a commit.
    pub fn waits_for_an_answer(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.is_running(),
            TabKind::Table(table) => table.waits_for_commit(),
        }
    }

    /// Whether the next table opened replaces it.
    pub fn is_preview(&self) -> bool {
        self.as_table().is_some_and(|table| table.preview)
    }

    /// What closing it would take from the user. A page a table tab is loading can be loaded again,
    /// so only its edits count.
    pub fn risks(&self) -> Vec<Risk> {
        let query = match &self.kind {
            TabKind::Query(query) => query,
            TabKind::Table(table) if table.is_committing() => return vec![Risk::Committing],
            TabKind::Table(table) if table.is_probably_saved() => return vec![Risk::ProbablySaved],
            TabKind::Table(table) if table.is_commit_unconfirmed() => return vec![Risk::Unconfirmed],
            TabKind::Table(table) => {
                let edited = Risk::Edited(table.staged_counts());
                return table.holds_edits().then_some(edited).into_iter().collect();
            }
        };
        let mut risks = Vec::new();
        if query.is_dirty() {
            risks.push(Risk::Unsaved);
        }
        if query.is_committing() {
            risks.push(Risk::Committing);
            return risks;
        }
        if query.is_running() {
            risks.push(Risk::Running);
        }
        match query.transaction {
            Transaction::Idle => {}
            Transaction::Failed => risks.push(Risk::Failed),
            Transaction::Open if query.may_save() => risks.push(Risk::Saving),
            Transaction::Open if query.is_running() => risks.push(Risk::Held),
            Transaction::Open => risks.push(Risk::Open),
        }
        risks
    }

    /// Whether its query or commit in flight has to end when it closes, with the transaction it holds,
    /// which the server only does when its connection ends.
    pub fn ends_with_the_tab(&self) -> bool {
        match &self.kind {
            TabKind::Query(query) => query.ends_with_the_tab(),
            TabKind::Table(table) => table.waits_for_commit(),
        }
    }

    /// Closing it asks first, since it would lose something.
    pub fn asks_before_closing(&self) -> bool {
        !self.risks().is_empty()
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
        assert_eq!(tab.risks(), [Risk::Unsaved]);
        assert!(tab.asks_before_closing());
        if let Some(q) = tab.as_query_mut() {
            q.mark_saved();
            q.start(TabId(0), RunScope::All, Flavor::Postgres);
        }
        assert!(!tab.is_dirty() && tab.is_running());
        assert_eq!(tab.risks(), [Risk::Running]);
        assert!(tab.asks_before_closing());
    }

    #[test]
    fn a_transaction_is_offered_for_commit_only_while_it_can_be_committed() {
        let mut tab = Tab::query(TabId(0));
        let q = tab.as_query_mut().expect("it is a query tab");
        q.sql = TextEdit::new("SELECT 1");
        q.mark_saved();
        let mut risks = |transaction, act: fn(&mut QueryTab)| {
            if let Some(q) = tab.as_query_mut() {
                q.transaction = transaction;
                act(q);
            }
            tab.risks()
        };
        assert_eq!(risks(Transaction::Open, |_| {}), [Risk::Open]);
        assert_eq!(risks(Transaction::Failed, |_| {}), [Risk::Failed]);
        let run: fn(&mut QueryTab) = |q| {
            q.start(TabId(0), RunScope::All, Flavor::Postgres);
        };
        assert_eq!(risks(Transaction::Open, run), [Risk::Running, Risk::Held]);
        assert_eq!(risks(Transaction::Failed, |_| {}), [Risk::Running, Risk::Failed]);
        let script: fn(&mut QueryTab) = |q| {
            q.let_go();
            q.transaction = Transaction::Open;
            q.sql = TextEdit::new("COMMIT");
            q.mark_saved();
            q.start(TabId(0), RunScope::All, Flavor::Postgres);
        };
        assert_eq!(risks(Transaction::Open, script), [Risk::Running, Risk::Saving]);
        let commit: fn(&mut QueryTab) = |q| {
            q.let_go();
            q.transaction = Transaction::Open;
            q.start_commit(TabId(0));
        };
        assert_eq!(risks(Transaction::Open, commit), [Risk::Committing]);
    }
}
