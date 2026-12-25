//! What the workspace reads of its database's catalog for the sidebar, on the metadata session,
//! and which sidebar row opens in a tab.

use quary_core::complete::Wanted;
use quary_core::error::DbError;
use quary_core::schema::{DefinitionTarget, Load, SchemaObject};

use crate::query_tab::suggest;
use crate::session::{Describe, Described};
use crate::sidebar::Node;

use super::{Tab, TabId, Workspace};

impl Workspace {
    /// Starts the loads the sidebar needs and have not started, then builds its tree again. One that
    /// failed stays as it is, until a refresh or a new connection asks again.
    pub fn sync_sidebar(&mut self) {
        if self.conn.is_ready() {
            self.sidebar.seed(&self.catalog);
            if self.catalog.has_schemas()
                && self.catalog.schemas().is_none()
                && let Some(ticket) = self.catalog.load_schemas()
            {
                self.describe(Describe::Schemas(ticket));
            }
            for schema in self.wanted() {
                if let Some(ticket) = self.catalog.load_objects(schema.as_deref()) {
                    self.describe(Describe::Objects(ticket, schema));
                }
            }
        }
        self.sidebar.rebuild(&self.catalog);
        self.drain();
    }

    /// The schemas whose objects should load now: the ones the sidebar shows, and every one while no
    /// tables are known, since a closed schema may hold some.
    fn wanted(&self) -> Vec<Option<String>> {
        let mut wanted = self.sidebar.wanted(&self.catalog);
        if self.tables.is_empty() {
            for schema in self.schema_names().unwrap_or_default() {
                if self.catalog.objects(schema.as_deref()).is_none() && !wanted.contains(&schema) {
                    wanted.push(schema);
                }
            }
        }
        wanted
    }

    /// The database's schemas once they are read; `None` stands for the whole of one without any.
    fn schema_names(&self) -> Option<Vec<Option<String>>> {
        if !self.catalog.has_schemas() {
            return Some(vec![None]);
        }
        let schemas = self.catalog.schemas()?.loaded()?;
        Some(schemas.iter().map(|schema| Some(schema.name.clone())).collect())
    }

    fn describe(&mut self, describe: Describe) {
        if let Err(err) = self.sessions.describe(describe.clone()) {
            self.store(describe.failed(DbError::new(err.to_string())));
            suggest::loaded(self);
        }
    }

    /// Starts the loads the editor's suggestions lack. A table's structure is read on a session of
    /// its own, so the sidebar never waits for one.
    pub fn load_for_suggestions(&mut self, wanted: Vec<Wanted>) {
        if !self.conn.is_ready() {
            return;
        }
        for wanted in wanted {
            let describe = match wanted {
                Wanted::Objects(schema) => self
                    .catalog
                    .load_objects(schema.as_deref())
                    .map(|ticket| Describe::Objects(ticket, schema)),
                Wanted::Structure(table) => self
                    .catalog
                    .load_structure(&table)
                    .map(|ticket| Describe::Structure(ticket, table)),
            };
            if let Some(describe) = describe {
                self.describe(describe);
            }
        }
        self.drain();
    }

    /// Stores what was read of the catalog and shows it, in the sidebar and in open suggestions. A
    /// structure whose read was stopped counts as failed until those were looked up again, so that
    /// they don't ask for it at once.
    pub(super) fn described(&mut self, answer: Described) {
        let is_unread = matches!(answer, Described::Unread(..));
        let is_listed = matches!(answer, Described::Schemas(..) | Described::Objects(..));
        self.store(answer);
        if is_listed {
            self.sync_sidebar();
        }
        suggest::loaded(self);
        if is_unread {
            self.catalog.forget_failed_structures();
        }
    }

    fn store(&mut self, answer: Described) {
        match answer {
            Described::Schemas(ticket, result) => self.catalog.store_schemas(ticket, result),
            Described::Objects(ticket, schema, result) => self.catalog.store_objects(ticket, schema.as_deref(), result),
            Described::Structure(ticket, table, result) => {
                self.catalog.store_structure(ticket, &table, result.map(|read| *read))
            }
            Described::Unread(ticket, table) => {
                let stopped = DbError::new("another session took the connection");
                self.catalog.store_structure(ticket, &table, Err(stopped));
            }
        }
    }

    /// The database can be reached again: what could not be read is asked for once more.
    pub(super) fn reconnected(&mut self) {
        self.catalog.forget_failures();
        self.sync_sidebar();
        suggest::loaded(self);
    }

    /// The filter field changed: every schema loads while it holds a name to look for.
    pub fn sidebar_filtered(&mut self) {
        if self.sidebar.wanted(&self.catalog).is_empty() {
            self.sidebar.apply_filter();
        } else {
            self.sync_sidebar();
        }
    }

    /// The node `id` was opened or closed: a schema opened for the first time, or after it
    /// failed, loads what it holds.
    pub fn sidebar_toggled(&mut self, id: &str, open: bool) {
        self.sidebar.toggled(id, open);
        if !open {
            return;
        }
        if let Some(Node::Schema(schema)) = self.sidebar.tree.get(id) {
            let schema = schema.clone();
            if self
                .catalog
                .objects(Some(&schema))
                .is_some_and(|l| matches!(l, Load::Failed(_)))
            {
                self.refresh_schema(&schema);
                return;
            }
        }
        self.sync_sidebar();
    }

    /// Reads one schema's objects again.
    pub fn refresh_schema(&mut self, schema: &str) {
        self.catalog.refresh_schema(Some(schema));
        self.sync_sidebar();
    }

    /// Reads the whole catalog again.
    pub fn refresh_catalog(&mut self) {
        self.catalog.refresh();
        self.sync_sidebar();
    }

    /// Whether the database had no tables or views when the window connected, and none of its
    /// schemas holds one since. `false` until all of them are read.
    pub fn has_no_tables(&self) -> bool {
        let holds_none = |schema: &Option<String>| {
            let objects = self.catalog.objects(schema.as_deref()).and_then(Load::loaded);
            objects.is_some_and(|objects| !objects.iter().any(|object| object.kind.has_rows()))
        };
        self.tables.is_empty() && self.schema_names().is_some_and(|names| names.iter().all(holds_none))
    }

    /// Opens the sidebar's row `id`: an object with rows shows in the preview tab, a function or a
    /// procedure its definition.
    pub fn open_node(&mut self, id: &str) {
        match self.openable_node(id) {
            Some(object) if object.kind.is_routine() => self.open_definition(DefinitionTarget::Object(object)),
            Some(object) => self.open_object(object.kind, &object.object),
            None => {}
        }
    }

    /// Opens the sidebar's row `id` in a new tab that no other open replaces, as ⌘ does.
    pub fn open_node_in_new_tab(&mut self, id: &str) {
        match self.openable_node(id) {
            Some(object) if object.kind.is_routine() => self.open_definition(DefinitionTarget::Object(object)),
            Some(object) => self.open_object_in_new_tab(object.kind, &object.object),
            None => {}
        }
    }

    fn openable_node(&self, id: &str) -> Option<SchemaObject> {
        let object = self.sidebar.tree.get(id)?.object()?;
        (object.kind.has_rows() || object.kind.is_routine()).then(|| object.clone())
    }

    /// Whether the tab `id` is an untouched, empty query tab, which a table may show in place.
    pub(super) fn is_blank(&self, id: TabId) -> bool {
        self.tab(id)
            .filter(|tab| !tab.asks_before_closing())
            .and_then(Tab::as_query)
            .is_some_and(|q| q.definition.is_none() && q.sql.text.is_empty() && !q.output.has_messages())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use quary_core::capabilities::Capabilities;
    use quary_core::dialect::Dialect;
    use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session};
    use quary_core::object::DbObject;
    use quary_core::schema::{SchemaInfo, SchemaObject};
    use quary_core::session::Health;

    use super::*;
    use crate::demo::DemoDriver;
    use crate::session::Report;
    use crate::source::Source;
    use crate::workspace::{Conn, WorkspaceId};

    /// A demo that refuses to list its schemas, or what is in them, and counts how often it was asked.
    #[derive(Clone)]
    struct Refusing {
        lists_schemas: bool,
        asked: Arc<AtomicUsize>,
    }

    struct RefusingSession {
        demo: Box<dyn Session>,
        driver: Refusing,
    }

    impl Refusing {
        fn refusal(&self) -> DbError {
            self.asked.fetch_add(1, Ordering::Relaxed);
            DbError::new("permission denied")
        }
    }

    impl Driver for Refusing {
        fn kind(&self) -> DriverKind {
            DriverKind::Demo
        }

        fn dialect(&self) -> &'static dyn Dialect {
            DemoDriver.dialect()
        }

        fn capabilities(&self) -> Capabilities {
            DemoDriver.capabilities()
        }

        fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
            Ok(Box::new(RefusingSession {
                demo: DemoDriver.connect(target)?,
                driver: self.clone(),
            }))
        }
    }

    impl Session for RefusingSession {
        fn server_info(&mut self) -> Result<ServerInfo, DbError> {
            self.demo.server_info()
        }

        fn databases(&mut self) -> Result<Vec<String>, DbError> {
            self.demo.databases()
        }

        fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
            self.demo.objects()
        }

        fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
            if self.driver.lists_schemas {
                self.demo.schemas()
            } else {
                Err(self.driver.refusal())
            }
        }

        fn schema_objects(&mut self, _schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
            Err(self.driver.refusal())
        }

        fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
            self.demo.run(sql, options, sink)
        }

        fn canceller(&self) -> Box<dyn Cancel> {
            self.demo.canceller()
        }
    }

    /// A window on a demo that refuses, and how often it was asked for a list.
    fn refused(lists_schemas: bool) -> (Workspace, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let driver = Refusing {
            lists_schemas,
            asked: asked.clone(),
        };
        let source = Source::direct(Arc::new(driver), ConnectionTarget::default(), "Refusing");
        let mut w = Workspace::new(WorkspaceId(0), source, None);
        w.connect();
        (w, asked)
    }

    /// Why the sidebar has nothing under the schema `schema`, or nothing at all.
    fn failure<'a>(w: &'a Workspace, schema: &str) -> Option<&'a str> {
        match w.sidebar.tree.get(&format!("failed/{schema}")) {
            Some(Node::Failed(why)) => Some(why),
            _ => None,
        }
    }

    fn hear(w: &mut Workspace, health: Health) {
        w.receive(Report::Health {
            generation: w.sessions.generation(),
            health,
        });
    }

    #[test]
    fn schemas_that_cannot_be_listed_are_asked_for_once_until_a_refresh_or_a_new_connection() {
        let (mut w, asked) = refused(false);
        let asked = || asked.load(Ordering::Relaxed);
        assert!(matches!(w.conn, Conn::Ready(_)));
        assert_eq!((failure(&w, ""), asked()), (Some("permission denied"), 1));
        w.sync_sidebar();
        w.sidebar_filtered();
        hear(&mut w, Health::Connected);
        assert_eq!(asked(), 1, "nothing changed");
        w.refresh_catalog();
        assert_eq!((failure(&w, ""), asked()), (Some("permission denied"), 2));
        hear(&mut w, Health::Reconnecting);
        assert_eq!(asked(), 2);
        hear(&mut w, Health::Connected);
        assert_eq!((failure(&w, ""), asked()), (Some("permission denied"), 3));
        w.connect();
        assert_eq!((failure(&w, ""), asked()), (Some("permission denied"), 4));
    }

    #[test]
    fn a_schema_that_cannot_be_read_is_asked_for_once_until_a_new_connection() {
        let (mut w, asked) = refused(true);
        let asked = || asked.load(Ordering::Relaxed);
        assert_eq!((failure(&w, "public"), asked()), (Some("permission denied"), 1));
        w.sync_sidebar();
        assert_eq!(asked(), 1);
        hear(&mut w, Health::Reconnecting);
        hear(&mut w, Health::Connected);
        assert_eq!((failure(&w, "public"), asked()), (Some("permission denied"), 2));
    }

    #[test]
    fn a_worker_that_is_gone_is_said_in_the_sidebar_and_tried_again_only_when_asked() {
        let mut w = Workspace::new(WorkspaceId(0), Source::demo(), None);
        w.connect();
        w.sessions.lose_workers(true);
        w.refresh_catalog();
        assert_eq!(failure(&w, ""), Some("the session's worker thread stopped"));
        w.sync_sidebar();
        assert!(failure(&w, "").is_some());
        w.sessions.lose_workers(false);
        w.refresh_catalog();
        assert_eq!(failure(&w, ""), None);
        assert!(w.catalog.schemas().and_then(Load::loaded).is_some());

        w.sessions.lose_workers(true);
        w.refresh_schema("public");
        assert_eq!(failure(&w, "public"), Some("the session's worker thread stopped"));
    }
}
