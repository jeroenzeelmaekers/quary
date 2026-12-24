//! A workspace's tabs as a list: opening, closing with or without asking, reopening, choosing
//! and reordering them.

use quary_core::object::{ObjectKind, ObjectRef};

use quary_core::prefs::Settings;

use crate::query_tab::{self, QueryTab};
use crate::table_tab::TableTab;

use super::{Tab, TabId, TabKind, Workspace};

/// How many closed tabs a workspace remembers for reopening.
const REMEMBERED: usize = 20;

/// What a closed tab leaves behind to open again.
pub(super) struct Closed {
    title: String,
    index: usize,
    kind: ClosedKind,
}

enum ClosedKind {
    Query { sql: String, saved: String },
    Table { kind: ObjectKind, object: ObjectRef },
}

/// What asking to close a tab did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// The tab closed and others are left.
    Closed,
    /// The tab holds unsaved changes or a run, and closing it waits for the user to confirm.
    Asked,
    /// No tab is left, so the window closes.
    Empty,
}

impl Workspace {
    /// Adds an empty query tab after the others and shows it.
    pub fn open_query_tab(&mut self) -> TabId {
        let id = self.next_id();
        let mut tab = Tab::query(id);
        tab.title = self.fresh_title();
        self.tabs.push(tab);
        self.active_tab = Some(id);
        id
    }

    /// Opens a query tab whose editor holds `sql`.
    pub fn open_query_with(&mut self, sql: String) {
        self.open_query_tab();
        if let Some(query) = self.active_query_mut() {
            query.sql = rune::TextEdit::new(sql);
        }
    }

    pub(super) fn next_id(&mut self) -> TabId {
        let id = TabId(self.next_tab);
        self.next_tab += 1;
        id
    }

    /// `Query`, else the first of `Query 2`, `Query 3`, … that no open tab is called.
    fn fresh_title(&self) -> String {
        let taken = |title: &str| self.tabs.iter().any(|t| t.title == title);
        (1..)
            .map(|n| match n {
                1 => query_tab::TITLE.to_owned(),
                n => format!("{} {n}", query_tab::TITLE),
            })
            .find(|title| !taken(title))
            .unwrap_or_default()
    }

    pub(super) fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Shows the tab `id`, if the workspace has it.
    pub fn select(&mut self, id: TabId) {
        if self.tab(id).is_some() {
            self.active_tab = Some(id);
        }
    }

    /// Shows the tab `offset` places after the active one, wrapping round at either end.
    pub fn select_by(&mut self, offset: isize) {
        let len = self.tabs.len() as isize;
        let Some(at) = self.active_tab.and_then(|id| self.index_of(id)) else {
            return;
        };
        let next = (at as isize + offset).rem_euclid(len.max(1)) as usize;
        if let Some(tab) = self.tabs.get(next) {
            self.active_tab = Some(tab.id);
        }
    }

    /// Shows the `n`th tab, counting from 1; `n` of 9 or more shows the last, as browsers do.
    pub fn select_number(&mut self, n: usize) {
        let tab = if n >= 9 {
            self.tabs.last()
        } else {
            self.tabs.get(n.saturating_sub(1))
        };
        if let Some(tab) = tab {
            self.active_tab = Some(tab.id);
        }
    }

    /// Moves the tab at `from` to `to`, keeping which tab is shown.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
    }

    /// Closes the active tab, or asks first when it holds unsaved changes or a run.
    pub fn close_active(&mut self) -> Closing {
        match self.active_tab {
            Some(id) => self.request_close(id),
            None => Closing::Empty,
        }
    }

    /// Closes the tab `id`, or asks first when it holds unsaved changes or a run. While one
    /// close waits for an answer, asking for another changes nothing.
    pub fn request_close(&mut self, id: TabId) -> Closing {
        if self.confirm.is_some() {
            return Closing::Asked;
        }
        match self.tab(id) {
            Some(tab) if tab.asks_before_closing() => {
                self.active_tab = Some(id);
                self.confirm = Some(id);
                Closing::Asked
            }
            _ => self.close_tab(id),
        }
    }

    /// The user confirmed closing the tab that asked.
    pub fn confirm_close(&mut self) -> Closing {
        match self.confirm.take() {
            Some(id) => self.close_tab(id),
            None if self.tabs.is_empty() => Closing::Empty,
            None => Closing::Closed,
        }
    }

    /// The user kept the tab that asked.
    pub fn cancel_close(&mut self) {
        self.confirm = None;
    }

    /// The tab waiting for the user to confirm its closing.
    pub fn confirming(&self) -> Option<&Tab> {
        self.tab(self.confirm?)
    }

    /// Closes the tab `id` without asking, stopping its run in flight and letting its session
    /// go without waiting for either. The tab after it shows, else the one before.
    pub fn close_tab(&mut self, id: TabId) -> Closing {
        self.stop_query(id);
        if let Some(index) = self.index_of(id) {
            let tab = self.tabs.remove(index);
            self.remember(tab, index);
            self.sessions.close_tab(id);
            if self.confirm == Some(id) {
                self.confirm = None;
            }
            if self.active_tab == Some(id) {
                self.active_tab = self
                    .tabs
                    .get(index.min(self.tabs.len().saturating_sub(1)))
                    .map(|t| t.id);
            }
        }
        if self.tabs.is_empty() {
            Closing::Empty
        } else {
            Closing::Closed
        }
    }

    fn remember(&mut self, tab: Tab, index: usize) {
        let kind = match &tab.kind {
            TabKind::Query(query) => ClosedKind::Query {
                sql: query.sql.text.clone(),
                saved: query.saved().to_owned(),
            },
            TabKind::Table(table) => ClosedKind::Table {
                kind: table.kind,
                object: table.object.clone(),
            },
        };
        if self.closed.len() == REMEMBERED {
            self.closed.remove(0);
        }
        self.closed.push(Closed {
            title: tab.title,
            index,
            kind,
        });
    }

    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Opens the tab closed last again where it stood and shows it: a query tab with the SQL it
    /// held but not its results, a table tab, kept, from its first page.
    pub fn reopen_closed(&mut self) -> Option<TabId> {
        let closed = self.closed.pop()?;
        let id = self.next_id();
        let (kind, table) = match closed.kind {
            ClosedKind::Query { sql, saved } => (TabKind::Query(Box::new(QueryTab::restored(sql, saved))), false),
            ClosedKind::Table { kind, object } => {
                let table = TableTab::new(
                    kind,
                    object,
                    self.source.driver.dialect(),
                    u64::from(Settings::TABLE_PAGE_SIZE),
                );
                (TabKind::Table(Box::new(table)), true)
            }
        };
        let tab = Tab {
            id,
            title: closed.title,
            kind,
        };
        self.tabs.insert(closed.index.min(self.tabs.len()), tab);
        self.active_tab = Some(id);
        if table {
            self.table_do(id, TableTab::open);
        }
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use quary_core::split::{Flavor, RunScope};
    use rune::TextEdit;

    use super::*;
    use crate::source::Source;
    use crate::workspace::WorkspaceId;

    fn demo() -> Workspace {
        let mut w = Workspace::new(WorkspaceId(0), Source::demo(), None);
        w.connect();
        w
    }

    fn with_tabs(n: usize) -> (Workspace, Vec<TabId>) {
        let mut w = demo();
        while w.tabs.len() < n {
            w.open_query_tab();
        }
        let ids = w.tabs.iter().map(|t| t.id).collect();
        (w, ids)
    }

    fn titles(w: &Workspace) -> Vec<&str> {
        w.tabs.iter().map(|t| t.title.as_str()).collect()
    }

    fn edit(w: &mut Workspace, id: TabId, sql: &str) {
        if let Some(q) = w.tab_mut(id).and_then(Tab::as_query_mut) {
            q.sql = TextEdit::new(sql);
        }
    }

    #[test]
    fn new_tabs_are_numbered_by_the_first_free_title() {
        let (mut w, ids) = with_tabs(3);
        assert_eq!(titles(&w), ["Query", "Query 2", "Query 3"]);
        assert_eq!(w.active_tab, Some(ids[2]));
        w.close_tab(ids[1]);
        w.open_query_tab();
        assert_eq!(titles(&w), ["Query", "Query 3", "Query 2"]);
    }

    #[test]
    fn next_and_previous_wrap_round() {
        let (mut w, ids) = with_tabs(3);
        w.select_by(1);
        assert_eq!(w.active_tab, Some(ids[0]));
        w.select_by(-1);
        assert_eq!(w.active_tab, Some(ids[2]));
        w.select_by(-1);
        assert_eq!(w.active_tab, Some(ids[1]));
    }

    #[test]
    fn a_number_shows_that_tab_and_nine_the_last() {
        let (mut w, ids) = with_tabs(4);
        w.select_number(1);
        assert_eq!(w.active_tab, Some(ids[0]));
        w.select_number(3);
        assert_eq!(w.active_tab, Some(ids[2]));
        w.select_number(7);
        assert_eq!(w.active_tab, Some(ids[2]));
        w.select_number(9);
        assert_eq!(w.active_tab, Some(ids[3]));
    }

    #[test]
    fn moving_a_tab_keeps_the_one_shown() {
        let (mut w, ids) = with_tabs(3);
        w.select(ids[0]);
        w.move_tab(0, 2);
        assert_eq!(
            w.tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [ids[1], ids[2], ids[0]]
        );
        assert_eq!(w.active_tab, Some(ids[0]));
        w.move_tab(0, 3);
        assert_eq!(w.tabs[0].id, ids[1]);
    }

    #[test]
    fn closing_the_active_tab_shows_the_one_after_it_else_before() {
        let (mut w, ids) = with_tabs(3);
        w.select(ids[1]);
        assert_eq!(w.close_active(), Closing::Closed);
        assert_eq!(w.active_tab, Some(ids[2]));
        assert_eq!(w.close_active(), Closing::Closed);
        assert_eq!(w.active_tab, Some(ids[0]));
        assert_eq!(w.close_active(), Closing::Empty);
        assert_eq!(w.active_tab, None);
        assert_eq!(w.close_active(), Closing::Empty);
    }

    #[test]
    fn closing_a_background_tab_leaves_the_active_one() {
        let (mut w, ids) = with_tabs(3);
        assert_eq!(w.request_close(ids[0]), Closing::Closed);
        assert_eq!(w.active_tab, Some(ids[2]));
    }

    #[test]
    fn an_edited_tab_asks_before_it_closes_and_stays_when_kept() {
        let (mut w, ids) = with_tabs(2);
        edit(&mut w, ids[0], "SELECT 1");
        assert_eq!(w.request_close(ids[0]), Closing::Asked);
        assert_eq!(w.confirming().map(|t| t.id), Some(ids[0]));
        assert_eq!(w.active_tab, Some(ids[0]));
        assert_eq!(w.request_close(ids[1]), Closing::Asked);
        assert_eq!(w.tabs.len(), 2);
        w.cancel_close();
        assert!(w.confirming().is_none());
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.request_close(ids[0]), Closing::Asked);
        assert_eq!(w.confirm_close(), Closing::Closed);
        assert!(w.tab(ids[0]).is_none());
        assert_eq!(w.confirm, None);
    }

    #[test]
    fn a_running_tab_asks_before_it_closes_and_its_session_goes_once_confirmed() {
        let mut w = demo();
        let id = w.active_tab.expect("a workspace opens with a tab");
        edit(&mut w, id, "SELECT 1");
        w.run(id, RunScope::All);
        assert_eq!(w.sessions.tab_count(), 1);
        if let Some(q) = w.active_query_mut() {
            q.mark_saved();
            q.start(id, RunScope::All, Flavor::Postgres);
        }
        assert_eq!(w.close_active(), Closing::Asked);
        assert_eq!(w.sessions.tab_count(), 1);
        assert_eq!(w.confirm_close(), Closing::Empty);
        assert_eq!(w.sessions.tab_count(), 0);
        assert!(w.tab(id).is_none());
        assert_eq!(w.confirm_close(), Closing::Empty);
    }

    #[test]
    fn a_closed_tab_reopens_where_it_stood_with_its_sql() {
        let (mut w, ids) = with_tabs(3);
        edit(&mut w, ids[1], "SELECT 2");
        w.close_tab(ids[1]);
        w.select(ids[0]);
        let reopened = w.reopen_closed().expect("a tab was closed");
        assert_ne!(reopened, ids[1]);
        assert_eq!(w.active_tab, Some(reopened));
        assert_eq!(titles(&w), ["Query", "Query 2", "Query 3"]);
        let tab = w.tab(reopened).expect("it reopened");
        assert_eq!(tab.as_query().map(|q| q.sql.text.as_str()), Some("SELECT 2"));
        assert!(tab.is_dirty());
        assert!(w.reopen_closed().is_none());
        assert!(!w.can_reopen());
    }

    #[test]
    fn a_saved_tab_reopens_saved() {
        let mut w = demo();
        let id = w.active_tab.expect("a workspace opens with a tab");
        edit(&mut w, id, "SELECT * FROM \"public\".\"customers\"");
        w.run(id, RunScope::All);
        if let Some(q) = w.active_query_mut() {
            q.mark_saved();
        }
        w.close_tab(id);
        let reopened = w.reopen_closed().expect("a tab was closed");
        let tab = w.tab(reopened).expect("it reopened");
        assert_eq!(tab.title, "Query");
        assert!(!tab.is_dirty());
        let q = tab.as_query().expect("it reopened as a query tab");
        assert_eq!(q.sql.text, "SELECT * FROM \"public\".\"customers\"");
        assert!(q.grid().is_none());
    }

    #[test]
    fn a_table_tab_reopens_kept_from_its_first_page() {
        let mut w = demo();
        w.open_table(0);
        let id = w.active_tab.expect("a workspace opens with a tab");
        w.close_tab(id);
        let reopened = w.reopen_closed().expect("a tab was closed");
        let tab = w.tab(reopened).expect("it reopened");
        assert_eq!(tab.title, "customers");
        assert!(!tab.is_dirty() && !tab.is_preview());
        assert!(tab.as_table().is_some_and(|t| t.grid.len() == 1_000));
    }

    #[test]
    fn only_the_latest_closed_tabs_are_remembered() {
        let mut w = demo();
        for _ in 0..REMEMBERED + 5 {
            let id = w.open_query_tab();
            w.close_tab(id);
        }
        let mut reopened = 0;
        while w.reopen_closed().is_some() {
            reopened += 1;
        }
        assert_eq!(reopened, REMEMBERED);
    }

    #[test]
    fn a_tab_opened_in_an_empty_workspace_shows_a_table() {
        let mut w = demo();
        let id = w.active_tab.expect("a workspace opens with a tab");
        w.close_tab(id);
        w.open_table(0);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("customers"));
    }
}
