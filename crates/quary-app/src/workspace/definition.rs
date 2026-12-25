//! How the workspace opens the definition of a view, a routine or a trigger in a query tab, and the
//! template of a new one.

use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{DefinitionTarget, Load};
use rune::{LiveRegion, Tx};

use crate::query_tab::QueryTab;
use crate::session::DefinitionJob;

use super::{Tab, TabId, TabKind, Workspace};

/// The schema a new object goes in when no row of the sidebar says which, if the database has it.
const USUAL_SCHEMA: &str = "public";

impl Workspace {
    /// Shows the definition of `target`: the tab that already holds it, else an untouched, empty
    /// query tab in place, else a new tab.
    pub fn open_definition(&mut self, target: DefinitionTarget) {
        if let Some(id) = self.tab_defining(&target, false) {
            self.active_tab = Some(id);
            self.read_definition(id);
            return;
        }
        let place = self.active_tab.filter(|&id| self.is_blank(id));
        let title = target.name().to_owned();
        let id = self.show_query(title, QueryTab::editing(target), place);
        self.read_definition(id);
    }

    /// The tab that holds the definition of `target`: the edited one, or the server's version that
    /// stands beside it.
    fn tab_defining(&self, target: &DefinitionTarget, server_version: bool) -> Option<TabId> {
        let defines = |tab: &&Tab| {
            tab.as_query()
                .and_then(|q| q.definition.as_deref())
                .filter(|definition| definition.is_server_version() == server_version)
                .and_then(|definition| definition.target())
                .is_some_and(|other| other.is_same(target))
        };
        self.tabs.iter().find(defines).map(|tab| tab.id)
    }

    /// Shows the definition the active tab edits as the server has it now, in a tab of its own: the
    /// one that showed it before, unless that one was edited since.
    pub fn open_server_definition(&mut self) {
        let target = self
            .active_query()
            .and_then(|q| q.definition.as_deref()?.target())
            .cloned();
        let Some(target) = target else { return };
        let title = format!("{} (server)", target.name());
        let place = self
            .tab_defining(&target, true)
            .filter(|&id| self.tab(id).is_some_and(|tab| !tab.asks_before_closing()));
        let id = self.show_query(title, QueryTab::server_version(target), place);
        self.read_definition(id);
    }

    /// Has VoiceOver say why a run was held back or refused.
    pub fn say(&mut self, tx: &mut Tx) {
        for query in self.tabs.iter_mut().filter_map(Tab::as_query_mut) {
            if let Some(text) = query.take_unsaid() {
                tx.announce(text, LiveRegion::Assertive);
            }
        }
    }

    /// Reads the catalog again once what the tab `id` changed in the schema shows to every session,
    /// and names the tab after the object it created.
    pub(super) fn follow_definition(&mut self, id: TabId) {
        let query = self.tab_mut(id).and_then(Tab::as_query_mut);
        if query.is_some_and(QueryTab::take_schema_change) {
            self.name_after_definition(id);
            self.refresh_catalog();
        }
    }

    /// Names the tab `id` after the object it defines, which a new one gets when it is created.
    fn name_after_definition(&mut self, id: TabId) {
        let Some(tab) = self.tab_mut(id) else { return };
        let name = tab
            .as_query()
            .and_then(|q| q.definition.as_deref())
            .filter(|definition| !definition.is_server_version())
            .and_then(|definition| definition.target())
            .map(|target| target.name().to_owned());
        if let Some(name) = name {
            tab.title = name;
        }
    }

    /// Opens a tab with the statement that creates a new object of `kind`, in the schema of the row
    /// the sidebar's cursor is on.
    pub fn new_definition(&mut self, kind: ObjectKind) {
        let name = if kind.is_view() { "new_view" } else { "new_function" };
        let object = ObjectRef::new(self.schema_for_new().as_deref(), name);
        let Some(template) = self.source.driver.dialect().create_template(kind, &object) else {
            return;
        };
        let title = if kind.is_view() { "New View" } else { "New Function" };
        let place = self.active_tab.filter(|&id| self.is_blank(id));
        self.show_query(title.to_owned(), QueryTab::creating(kind, template), place);
    }

    /// Whether the database has a statement that creates an object of `kind`.
    pub fn can_create(&self, kind: ObjectKind) -> bool {
        let dialect = self.source.driver.dialect();
        dialect.create_template(kind, &ObjectRef::new(None, "x")).is_some()
    }

    fn schema_for_new(&self) -> Option<String> {
        if let Some(schema) = self.sidebar.target().and_then(|node| node.schema()) {
            return Some(schema.to_owned());
        }
        let schemas = self.catalog.schemas().and_then(Load::loaded)?;
        let usual = schemas.iter().find(|schema| schema.name == USUAL_SCHEMA);
        usual.or(schemas.first()).map(|schema| schema.name.clone())
    }

    /// Shows `query` in a tab of its own at `place`, or after the others.
    fn show_query(&mut self, title: String, query: QueryTab, place: Option<TabId>) -> TabId {
        let id = place.unwrap_or_else(|| self.next_id());
        let tab = Tab {
            id,
            title,
            kind: TabKind::Query(Box::new(query)),
        };
        match place.and_then(|id| self.index_of(id)) {
            Some(index) => {
                self.sessions.close_tab(id);
                self.tabs[index] = tab;
            }
            None => self.tabs.push(tab),
        }
        self.active_tab = Some(id);
        id
    }

    /// Reads the definition the tab `id` edits, when it was not read yet or failed to be.
    pub(super) fn read_definition(&mut self, id: TabId) {
        let job = self
            .tab_mut(id)
            .and_then(Tab::as_query_mut)
            .and_then(|q| q.read_definition(id));
        if let Some(job) = job {
            self.send_definition(id, job);
        }
    }

    fn send_definition(&mut self, id: TabId, job: DefinitionJob) {
        if let Err(err) = self.sessions.definition(job)
            && let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut)
        {
            query.definition_worker_failed(err);
        }
        self.drain();
    }

    /// Reads what the server has of the definition the active tab edits, to take the place of the
    /// text in the editor.
    pub fn load_server_definition(&mut self) {
        let Some(id) = self.active_tab else { return };
        if let Some(job) = self.active_query_mut().and_then(|q| q.reload_definition(id)) {
            self.send_definition(id, job);
        }
    }

    /// Reads the active tab's definition again after it failed.
    pub fn retry_definition(&mut self) {
        if let Some(id) = self.active_tab {
            self.read_definition(id);
        }
    }

    /// Runs what the active tab held back, now that the user has read why.
    pub fn run_anyway(&mut self) {
        let flavor = self.source.driver.dialect().flavor();
        let Some(id) = self.active_tab else { return };
        if let Some(job) = self.active_query_mut().and_then(|q| q.run_anyway(id, flavor)) {
            self.send_run(id, job);
        }
    }
}
