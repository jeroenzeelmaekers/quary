//! States of the sidebar the headless scenes show, on a connected demo workspace.

use quary_core::schema::{SchemaInfo, SchemaObject};

use crate::demo::many_tables;
use crate::workspace::Workspace;

use super::outline::{Group, group_id, schema_id};

/// How many tables the large scene lists.
pub const MANY: usize = 5_000;

/// Both schemas open, with their tables, views and procedures.
pub fn populated(w: &mut Workspace) {
    for id in [
        schema_id("audit"),
        group_id(Some("audit"), Group::Procedures),
        group_id(Some("public"), Group::Views),
        group_id(Some("public"), Group::MaterializedViews),
    ] {
        w.sidebar_toggled(&id, true);
    }
}

/// The `audit` schema opened while what it holds is still on its way.
pub fn loading(w: &mut Workspace) {
    let id = schema_id("audit");
    w.sidebar.toggled(&id, true);
    let _in_flight = w.catalog.load_objects(Some("audit"));
    w.sidebar.rebuild(&w.catalog);
}

/// The filter field holding `query`.
pub fn filtered(w: &mut Workspace, query: &str) {
    w.sidebar.filter = rune::TextEdit::new(query);
    w.sidebar_filtered();
}

/// One schema of [`MANY`] tables, as a large database shows them.
pub fn large(w: &mut Workspace) {
    only_public(w, many_tables("public", MANY));
}

/// A database that holds nothing yet.
pub fn no_tables(w: &mut Workspace) {
    w.tables.clear();
    only_public(w, Vec::new());
}

/// Swaps the catalog for one schema of `objects`.
fn only_public(w: &mut Workspace, objects: Vec<SchemaObject>) {
    w.catalog.refresh();
    let schemas = vec![SchemaInfo {
        name: "public".to_owned(),
        owner: None,
        comment: None,
        search_order: Some(1),
    }];
    if let Some(ticket) = w.catalog.load_schemas() {
        w.catalog.store_schemas(ticket, Ok(schemas));
    }
    if let Some(ticket) = w.catalog.load_objects(Some("public")) {
        w.catalog.store_objects(ticket, Some("public"), Ok(objects));
    }
    w.sidebar.rebuild(&w.catalog);
}
