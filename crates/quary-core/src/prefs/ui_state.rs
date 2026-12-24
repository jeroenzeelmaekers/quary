use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::document::{Document, Fields, Migration, Object, text, texts};
use crate::connection::ConnectionId;
use crate::object::ObjectRef;

/// What the interface remembers about one table's grid. Only what is set is stored, so an
/// absent key and an empty one mean the same.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableState {
    /// Column name to width in whole points, for the columns the user resized.
    pub column_widths: BTreeMap<String, f32>,
    pub hidden_columns: BTreeSet<String>,
    /// The columns the user arranged, first to last. Columns not listed follow in table order.
    pub column_order: Vec<String>,
    unknown: Object,
}

const COLUMN_WIDTHS: &str = "column_widths";
const HIDDEN_COLUMNS: &str = "hidden_columns";
const COLUMN_ORDER: &str = "column_order";

impl TableState {
    pub const COLUMN_WIDTH_RANGE: (f32, f32) = (24.0, 4_000.0);

    /// Whether there is nothing worth storing.
    pub fn is_empty(&self) -> bool {
        self.column_widths.is_empty()
            && self.hidden_columns.is_empty()
            && self.column_order.is_empty()
            && self.unknown.is_empty()
    }

    /// The columns to show, in display order, out of the table's current `columns`. Remembered
    /// columns the table no longer has are skipped and columns it gained come last.
    pub fn arrange<'a>(&self, columns: &[&'a str]) -> Vec<&'a str> {
        let arranged = self
            .column_order
            .iter()
            .filter_map(|wanted| columns.iter().copied().find(|column| *column == wanted.as_str()));
        let others = columns
            .iter()
            .copied()
            .filter(|column| !self.column_order.iter().any(|placed| placed.as_str() == *column));
        arranged
            .chain(others)
            .filter(|column| !self.hidden_columns.contains(*column))
            .collect()
    }

    /// Forgets what is remembered about columns the table no longer has.
    pub fn retain_columns(&mut self, columns: &[&str]) {
        let exists = |column: &String| columns.contains(&column.as_str());
        self.column_widths.retain(|column, _| exists(column));
        self.hidden_columns.retain(exists);
        self.column_order.retain(exists);
    }

    /// Brings widths into their range and drops repeated columns from the order.
    pub fn normalize(&mut self) {
        let (min, max) = Self::COLUMN_WIDTH_RANGE;
        self.column_widths.retain(|_, width| !width.is_nan());
        for width in self.column_widths.values_mut() {
            *width = width.round().clamp(min, max);
        }
        unrepeat(&mut self.column_order);
    }

    fn from_object(object: Object) -> TableState {
        let mut fields = Fields::new(object);
        let mut table = TableState {
            column_widths: fields
                .take_object(COLUMN_WIDTHS)
                .into_iter()
                .filter_map(|(column, width)| Some((column, width.as_f64()? as f32)))
                .collect(),
            hidden_columns: fields.take_texts(HIDDEN_COLUMNS).into_iter().collect(),
            column_order: fields.take_texts(COLUMN_ORDER),
            unknown: fields.rest(),
        };
        table.normalize();
        table
    }

    fn to_object(&self) -> Object {
        let mut object = self.unknown.clone();
        let widths = self
            .column_widths
            .iter()
            .map(|(column, width)| (column.clone(), Value::from(f64::from(*width))))
            .collect();
        put_filled(&mut object, COLUMN_WIDTHS, Value::Object(widths));
        put_filled(&mut object, HIDDEN_COLUMNS, texts(&self.hidden_columns));
        put_filled(&mut object, COLUMN_ORDER, texts(&self.column_order));
        object
    }
}

fn put_filled(object: &mut Object, key: &str, value: Value) {
    let empty = match &value {
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    };
    if !empty {
        object.insert(key.to_owned(), value);
    }
}

fn unrepeat<T: PartialEq + Clone>(items: &mut Vec<T>) {
    let mut seen: Vec<T> = Vec::with_capacity(items.len());
    items.retain(|item| {
        let first = !seen.contains(item);
        if first {
            seen.push(item.clone());
        }
        first
    });
}

/// One database's tables: schema to table name to what is remembered.
type Tables = BTreeMap<String, BTreeMap<String, TableState>>;

/// What the interface remembers about one saved connection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnectionState {
    /// By database, as a connection can open several that hold tables of the same name.
    tables: BTreeMap<String, Tables>,
    pinned: Vec<ObjectRef>,
    recent: Vec<ObjectRef>,
    /// The sidebar nodes left open, by the key the sidebar gives each node.
    pub expanded: BTreeSet<String>,
    unknown: Object,
}

const TABLES: &str = "tables";
const PINNED: &str = "pinned";
const RECENT: &str = "recent";
const EXPANDED: &str = "expanded";
const SCHEMA: &str = "schema";
const NAME: &str = "name";

fn schema_key(object: &ObjectRef) -> &str {
    object.schema.as_deref().unwrap_or("")
}

fn object_at(schema: &str, name: &str) -> ObjectRef {
    ObjectRef::new(Some(schema).filter(|schema| !schema.is_empty()), name)
}

fn read_object_ref(value: Value) -> Option<ObjectRef> {
    let Value::Object(mut fields) = value else {
        return None;
    };
    let name = text(fields.remove(NAME)?)?;
    let schema = match fields.remove(SCHEMA) {
        None | Some(Value::Null) => None,
        Some(schema) => Some(text(schema)?),
    };
    Some(ObjectRef { schema, name })
}

fn write_object_refs(objects: &[ObjectRef]) -> Value {
    let one = |object: &ObjectRef| {
        let mut fields = Object::new();
        if let Some(schema) = &object.schema {
            fields.insert(SCHEMA.to_owned(), Value::from(schema.clone()));
        }
        fields.insert(NAME.to_owned(), Value::from(object.name.clone()));
        Value::Object(fields)
    };
    Value::Array(objects.iter().map(one).collect())
}

impl ConnectionState {
    /// How many recently opened objects are remembered.
    pub const RECENT_LIMIT: usize = 20;

    /// What is remembered about a table of `database`, or `None` when nothing is.
    pub fn table(&self, database: &str, table: &ObjectRef) -> Option<&TableState> {
        self.tables.get(database)?.get(schema_key(table))?.get(&table.name)
    }

    /// What is remembered about a table of `database`, to change it. An entry left empty is not
    /// stored.
    pub fn table_mut(&mut self, database: &str, table: &ObjectRef) -> &mut TableState {
        self.tables
            .entry(database.to_owned())
            .or_default()
            .entry(schema_key(table).to_owned())
            .or_default()
            .entry(table.name.clone())
            .or_default()
    }

    /// The tables of `database` something is remembered about.
    pub fn tables(&self, database: &str) -> impl Iterator<Item = ObjectRef> {
        self.tables
            .get(database)
            .into_iter()
            .flatten()
            .flat_map(|(schema, names)| names.keys().map(move |name| object_at(schema, name)))
    }

    /// The pinned objects, in the order they were pinned.
    pub fn pinned(&self) -> &[ObjectRef] {
        &self.pinned
    }

    pub fn is_pinned(&self, object: &ObjectRef) -> bool {
        self.pinned.contains(object)
    }

    pub fn pin(&mut self, object: &ObjectRef) {
        if !self.is_pinned(object) {
            self.pinned.push(object.clone());
        }
    }

    pub fn unpin(&mut self, object: &ObjectRef) {
        self.pinned.retain(|pinned| pinned != object);
    }

    /// The recently opened objects, latest first.
    pub fn recent(&self) -> &[ObjectRef] {
        &self.recent
    }

    /// Records that an object was opened just now.
    pub fn opened(&mut self, object: &ObjectRef) {
        self.recent.retain(|recent| recent != object);
        self.recent.insert(0, object.clone());
        self.recent.truncate(Self::RECENT_LIMIT);
    }

    /// Forgets the tables `database` no longer has, once its objects are known.
    pub fn retain_tables(&mut self, database: &str, exists: impl Fn(&ObjectRef) -> bool) {
        for (schema, names) in self.tables.get_mut(database).into_iter().flatten() {
            names.retain(|name, _| exists(&object_at(schema, name)));
        }
        self.normalize();
    }

    /// Forgets the pinned and recent objects that no longer exist.
    pub fn retain_objects(&mut self, exists: impl Fn(&ObjectRef) -> bool) {
        self.pinned.retain(&exists);
        self.recent.retain(&exists);
        self.normalize();
    }

    /// Whether there is nothing worth storing.
    pub fn is_empty(&self) -> bool {
        self.tables
            .values()
            .flat_map(BTreeMap::values)
            .flat_map(BTreeMap::values)
            .all(TableState::is_empty)
            && self.pinned.is_empty()
            && self.recent.is_empty()
            && self.expanded.is_empty()
            && self.unknown.is_empty()
    }

    /// Brings every table into range, drops empty entries and repeats, and trims the recent list.
    pub fn normalize(&mut self) {
        for schemas in self.tables.values_mut() {
            for names in schemas.values_mut() {
                names.values_mut().for_each(TableState::normalize);
                names.retain(|_, table| !table.is_empty());
            }
            schemas.retain(|_, names| !names.is_empty());
        }
        self.tables.retain(|_, schemas| !schemas.is_empty());
        unrepeat(&mut self.pinned);
        unrepeat(&mut self.recent);
        self.recent.truncate(Self::RECENT_LIMIT);
    }

    fn from_object(object: Object) -> ConnectionState {
        let mut fields = Fields::new(object);
        let tables = fields
            .take_object(TABLES)
            .into_iter()
            .filter_map(|(database, schemas)| Some((database, read_tables(schemas)?)))
            .collect();
        let mut connection = ConnectionState {
            tables,
            pinned: fields
                .take_items(PINNED)
                .into_iter()
                .filter_map(read_object_ref)
                .collect(),
            recent: fields
                .take_items(RECENT)
                .into_iter()
                .filter_map(read_object_ref)
                .collect(),
            expanded: fields.take_texts(EXPANDED).into_iter().collect(),
            unknown: fields.rest(),
        };
        connection.normalize();
        connection
    }

    fn to_object(&self) -> Object {
        let mut object = self.unknown.clone();
        let tables = self
            .tables
            .iter()
            .map(|(database, schemas)| (database.clone(), write_tables(schemas)))
            .filter(|(_, schemas)| !schemas.is_empty())
            .map(|(database, schemas)| (database, Value::Object(schemas)))
            .collect();
        put_filled(&mut object, TABLES, Value::Object(tables));
        put_filled(&mut object, PINNED, write_object_refs(&self.pinned));
        put_filled(&mut object, RECENT, write_object_refs(&self.recent));
        put_filled(&mut object, EXPANDED, texts(&self.expanded));
        object
    }
}

fn read_tables(schemas: Value) -> Option<Tables> {
    let Value::Object(schemas) = schemas else {
        return None;
    };
    let tables = schemas
        .into_iter()
        .filter_map(|(schema, names)| match names {
            Value::Object(names) => Some((schema, read_schema(names))),
            _ => None,
        })
        .collect();
    Some(tables)
}

fn read_schema(names: Object) -> BTreeMap<String, TableState> {
    names
        .into_iter()
        .filter_map(|(name, table)| match table {
            Value::Object(table) => Some((name, TableState::from_object(table))),
            _ => None,
        })
        .collect()
}

fn write_tables(schemas: &Tables) -> Object {
    schemas
        .iter()
        .map(|(schema, names)| {
            let names: Object = names
                .iter()
                .filter(|(_, table)| !table.is_empty())
                .map(|(name, table)| (name.clone(), Value::Object(table.to_object())))
                .collect();
            (schema.clone(), names)
        })
        .filter(|(_, names)| !names.is_empty())
        .map(|(schema, names)| (schema, Value::Object(names)))
        .collect()
}

/// What the interface remembers, per saved connection id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiState {
    connections: BTreeMap<ConnectionId, ConnectionState>,
    unknown: Object,
}

const CONNECTIONS: &str = "connections";

impl UiState {
    /// What is remembered about a connection, or `None` when nothing is.
    pub fn connection(&self, id: &ConnectionId) -> Option<&ConnectionState> {
        self.connections.get(id)
    }

    /// Replaces what is remembered about a connection. An empty state removes its entry.
    pub fn set_connection(&mut self, id: &ConnectionId, mut state: ConnectionState) {
        state.normalize();
        if state.is_empty() {
            self.connections.remove(id);
        } else {
            self.connections.insert(id.clone(), state);
        }
    }

    /// Forgets a connection, when it is deleted. Says whether anything was remembered.
    pub fn forget_connection(&mut self, id: &ConnectionId) -> bool {
        self.connections.remove(id).is_some()
    }

    /// The connections something is remembered about.
    pub fn connection_ids(&self) -> impl Iterator<Item = &ConnectionId> {
        self.connections.keys()
    }
}

impl Document for UiState {
    const MIGRATIONS: &'static [Migration] = &[];

    fn from_object(object: Object) -> Self {
        let mut fields = Fields::new(object);
        let connections = fields
            .take_object(CONNECTIONS)
            .into_iter()
            .filter_map(|(id, connection)| match (ConnectionId::parse(&id), connection) {
                (Ok(id), Value::Object(connection)) => Some((id, ConnectionState::from_object(connection))),
                _ => None,
            })
            .filter(|(_, connection)| !connection.is_empty())
            .collect();
        UiState {
            connections,
            unknown: fields.rest(),
        }
    }

    fn to_object(&self) -> Object {
        let mut object = self.unknown.clone();
        let connections = self
            .connections
            .iter()
            .filter(|(_, connection)| !connection.is_empty())
            .map(|(id, connection)| (id.to_string(), Value::Object(connection.to_object())))
            .collect();
        object.insert(CONNECTIONS.to_owned(), Value::Object(connections));
        object
    }
}

#[cfg(test)]
#[path = "ui_state_tests.rs"]
mod tests;
