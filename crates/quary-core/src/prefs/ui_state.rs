use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value;

use super::document::{Document, Fields, Migration, Object, Stored, text, texts};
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
    /// columns the table no longer has are skipped and columns it gained come last. When every
    /// column it has now is hidden, all are shown.
    pub fn arrange<'a>(&self, columns: &[&'a str]) -> Vec<&'a str> {
        let ordered = self.ordered(columns);
        let shown: Vec<&str> = ordered
            .iter()
            .copied()
            .filter(|column| !self.hidden_columns.contains(*column))
            .collect();
        if shown.is_empty() { ordered } else { shown }
    }

    /// All of the table's current `columns` in display order, the hidden ones too.
    pub fn ordered<'a>(&self, columns: &[&'a str]) -> Vec<&'a str> {
        let mut unplaced: HashSet<&'a str> = columns.iter().copied().collect();
        let mut ordered: Vec<&'a str> = self
            .column_order
            .iter()
            .filter_map(|wanted| unplaced.take(wanted.as_str()))
            .collect();
        ordered.extend(columns.iter().copied().filter(|column| unplaced.contains(column)));
        ordered
    }

    /// Hides `hidden` out of the table's current `columns`. Does nothing, and says so, when none
    /// of them is shown or no column would be left.
    pub fn hide(&mut self, columns: &[&str], hidden: &[&str]) -> bool {
        let shown = self.arrange(columns);
        let left = shown.iter().filter(|column| !hidden.contains(column)).count();
        if left == 0 || left == shown.len() {
            return false;
        }
        self.hidden_columns.retain(|column| !shown.contains(&column.as_str()));
        self.hidden_columns.extend(
            shown
                .iter()
                .filter(|column| hidden.contains(column))
                .map(|column| (*column).to_owned()),
        );
        true
    }

    /// Shows the hidden `column` where it was. Says whether it was hidden.
    pub fn show(&mut self, column: &str) -> bool {
        self.hidden_columns.remove(column)
    }

    /// Shows every column. Says whether one was hidden.
    pub fn show_all(&mut self) -> bool {
        !std::mem::take(&mut self.hidden_columns).is_empty()
    }

    /// Moves `column` to the place of `target`, which makes room on the side `column` came from.
    /// Says whether the order changed. An order that is the table's own again is forgotten, so a
    /// column the table gains later takes its own place.
    pub fn move_to(&mut self, columns: &[&str], column: &str, target: &str) -> bool {
        let mut order = self.ordered(columns);
        let at = |name: &str| order.iter().position(|placed| *placed == name);
        let (Some(from), Some(to)) = (at(column), at(target)) else {
            return false;
        };
        if from == to {
            return false;
        }
        let moved = order.remove(from);
        order.insert(to, moved);
        self.column_order = if order == columns {
            Vec::new()
        } else {
            order.into_iter().map(str::to_owned).collect()
        };
        true
    }

    /// Forgets the widths, the hidden columns and the order. Says whether there were any.
    pub fn reset(&mut self) -> bool {
        let unknown = std::mem::take(&mut self.unknown);
        let before = std::mem::take(self);
        self.unknown = unknown;
        !before.is_empty()
    }

    /// Forgets what is remembered about columns the table no longer has, and that columns are
    /// hidden when that would leave none.
    pub fn retain_columns(&mut self, columns: &[&str]) {
        let exists = |column: &String| columns.contains(&column.as_str());
        self.column_widths.retain(|column, _| exists(column));
        self.hidden_columns.retain(exists);
        self.column_order.retain(exists);
        if columns.iter().all(|column| self.hidden_columns.contains(*column)) {
            self.hidden_columns.clear();
        }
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

/// Lists of objects, by database.
type Objects = BTreeMap<String, Vec<ObjectRef>>;

/// What the interface remembers about one saved connection. Objects are remembered by database,
/// as a connection can open several that hold objects of the same name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnectionState {
    tables: BTreeMap<String, Tables>,
    pinned: Objects,
    recent: Objects,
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

fn read_objects(databases: Object) -> Objects {
    databases
        .into_iter()
        .filter_map(|(database, objects)| match objects {
            Value::Array(objects) => Some((database, objects.into_iter().filter_map(read_object_ref).collect())),
            _ => None,
        })
        .collect()
}

fn write_objects(databases: &Objects) -> Value {
    let databases: Object = databases
        .iter()
        .filter(|(_, objects)| !objects.is_empty())
        .map(|(database, objects)| (database.clone(), write_object_refs(objects)))
        .collect();
    Value::Object(databases)
}

fn listed<'a>(objects: &'a Objects, database: &str) -> &'a [ObjectRef] {
    objects.get(database).map_or(&[], Vec::as_slice)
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
    /// How many recently opened objects are remembered per database.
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

    /// The pinned objects of `database`, in the order they were pinned.
    pub fn pinned(&self, database: &str) -> &[ObjectRef] {
        listed(&self.pinned, database)
    }

    pub fn is_pinned(&self, database: &str, object: &ObjectRef) -> bool {
        self.pinned(database).contains(object)
    }

    pub fn pin(&mut self, database: &str, object: &ObjectRef) {
        if !self.is_pinned(database, object) {
            self.pinned.entry(database.to_owned()).or_default().push(object.clone());
        }
    }

    pub fn unpin(&mut self, database: &str, object: &ObjectRef) {
        if let Some(pinned) = self.pinned.get_mut(database) {
            pinned.retain(|pinned| pinned != object);
        }
    }

    /// The recently opened objects of `database`, latest first.
    pub fn recent(&self, database: &str) -> &[ObjectRef] {
        listed(&self.recent, database)
    }

    /// Records that an object of `database` was opened just now.
    pub fn opened(&mut self, database: &str, object: &ObjectRef) {
        let recent = self.recent.entry(database.to_owned()).or_default();
        recent.retain(|recent| recent != object);
        recent.insert(0, object.clone());
        recent.truncate(Self::RECENT_LIMIT);
    }

    /// Forgets how the grids of the tables of `database` looked that `keep` turns down. Pinned and
    /// recent objects stay: a table that is away for a moment, or on another server under the same
    /// connection, takes no choice of the user with it.
    pub fn retain_tables(&mut self, database: &str, keep: impl Fn(&ObjectRef) -> bool) {
        for (schema, names) in self.tables.get_mut(database).into_iter().flatten() {
            names.retain(|name, _| keep(&object_at(schema, name)));
        }
        self.normalize();
    }

    /// Whether there is nothing worth storing.
    pub fn is_empty(&self) -> bool {
        self.tables
            .values()
            .flat_map(BTreeMap::values)
            .flat_map(BTreeMap::values)
            .all(TableState::is_empty)
            && self.pinned.values().all(Vec::is_empty)
            && self.recent.values().all(Vec::is_empty)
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
        for objects in [&mut self.pinned, &mut self.recent] {
            objects.values_mut().for_each(unrepeat);
            objects.retain(|_, objects| !objects.is_empty());
        }
        for recent in self.recent.values_mut() {
            recent.truncate(Self::RECENT_LIMIT);
        }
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
            pinned: read_objects(fields.take_object(PINNED)),
            recent: read_objects(fields.take_object(RECENT)),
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
        put_filled(&mut object, PINNED, write_objects(&self.pinned));
        put_filled(&mut object, RECENT, write_objects(&self.recent));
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

/// What the interface remembers, most of it per saved connection id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiState {
    /// Whether the welcome window's introduction was dismissed. Only stored once it was.
    pub intro_dismissed: bool,
    connections: BTreeMap<ConnectionId, ConnectionState>,
    /// The connections deleted in this run, whose entries leave the file whole.
    forgotten: BTreeSet<ConnectionId>,
    unknown: Object,
}

const CONNECTIONS: &str = "connections";
const INTRO_DISMISSED: &str = "intro_dismissed";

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
            self.forgotten.remove(id);
            self.connections.insert(id.clone(), state);
        }
    }

    /// Changes what is remembered about one table of a connection and leaves the rest as it is.
    /// Says whether that changed anything.
    pub fn update_table(
        &mut self,
        id: &ConnectionId,
        database: &str,
        table: &ObjectRef,
        change: impl FnOnce(&mut TableState),
    ) -> bool {
        let remembered = self.connection(id).and_then(|c| c.table(database, table));
        let before = remembered.cloned().unwrap_or_default();
        let mut next = before.clone();
        change(&mut next);
        next.normalize();
        if next == before {
            return false;
        }
        if !next.is_empty() {
            self.forgotten.remove(id);
            *self
                .connections
                .entry(id.clone())
                .or_default()
                .table_mut(database, table) = next;
        } else if let Some(connection) = self.connections.get_mut(id) {
            *connection.table_mut(database, table) = next;
            connection.normalize();
            if connection.is_empty() {
                self.connections.remove(id);
            }
        }
        true
    }

    /// Forgets a connection, when it is deleted, also what a file read later says about it. Says
    /// whether anything was remembered.
    pub fn forget_connection(&mut self, id: &ConnectionId) -> bool {
        self.forgotten.insert(id.clone());
        self.connections.remove(id).is_some()
    }

    /// Whether the file holds an entry for a connection, readable or not.
    pub fn is_stored(id: &ConnectionId, stored: &Stored) -> bool {
        stored.holds(CONNECTIONS, id.as_str())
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
        let entries = fields.take_object(CONNECTIONS);
        let forgotten = entries
            .iter()
            .filter(|(_, connection)| connection.is_null())
            .filter_map(|(id, _)| ConnectionId::parse(id).ok())
            .collect();
        let connections = entries
            .into_iter()
            .filter_map(|(id, connection)| match (ConnectionId::parse(&id), connection) {
                (Ok(id), Value::Object(connection)) => Some((id, ConnectionState::from_object(connection))),
                _ => None,
            })
            .filter(|(_, connection)| !connection.is_empty())
            .collect();
        UiState {
            intro_dismissed: fields.take(INTRO_DISMISSED).unwrap_or_default(),
            connections,
            forgotten,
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
            .chain(self.forgotten.iter().map(|id| (id.to_string(), Value::Null)))
            .collect();
        object.insert(CONNECTIONS.to_owned(), Value::Object(connections));
        if self.intro_dismissed {
            object.insert(INTRO_DISMISSED.to_owned(), Value::Bool(true));
        }
        object
    }
}

#[cfg(test)]
#[path = "ui_state_tests.rs"]
mod tests;
