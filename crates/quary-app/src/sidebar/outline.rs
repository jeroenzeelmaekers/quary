//! The object tree as plain data: which nodes the catalog loaded so far makes, under which
//! parent, and the id each is known by. Pure, so it is tested without a window or a server.

use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{Load, SchemaCache, SchemaInfo, SchemaObject};

use crate::ui::icons::Icon;

/// The kinds of object the tree lists under each schema, in the order it lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Tables,
    Views,
    MaterializedViews,
    Functions,
    Procedures,
    Sequences,
    Types,
    Extensions,
}

impl Group {
    pub const ALL: [Group; 8] = [
        Group::Tables,
        Group::Views,
        Group::MaterializedViews,
        Group::Functions,
        Group::Procedures,
        Group::Sequences,
        Group::Types,
        Group::Extensions,
    ];

    pub fn of(kind: ObjectKind) -> Group {
        match kind {
            ObjectKind::Table | ObjectKind::PartitionedTable | ObjectKind::ForeignTable => Group::Tables,
            ObjectKind::View => Group::Views,
            ObjectKind::MaterializedView => Group::MaterializedViews,
            ObjectKind::Function => Group::Functions,
            ObjectKind::Procedure => Group::Procedures,
            ObjectKind::Sequence => Group::Sequences,
            ObjectKind::Enum | ObjectKind::Composite | ObjectKind::Domain => Group::Types,
            ObjectKind::Extension => Group::Extensions,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Group::Tables => "Tables",
            Group::Views => "Views",
            Group::MaterializedViews => "Materialized Views",
            Group::Functions => "Functions",
            Group::Procedures => "Procedures",
            Group::Sequences => "Sequences",
            Group::Types => "Types",
            Group::Extensions => "Extensions",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Group::Tables => "tables",
            Group::Views => "views",
            Group::MaterializedViews => "materialized-views",
            Group::Functions => "functions",
            Group::Procedures => "procedures",
            Group::Sequences => "sequences",
            Group::Types => "types",
            Group::Extensions => "extensions",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Group::Tables => Icon::Table,
            Group::Views => Icon::View,
            Group::MaterializedViews => Icon::MaterializedView,
            Group::Functions => Icon::Function,
            Group::Procedures => Icon::Procedure,
            Group::Sequences => Icon::Sequence,
            Group::Types => Icon::Type,
            Group::Extensions => Icon::Extension,
        }
    }
}

/// One row of the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Schema(String),
    Group {
        schema: Option<String>,
        group: Group,
        count: usize,
    },
    Object(SchemaObject),
    /// Stands in for what a schema, or the database, holds while it loads.
    Loading,
    /// Why a schema, or the database, could not be read.
    Failed(String),
    /// A schema with nothing in it, or a database without schemas.
    Empty,
}

impl Node {
    /// What the row says, and what typing a name jumps by.
    pub fn label(&self) -> &str {
        match self {
            Node::Schema(name) => name,
            Node::Group { group, .. } => group.title(),
            Node::Object(object) => &object.object.name,
            Node::Loading => "Loading…",
            Node::Failed(message) => message,
            Node::Empty => "Nothing here",
        }
    }

    /// The schema the row belongs to, `None` for a database without namespaces and for rows that
    /// stand for the whole database.
    pub fn schema(&self) -> Option<&str> {
        match self {
            Node::Schema(name) => Some(name),
            Node::Group { schema, .. } => schema.as_deref(),
            Node::Object(object) => object.object.schema.as_deref(),
            Node::Loading | Node::Failed(_) | Node::Empty => None,
        }
    }

    pub fn object(&self) -> Option<&SchemaObject> {
        match self {
            Node::Object(object) => Some(object),
            _ => None,
        }
    }

    /// Whether a filter keeps the row for `query`: only objects match, by name.
    pub fn matches(&self, query: &str) -> bool {
        self.object().is_some_and(|o| fuzzy(&o.object.name, query))
    }
}

/// One node of the outline and where it goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub parent: Option<String>,
    pub id: String,
    pub node: Node,
    /// Shows a disclosure triangle, even while it has no children yet.
    pub branch: bool,
}

/// Every node the cache's loaded pieces make, parents before their children. A database with
/// one schema, or without any, lists its groups at the top, without a schema around them.
pub fn outline(cache: &SchemaCache) -> Vec<Entry> {
    let mut entries = Vec::new();
    if !cache.has_schemas() {
        match cache.objects(None) {
            None => status(&mut entries, None, None, Node::Loading),
            load => contents(&mut entries, None, None, load),
        }
        return entries;
    }
    let schemas = match cache.schemas() {
        None | Some(Load::Loading) => {
            status(&mut entries, None, None, Node::Loading);
            return entries;
        }
        Some(Load::Failed(err)) => {
            status(&mut entries, None, None, Node::Failed(err.message.clone()));
            return entries;
        }
        Some(Load::Loaded(schemas)) => schemas,
    };
    if schemas.is_empty() {
        status(&mut entries, None, None, Node::Empty);
    }
    let flat = is_flat(schemas);
    for schema in schemas {
        let name = Some(schema.name.as_str());
        let parent = if flat {
            None
        } else {
            let id = schema_id(&schema.name);
            entries.push(Entry {
                parent: None,
                id: id.clone(),
                node: Node::Schema(schema.name.clone()),
                branch: true,
            });
            Some(id)
        };
        contents(&mut entries, parent, name, cache.objects(name));
    }
    entries
}

/// Whether the tree leaves the schema out and lists its groups at the top.
pub fn is_flat(schemas: &[SchemaInfo]) -> bool {
    schemas.len() == 1
}

fn contents(
    entries: &mut Vec<Entry>,
    parent: Option<String>,
    schema: Option<&str>,
    load: Option<&Load<Vec<SchemaObject>>>,
) {
    let objects = match load {
        None => return,
        Some(Load::Loading) => return status(entries, parent, schema, Node::Loading),
        Some(Load::Failed(err)) => return status(entries, parent, schema, Node::Failed(err.message.clone())),
        Some(Load::Loaded(objects)) if objects.is_empty() => return status(entries, parent, schema, Node::Empty),
        Some(Load::Loaded(objects)) => objects,
    };
    for group in Group::ALL {
        let members: Vec<&SchemaObject> = objects.iter().filter(|o| Group::of(o.kind) == group).collect();
        if members.is_empty() {
            continue;
        }
        let id = group_id(schema, group);
        entries.push(Entry {
            parent: parent.clone(),
            id: id.clone(),
            node: Node::Group {
                schema: schema.map(str::to_owned),
                group,
                count: members.len(),
            },
            branch: true,
        });
        entries.extend(members.into_iter().map(|object| Entry {
            parent: Some(id.clone()),
            id: object_id(object),
            node: Node::Object(object.clone()),
            branch: false,
        }));
    }
}

fn status(entries: &mut Vec<Entry>, parent: Option<String>, schema: Option<&str>, node: Node) {
    let kind = match node {
        Node::Loading => "loading",
        Node::Failed(_) => "failed",
        _ => "empty",
    };
    entries.push(Entry {
        parent,
        id: format!("{kind}/{}", scope(schema)),
        node,
        branch: false,
    });
}

/// A schema name made safe to stand before a `.` or a `/` in an id.
fn scope(schema: Option<&str>) -> String {
    schema
        .unwrap_or_default()
        .replace('\\', "\\\\")
        .replace('.', "\\.")
        .replace('/', "\\/")
}

pub fn schema_id(schema: &str) -> String {
    format!("schema/{}", scope(Some(schema)))
}

pub fn group_id(schema: Option<&str>, group: Group) -> String {
    format!("{}/{}", group.slug(), scope(schema))
}

/// `table/public.orders`; a function carries its arguments, which tell overloads apart.
pub fn object_id(object: &SchemaObject) -> String {
    object_key(object.kind, &object.object, object.arguments.as_deref())
}

pub fn object_key(kind: ObjectKind, object: &ObjectRef, arguments: Option<&str>) -> String {
    let kind = match kind {
        ObjectKind::Table => "table",
        ObjectKind::PartitionedTable => "partitioned-table",
        ObjectKind::ForeignTable => "foreign-table",
        ObjectKind::View => "view",
        ObjectKind::MaterializedView => "materialized-view",
        ObjectKind::Function => "function",
        ObjectKind::Procedure => "procedure",
        ObjectKind::Sequence => "sequence",
        ObjectKind::Enum => "enum",
        ObjectKind::Composite => "composite",
        ObjectKind::Domain => "domain",
        ObjectKind::Extension => "extension",
    };
    let ObjectRef { schema, name } = object;
    match arguments {
        Some(arguments) => format!("{kind}/{}.{name}({arguments})", scope(schema.as_deref())),
        None => format!("{kind}/{}.{name}", scope(schema.as_deref())),
    }
}

/// The nodes open when a connection is first shown: the `public` schema, or the only one, with
/// its tables.
pub fn first_expanded(schemas: &[SchemaInfo]) -> Vec<String> {
    let chosen = match schemas {
        [only] => Some(only),
        _ => schemas.iter().find(|s| s.name == "public"),
    };
    let Some(schema) = chosen else { return Vec::new() };
    let tables = group_id(Some(&schema.name), Group::Tables);
    if is_flat(schemas) {
        vec![tables]
    } else {
        vec![schema_id(&schema.name), tables]
    }
}

/// Whether every character of `query` comes in `name` in order, ignoring case, as `ordln`
/// finds `order_lines`. An empty query matches everything.
pub fn fuzzy(name: &str, query: &str) -> bool {
    let mut rest = name.chars().flat_map(char::to_lowercase);
    query
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .all(|wanted| rest.any(|c| c == wanted))
}

/// A routine's arguments, and what a function returns: `(wanted bigint) → numeric`.
pub fn signature(object: &SchemaObject) -> Option<String> {
    let arguments = object.arguments.as_deref()?;
    Some(match &object.returns {
        Some(returns) => format!("({arguments}) → {returns}"),
        None => format!("({arguments})"),
    })
}

/// A row estimate short enough for a sidebar row: `2.5k`, `1.2M`.
pub fn compact(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}
