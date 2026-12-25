//! What the workspace reads of its database's catalog for the sidebar, on the metadata session,
//! and which sidebar row opens in a tab.

use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::Load;

use crate::session::{Describe, Described};
use crate::sidebar::Node;

use super::{Conn, Tab, TabId, Workspace};

impl Workspace {
    /// Starts the loads the sidebar needs and have not started, then builds its tree again. One that
    /// failed stays as it is, until a refresh or a new connection asks again.
    pub fn sync_sidebar(&mut self) {
        if matches!(self.conn, Conn::Ready(_)) {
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
            self.described(match describe {
                Describe::Schemas(ticket) => Described::Schemas(ticket, Err(DbError::new(err.to_string()))),
                Describe::Objects(ticket, schema) => {
                    Described::Objects(ticket, schema, Err(DbError::new(err.to_string())))
                }
            });
        }
    }

    /// Stores what the metadata session read and shows it.
    pub(super) fn described(&mut self, answer: Described) {
        match answer {
            Described::Schemas(ticket, result) => self.catalog.store_schemas(ticket, result),
            Described::Objects(ticket, schema, result) => self.catalog.store_objects(ticket, schema.as_deref(), result),
        }
        self.sync_sidebar();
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

    /// Opens the sidebar's row `id`: an object with rows shows in the preview tab.
    pub fn open_node(&mut self, id: &str) {
        if let Some((kind, object)) = self.openable_node(id) {
            self.open_object(kind, &object);
        }
    }

    /// Opens the sidebar's row `id` in a new tab that no other open replaces, as ⌘ does.
    pub fn open_node_in_new_tab(&mut self, id: &str) {
        if let Some((kind, object)) = self.openable_node(id) {
            self.open_object_in_new_tab(kind, &object);
        }
    }

    fn openable_node(&self, id: &str) -> Option<(ObjectKind, ObjectRef)> {
        match self.sidebar.tree.get(id) {
            Some(Node::Object(object)) if object.kind.has_rows() => Some((object.kind, object.object.clone())),
            _ => None,
        }
    }

    /// Whether the tab `id` is an untouched, empty query tab, which a table may show in place.
    pub(super) fn is_blank(&self, id: TabId) -> bool {
        self.tab(id)
            .filter(|tab| !tab.asks_before_closing())
            .and_then(Tab::as_query)
            .is_some_and(|q| q.sql.text.is_empty() && !q.output.has_messages())
    }
}
