//! What the workspace reads of its database's catalog for the sidebar, on the metadata session,
//! and how the sidebar opens an object in a tab.

use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::Load;
use quary_core::split::RunScope;
use rune::TextEdit;

use crate::session::{Describe, Described};
use crate::sidebar::Node;

use super::{Conn, Tab, TabId, Workspace};

impl Workspace {
    /// Starts the loads the sidebar needs and have not started, then builds its tree again.
    pub fn sync_sidebar(&mut self) {
        if matches!(self.conn, Conn::Ready(_)) {
            self.sidebar.seed(&self.catalog);
            if let Some(ticket) = self.catalog.load_schemas() {
                self.describe(Describe::Schemas(ticket));
            }
            for schema in self.sidebar.wanted(&self.catalog) {
                if let Some(ticket) = self.catalog.load_objects(Some(&schema)) {
                    self.describe(Describe::Objects(ticket, Some(schema)));
                }
            }
        }
        self.sidebar.rebuild(&self.catalog);
        self.drain();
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

    /// Opens the sidebar's row `id`: an object with rows shows in a tab of its own.
    pub fn open_node(&mut self, id: &str) {
        if let Some(Node::Object(object)) = self.sidebar.tree.get(id)
            && object.kind.has_rows()
        {
            let (kind, object) = (object.kind, object.object.clone());
            self.open_object(kind, &object);
        }
    }

    /// Shows the rows of `object` in a new tab, so no tab's SQL is replaced; only an untouched,
    /// empty query tab is used in place. Until table tabs land (#30) the tab is a query tab that
    /// runs `SELECT *`.
    pub fn open_object(&mut self, kind: ObjectKind, object: &ObjectRef) {
        let id = match self.active_tab.filter(|&id| self.is_blank(id)) {
            Some(id) => id,
            None => self.open_query_tab(),
        };
        let sql = self.source.driver.dialect().select_all(object);
        let Some(tab) = self.tab_mut(id) else { return };
        let Some(query) = tab.as_query_mut() else { return };
        query.sql = TextEdit::new(sql);
        query.mark_saved();
        tab.title = object.name.clone();
        self.sidebar.select_object(kind, object);
        self.run(id, RunScope::All);
    }

    fn is_blank(&self, id: TabId) -> bool {
        self.tab(id)
            .filter(|tab| !tab.asks_before_closing())
            .and_then(Tab::as_query)
            .is_some_and(|q| q.sql.text.is_empty() && q.grid.columns.is_empty())
    }
}
