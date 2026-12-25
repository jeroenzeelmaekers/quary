//! How the workspace opens a table or view in a table tab, and hands the jobs a table tab asks
//! for to that tab's own session.

use quary_core::object::{ObjectKind, ObjectRef};

use crate::session::TabJob;
use crate::table_tab::{Conditions, Kept, TableTab};

use super::{Tab, TabId, TabKind, Workspace};

impl Workspace {
    pub fn active_table(&self) -> Option<&TableTab> {
        self.active()?.as_table()
    }

    pub fn active_table_mut(&mut self) -> Option<&mut TableTab> {
        self.active_mut()?.as_table_mut()
    }

    /// Shows the rows of `object` in the preview tab: a table tab already showing it is chosen,
    /// else the preview tab or an untouched, empty query tab shows it in place, else a new tab.
    pub fn open_object(&mut self, kind: ObjectKind, object: &ObjectRef) {
        self.sidebar.select_object(kind, object);
        if let Some(id) = self.tab_showing(object) {
            self.active_tab = Some(id);
            return;
        }
        let place = self
            .preview_tab()
            .or_else(|| self.active_tab.filter(|&id| self.is_blank(id)));
        self.show_table(kind, object, true, place, None);
    }

    /// Shows the rows of `object` that `conditions` let through, whatever filter the table had
    /// before: a tab that already shows just those is chosen, else a preview tab shows them, else a new
    /// tab. The tab in front is where the user came from, so it stays, and is kept.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "following a foreign key is the first to open a filtered table")
    )]
    pub fn open_filtered(&mut self, kind: ObjectKind, object: &ObjectRef, conditions: Conditions) {
        self.sidebar.select_object(kind, object);
        let shows = |tab: &&Tab| {
            tab.as_table()
                .is_some_and(|t| t.object == *object && t.conditions() == conditions)
        };
        if let Some(id) = self.tabs.iter().find(shows).map(|tab| tab.id) {
            self.active_tab = Some(id);
            return;
        }
        if let Some(front) = self.active_tab {
            self.keep_tab(front);
        }
        let place = self
            .preview_tab()
            .or_else(|| self.active_tab.filter(|&id| self.is_blank(id)));
        self.show_table(kind, object, true, place, Some(Kept::applying(conditions)));
    }

    /// Shows the rows of `object` in a new tab that no other open replaces.
    pub fn open_object_in_new_tab(&mut self, kind: ObjectKind, object: &ObjectRef) {
        self.sidebar.select_object(kind, object);
        let place = self.active_tab.filter(|&id| self.is_blank(id));
        self.show_table(kind, object, false, place, None);
    }

    /// Makes the preview tab `id` one that the next table opened leaves alone.
    pub fn keep_tab(&mut self, id: TabId) {
        if let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) {
            table.preview = false;
        }
    }

    /// Shows `object` in a new table tab at `place`, or after the others. A blank query tab
    /// lends the table its id; a preview tab's id goes with it, so nothing it still sends reaches
    /// the table. It is filtered by `filter`, or as the table was last.
    fn show_table(
        &mut self,
        kind: ObjectKind,
        object: &ObjectRef,
        preview: bool,
        place: Option<TabId>,
        filter: Option<Kept>,
    ) {
        let id = match place {
            Some(blank) if self.is_blank(blank) => blank,
            _ => self.next_id(),
        };
        let mut table = TableTab::new(
            kind,
            object.clone(),
            self.source.driver.dialect(),
            u64::from(self.prefs.get().table_page_size),
        );
        table.preview = preview;
        if let Some(filter) = filter.or_else(|| self.filters.get(object).cloned()) {
            table.restore_filter(filter);
        }
        let tab = Tab {
            id,
            title: object.name.clone(),
            kind: TabKind::Table(Box::new(table)),
        };
        match place.and_then(|old| self.index_of(old).map(|index| (old, index))) {
            Some((old, index)) => {
                self.keep_draft(index);
                self.sessions.close_tab(old);
                self.tabs[index] = tab;
            }
            None => self.tabs.push(tab),
        }
        self.active_tab = Some(id);
        self.table_do(id, TableTab::open);
    }

    /// Keeps a filter that was typed but not applied for the next time its table is opened, before
    /// another table takes the tab at `index`. One kept before goes when the user took it back.
    fn keep_draft(&mut self, index: usize) {
        let table = self.tabs.get(index).and_then(Tab::as_table);
        let Some(table) = table else { return };
        let taken_back = || {
            let kept = self.filters.get(&table.object);
            kept.is_some_and(|kept| kept.is_draft_over(&table.conditions()))
        };
        if table.filter_is_changed() || taken_back() {
            self.filters.insert(table.object.clone(), table.kept_filter());
        }
    }

    fn tab_showing(&self, object: &ObjectRef) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|tab| tab.as_table().is_some_and(|t| t.object == *object))
            .map(|tab| tab.id)
    }

    fn preview_tab(&self) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|tab| tab.as_table().is_some_and(|t| t.preview))
            .map(|tab| tab.id)
    }

    /// Asks the table tab `id` to do something and sends what that needs to its session.
    pub fn table_do(&mut self, id: TabId, act: impl FnOnce(&mut TableTab, TabId) -> Vec<TabJob>) {
        let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) else {
            return;
        };
        let jobs = act(table, id);
        self.submit(id, jobs);
        self.drain();
    }

    /// [`Workspace::table_do`] on the active tab.
    pub fn active_table_do(&mut self, act: impl FnOnce(&mut TableTab, TabId) -> Vec<TabJob>) {
        if let Some(id) = self.active_tab {
            self.table_do(id, act);
        }
    }

    /// Reads again the tables that changed on the server and have no edits left to lose.
    pub fn read_outdated_tables(&mut self) {
        let is_due = |tab: &&Tab| tab.as_table().is_some_and(TableTab::is_due_again);
        let due: Vec<TabId> = self.tabs.iter().filter(is_due).map(|tab| tab.id).collect();
        for id in due {
            self.table_do(id, TableTab::read_outdated);
        }
    }

    /// [`Workspace::active_table_do`] for what the user does to the filter, which the table keeps for
    /// the next time it is opened.
    pub fn filter_do(&mut self, act: impl FnOnce(&mut TableTab, TabId) -> Vec<TabJob>) {
        self.active_table_do(act);
        if let Some((object, filter)) = self.active_table().map(|t| (t.object.clone(), t.kept_filter())) {
            self.filters.insert(object, filter);
        }
    }

    /// Hands `jobs` to the session of the tab `id`, in order.
    pub(super) fn submit(&mut self, id: TabId, jobs: Vec<TabJob>) {
        for job in jobs {
            let is_commit = matches!(job, TabJob::Apply(_));
            let is_count = matches!(job, TabJob::Count(_));
            let lookup = match &job {
                TabJob::Lookup(lookup) => Some(lookup.job),
                _ => None,
            };
            if let Err(err) = self.sessions.submit(job)
                && let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut)
            {
                if let Some(lookup) = lookup {
                    table.looked_up(lookup, Err(err.to_string()));
                    return;
                }
                if is_commit {
                    table.commit_not_sent(id, &err);
                    return;
                }
                if !is_count {
                    table.let_commit_go();
                }
                table.worker_failed(err);
                return;
            }
        }
    }

    /// Opens a query tab holding the SQL of the active table tab's page.
    pub fn open_table_sql(&mut self) {
        let Some(sql) = self.active_table().and_then(TableTab::sql) else {
            return;
        };
        self.open_query_with(sql);
    }
}
