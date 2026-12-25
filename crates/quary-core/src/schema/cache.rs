use std::collections::HashMap;

use crate::error::DbError;
use crate::object::ObjectRef;
use crate::schema::{SchemaInfo, SchemaObject, TableStructure, changes_schema};
use crate::split::Flavor;

/// One piece of the catalog: asked for, there, or refused.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Loaded(T),
    Failed(DbError),
}

impl<T> Load<T> {
    pub fn loaded(&self) -> Option<&T> {
        match self {
            Load::Loaded(value) => Some(value),
            Load::Loading | Load::Failed(_) => None,
        }
    }
}

/// Proof that a load was started, handed back with its result. A result whose ticket predates
/// the last refresh is dropped, so a slow answer never brings back a stale catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "a load's result is stored only with the ticket that started it"]
pub struct Ticket {
    generation: u64,
}

/// What one workspace knows of its database's catalog. Each piece loads on first use and stays
/// until a refresh, asked for or after a statement that changes the schema.
#[derive(Clone, Debug, Default)]
pub struct SchemaCache {
    generation: u64,
    without_schemas: bool,
    schemas: Option<Load<Vec<SchemaInfo>>>,
    objects: HashMap<Option<String>, Load<Vec<SchemaObject>>>,
    structures: HashMap<ObjectRef, Load<TableStructure>>,
}

impl SchemaCache {
    /// Says whether the database has schemas, as its [`Capabilities`](crate::capabilities::Capabilities)
    /// do. Without them its objects are those of the schema `None`. A refresh keeps the answer.
    pub fn set_has_schemas(&mut self, has: bool) {
        self.without_schemas = !has;
    }

    pub fn has_schemas(&self) -> bool {
        !self.without_schemas
    }

    pub fn schemas(&self) -> Option<&Load<Vec<SchemaInfo>>> {
        self.schemas.as_ref()
    }

    /// The objects of `schema`, `None` for a database without namespaces.
    pub fn objects(&self, schema: Option<&str>) -> Option<&Load<Vec<SchemaObject>>> {
        self.objects.get(&schema.map(str::to_owned))
    }

    pub fn structure(&self, table: &ObjectRef) -> Option<&Load<TableStructure>> {
        self.structures.get(table)
    }

    /// A ticket to load the schema list, or `None` when it is loaded or loading.
    pub fn load_schemas(&mut self) -> Option<Ticket> {
        if self.schemas.as_ref().is_some_and(is_kept) {
            return None;
        }
        self.schemas = Some(Load::Loading);
        Some(self.ticket())
    }

    pub fn store_schemas(&mut self, ticket: Ticket, result: Result<Vec<SchemaInfo>, DbError>) {
        if self.is_current(ticket) {
            self.schemas = Some(finished(result));
        }
    }

    /// A ticket to load the objects of `schema`, or `None` when they are loaded or loading.
    pub fn load_objects(&mut self, schema: Option<&str>) -> Option<Ticket> {
        start(&mut self.objects, schema.map(str::to_owned)).then(|| self.ticket())
    }

    pub fn store_objects(&mut self, ticket: Ticket, schema: Option<&str>, result: Result<Vec<SchemaObject>, DbError>) {
        if self.is_current(ticket) {
            self.objects.insert(schema.map(str::to_owned), finished(result));
        }
    }

    /// A ticket to load the structure of `table`, or `None` when it is loaded or loading.
    pub fn load_structure(&mut self, table: &ObjectRef) -> Option<Ticket> {
        start(&mut self.structures, table.clone()).then(|| self.ticket())
    }

    pub fn store_structure(&mut self, ticket: Ticket, table: &ObjectRef, result: Result<TableStructure, DbError>) {
        if self.is_current(ticket) {
            self.structures.insert(table.clone(), finished(result));
        }
    }

    /// Forgets the structures that failed to load, so each may be tried once more.
    pub fn forget_failed_structures(&mut self) {
        self.structures.retain(|_, load| is_kept(load));
    }

    /// Whether any piece is still on its way.
    pub fn is_loading(&self) -> bool {
        self.schemas.as_ref().is_some_and(is_loading)
            || self.objects.values().any(is_loading)
            || self.structures.values().any(is_loading)
    }

    /// Forgets everything, so each piece loads again when next asked for.
    pub fn refresh(&mut self) {
        self.generation += 1;
        self.schemas = None;
        self.objects.clear();
        self.structures.clear();
    }

    /// Forgets what could not be read, so it loads again when next asked for.
    pub fn forget_failures(&mut self) {
        self.schemas = self.schemas.take().filter(is_kept);
        self.objects.retain(|_, load| is_kept(load));
        self.structures.retain(|_, load| is_kept(load));
    }

    /// Forgets the objects of one schema and the structures of its tables. Loads in flight
    /// elsewhere are forgotten too, since their tickets no longer count, and start again when
    /// next asked for.
    pub fn refresh_schema(&mut self, schema: Option<&str>) {
        self.generation += 1;
        if self.schemas.as_ref().is_some_and(is_loading) {
            self.schemas = None;
        }
        self.objects
            .retain(|kept, load| kept.as_deref() != schema && !is_loading(load));
        self.structures
            .retain(|table, load| table.schema.as_deref() != schema && !is_loading(load));
    }

    /// Refreshes everything when `sql`, which just ran through this workspace, may have changed
    /// the schema. Returns whether it did.
    pub fn after_statement(&mut self, sql: &str, flavor: Flavor) -> bool {
        let changed = changes_schema(sql, flavor);
        if changed {
            self.refresh();
        }
        changed
    }

    fn ticket(&self) -> Ticket {
        Ticket {
            generation: self.generation,
        }
    }

    fn is_current(&self, ticket: Ticket) -> bool {
        ticket.generation == self.generation
    }
}

fn is_kept<T>(load: &Load<T>) -> bool {
    !matches!(load, Load::Failed(_))
}

fn is_loading<T>(load: &Load<T>) -> bool {
    matches!(load, Load::Loading)
}

fn start<K: std::hash::Hash + Eq, T>(loads: &mut HashMap<K, Load<T>>, key: K) -> bool {
    if loads.get(&key).is_some_and(is_kept) {
        return false;
    }
    loads.insert(key, Load::Loading);
    true
}

fn finished<T>(result: Result<T, DbError>) -> Load<T> {
    match result {
        Ok(value) => Load::Loaded(value),
        Err(err) => Load::Failed(err),
    }
}
