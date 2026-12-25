use std::sync::{Arc, Mutex};

use quary_core::capabilities::Capabilities;
use quary_core::dialect::Dialect;
use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{Load, SchemaInfo, SchemaObject};

use super::*;
use crate::demo::DemoDriver;
use crate::session::fake::Server;

/// A database that had no tables when it was connected to, and holds what the test puts in it.
#[derive(Clone, Default)]
struct New(Arc<Mutex<Vec<SchemaObject>>>);

impl New {
    fn create(&self, schema: &str, name: &str, kind: ObjectKind) {
        let object = SchemaObject {
            object: ObjectRef::new(Some(schema), name),
            kind,
            estimated_rows: None,
            comment: None,
            arguments: None,
            returns: None,
        };
        self.0.lock().expect("no test panics with it").push(object);
    }

    fn open(&self) -> Workspace {
        let source = Source::direct(Arc::new(self.clone()), ConnectionTarget::default(), "New");
        let mut w = Workspace::new(WorkspaceId(0), source, None);
        w.connect();
        w
    }
}

struct NewSession(New, Box<dyn Session>);

impl Driver for New {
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
        Ok(Box::new(NewSession(self.clone(), DemoDriver.connect(target)?)))
    }
}

impl Session for NewSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.1.server_info()
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        self.1.databases()
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.1.schemas()
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        let objects = self.0.0.lock().expect("no test panics with it");
        let held = objects
            .iter()
            .filter(|object| object.object.schema.as_deref() == schema);
        Ok(held.cloned().collect())
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.1.run(sql, options, sink)
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        self.1.canceller()
    }
}

#[test]
fn a_database_has_no_tables_until_the_sidebar_reads_one() {
    let database = New::default();
    let mut w = database.open();
    assert!(w.has_no_tables());
    database.create("public", "total", ObjectKind::Function);
    w.refresh_catalog();
    assert!(w.has_no_tables(), "a function holds no rows");
    database.create("public", "orders", ObjectKind::Table);
    w.refresh_catalog();
    assert!(!w.has_no_tables());
}

#[test]
fn refreshing_finds_a_table_in_a_schema_that_is_closed_in_the_sidebar() {
    let database = New::default();
    let mut w = database.open();
    database.create("audit", "events", ObjectKind::Table);
    w.refresh_catalog();
    let mut shown = (0..w.sidebar.tree.visible_len()).filter_map(|row| w.sidebar.tree.visible_id(row));
    assert!(!shown.any(|id| id.ends_with("audit.events")), "audit is closed");
    assert!(!w.has_no_tables());
}

#[test]
fn schemas_a_server_refuses_to_list_are_not_asked_for_again_at_once() {
    let mut w = Workspace::new(WorkspaceId(0), Arc::new(Server::default()).source(), None);
    w.connect();
    assert!(matches!(w.conn, Conn::Ready(_)));
    assert!(matches!(w.catalog.schemas(), Some(Load::Failed(_))));
    w.sync_sidebar();
    assert!(matches!(w.catalog.schemas(), Some(Load::Failed(_))));
}

#[test]
fn a_database_is_not_said_to_have_no_tables_before_all_of_it_is_read() {
    let mut w = New::default().open();
    w.catalog.refresh();
    assert!(!w.has_no_tables());
    assert!(!Workspace::new(WorkspaceId(1), Source::demo(), None).has_no_tables());
}
