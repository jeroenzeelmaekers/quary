//! The grids of the structure side, as text: which sections a table or view has, their columns,
//! and what each cell says.

use quary_core::display::{CellValue, Shown};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnInfo, ForeignKey, Identity, Index, TableStructure, Trigger, TriggerEvent, TriggerTiming,
};
use quary_core::type_class::TypeClass;

/// One grid of the structure side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Columns,
    Indexes,
    ForeignKeys,
    ReferencedBy,
    Checks,
    Triggers,
}

/// A column of a section's grid: its share of the width, and the least it takes.
pub struct Column {
    pub id: &'static str,
    pub title: &'static str,
    pub flex: f32,
    pub min: f32,
}

/// How a cell draws its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Muted,
    /// SQL, in the monospaced face.
    Code,
    /// A type name, in its class's colour.
    Type(TypeClass),
    Warning,
}

/// What a cell says, on one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    pub tone: Tone,
}

const fn column(id: &'static str, title: &'static str, flex: f32, min: f32) -> Column {
    Column { id, title, flex, min }
}

const NAME: Column = column("name", "Name", 2.0, 140.0);

const COLUMNS: &[Column] = &[
    NAME,
    column("type", "Type", 2.0, 140.0),
    column("nullable", "Nullable", 1.0, 80.0),
    column("default", "Default", 2.0, 140.0),
    column("key", "Key", 1.0, 96.0),
    column("comment", "Comment", 3.0, 160.0),
];

const INDEXES: &[Column] = &[
    NAME,
    column("columns", "Columns", 2.0, 140.0),
    column("kind", "Kind", 1.0, 112.0),
    column("method", "Method", 1.0, 80.0),
    column("condition", "Condition", 2.0, 140.0),
];

const FOREIGN_KEYS: &[Column] = &[
    NAME,
    column("columns", "Columns", 2.0, 120.0),
    column("references", "References", 2.0, 160.0),
    column("on-update", "On Update", 1.0, 96.0),
    column("on-delete", "On Delete", 1.0, 96.0),
];

const REFERENCED_BY: &[Column] = &[
    column("table", "Table", 2.0, 160.0),
    NAME,
    column("columns", "Columns", 2.0, 120.0),
    column("on-update", "On Update", 1.0, 96.0),
    column("on-delete", "On Delete", 1.0, 96.0),
];

const CHECKS: &[Column] = &[NAME, column("definition", "Definition", 4.0, 240.0)];

const TRIGGERS: &[Column] = &[
    NAME,
    column("fires", "Fires", 2.0, 160.0),
    column("for-each", "For Each", 1.0, 88.0),
    column("function", "Function", 2.0, 140.0),
    column("enabled", "Enabled", 1.0, 80.0),
    column("definition", "Definition", 3.0, 200.0),
];

impl Section {
    pub const ALL: [Section; 6] = [
        Section::Columns,
        Section::Indexes,
        Section::ForeignKeys,
        Section::ReferencedBy,
        Section::Checks,
        Section::Triggers,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Section::Columns => "columns",
            Section::Indexes => "indexes",
            Section::ForeignKeys => "foreign-keys",
            Section::ReferencedBy => "referenced-by",
            Section::Checks => "checks",
            Section::Triggers => "triggers",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::Columns => "Columns",
            Section::Indexes => "Indexes",
            Section::ForeignKeys => "Foreign Keys",
            Section::ReferencedBy => "Referenced By",
            Section::Checks => "Checks",
            Section::Triggers => "Triggers",
        }
    }

    /// What stands in for the grid of a section that lists nothing.
    pub fn empty(self, kind: ObjectKind) -> &'static str {
        match self {
            Section::Columns if is_view(kind) => "This view has no columns",
            Section::Columns => "This table has no columns",
            Section::Indexes => "No indexes",
            Section::ForeignKeys => "No foreign keys",
            Section::ReferencedBy => "No other table points here",
            Section::Checks => "No checks",
            Section::Triggers => "No triggers",
        }
    }

    /// The columns of the grid for `s`, without the one for a trigger's function when no trigger has one.
    pub fn columns(self, s: &TableStructure) -> impl Iterator<Item = &'static Column> {
        let columns = match self {
            Section::Columns => COLUMNS,
            Section::Indexes => INDEXES,
            Section::ForeignKeys => FOREIGN_KEYS,
            Section::ReferencedBy => REFERENCED_BY,
            Section::Checks => CHECKS,
            Section::Triggers => TRIGGERS,
        };
        let has_function = s.triggers.iter().any(|trigger| trigger.function.is_some());
        columns
            .iter()
            .filter(move |column| has_function || column.id != "function")
    }

    pub fn len(self, s: &TableStructure) -> usize {
        match self {
            Section::Columns => s.columns.len(),
            Section::Indexes => s.indexes.len(),
            Section::ForeignKeys => s.foreign_keys.len(),
            Section::ReferencedBy => s.referenced_by.len(),
            Section::Checks => s.checks.len(),
            Section::Triggers => s.triggers.len(),
        }
    }

    /// The row at `index`, named by what it lists: `"index/orders_pkey"`.
    pub fn row_id(self, s: &TableStructure, index: usize) -> String {
        let id = match self {
            Section::Columns => s.columns.get(index).map(|c| format!("column/{}", c.name)),
            Section::Indexes => s.indexes.get(index).map(|i| format!("index/{}", i.name)),
            Section::ForeignKeys => s.foreign_keys.get(index).map(|k| format!("foreign-key/{}", k.name)),
            Section::ReferencedBy => s
                .referenced_by
                .get(index)
                .map(|k| format!("reference/{}.{}", qualified(&k.table), k.name)),
            Section::Checks => s.checks.get(index).map(|c| format!("check/{}", c.name)),
            Section::Triggers => s.triggers.get(index).map(|t| format!("trigger/{}", t.name)),
        };
        id.unwrap_or_else(|| index.to_string())
    }

    /// Where the row called `id` is.
    pub fn position(self, s: &TableStructure, id: &str) -> Option<usize> {
        (0..self.len(s)).find(|&index| self.row_id(s, index) == id)
    }

    /// The cell of the row at `index` under the column `id`, cut to one line.
    pub fn cell(self, s: &TableStructure, index: usize, id: &str) -> Text {
        let cell = match self {
            Section::Columns => s.columns.get(index).map(|c| column_cell(s, c, id)),
            Section::Indexes => s.indexes.get(index).map(|i| index_cell(i, id)),
            Section::ForeignKeys => s.foreign_keys.get(index).map(|k| foreign_key_cell(k, id)),
            Section::ReferencedBy => s.referenced_by.get(index).map(|k| foreign_key_cell(k, id)),
            Section::Checks => s.checks.get(index).map(|c| match id {
                "definition" => code(&c.definition),
                _ => plain(&c.name),
            }),
            Section::Triggers => s.triggers.get(index).map(|t| trigger_cell(t, id)),
        };
        cell.unwrap_or_else(|| plain(""))
    }

    /// What a reader of the grid should know about it.
    pub fn note(self, s: &TableStructure, kind: ObjectKind) -> Option<&'static str> {
        if self != Section::Indexes || s.indexes.iter().all(|index| index.valid) {
            return None;
        }
        Some(if kind == ObjectKind::PartitionedTable {
            "An index is invalid until every partition has an index attached to it."
        } else {
            "No query uses an invalid index: its build failed or has not finished."
        })
    }
}

fn is_view(kind: ObjectKind) -> bool {
    matches!(kind, ObjectKind::View | ObjectKind::MaterializedView)
}

/// The sections `kind` shows for `s`: a table shows every kind of object it can hold, even with
/// none of it, while a view shows only what it has.
pub fn shown(s: &TableStructure, kind: ObjectKind) -> Vec<Section> {
    Section::ALL
        .into_iter()
        .filter(|&section| match section {
            Section::Columns => true,
            Section::ReferencedBy => section.len(s) > 0,
            _ => !is_view(kind) || section.len(s) > 0,
        })
        .collect()
}

/// `text` on one line, written as a data cell writes it; nothing stays nothing.
fn text(text: &str, tone: Tone) -> Text {
    let text = match text {
        "" => String::new(),
        text => Shown::new(CellValue::Text(text), TypeClass::Text).text,
    };
    Text { text, tone }
}

fn plain(value: &str) -> Text {
    text(value, Tone::Plain)
}

fn code(value: &str) -> Text {
    text(value, Tone::Code)
}

fn yes_or_no(yes: bool) -> Text {
    if yes { plain("yes") } else { text("no", Tone::Muted) }
}

/// `object` as a reader names it, unquoted.
fn qualified(object: &ObjectRef) -> String {
    match &object.schema {
        Some(schema) => format!("{schema}.{}", object.name),
        None => object.name.clone(),
    }
}

fn column_cell(s: &TableStructure, c: &ColumnInfo, id: &str) -> Text {
    match id {
        "type" => text(&c.type_name, Tone::Type(c.type_class)),
        "nullable" => yes_or_no(c.nullable),
        "default" => code(&default(c)),
        "key" => plain(&keys_of(s, &c.name)),
        "comment" => plain(c.comment.as_deref().unwrap_or_default()),
        _ => plain(&c.name),
    }
}

fn default(c: &ColumnInfo) -> String {
    if let Some(generated) = &c.generated {
        let kept = if generated.stored { "stored" } else { "virtual" };
        return format!("generated as ({}) {kept}", generated.expression);
    }
    match (c.identity, &c.default) {
        (Some(Identity::Always), _) => "identity, always".to_owned(),
        (Some(Identity::ByDefault), _) => "identity, by default".to_owned(),
        (None, Some(default)) => default.clone(),
        (None, None) => String::new(),
    }
}

/// The kinds of key the column `name` is part of.
fn keys_of(s: &TableStructure, name: &str) -> String {
    let holds = |columns: &[String]| columns.iter().any(|c| c == name);
    let mut kinds = Vec::new();
    if s.primary_key.as_ref().is_some_and(|key| holds(&key.columns)) {
        kinds.push("primary");
    }
    if s.unique_keys.iter().any(|key| holds(&key.columns)) {
        kinds.push("unique");
    }
    if s.foreign_keys.iter().any(|key| holds(&key.columns)) {
        kinds.push("foreign");
    }
    kinds.join(", ")
}

fn index_cell(i: &Index, id: &str) -> Text {
    match id {
        "columns" => plain(&i.columns.join(", ")),
        "kind" => {
            let mut kinds = Vec::new();
            if i.primary {
                kinds.push("primary");
            } else if i.unique {
                kinds.push("unique");
            }
            if !i.valid {
                kinds.push("invalid");
            }
            text(&kinds.join(", "), if i.valid { Tone::Plain } else { Tone::Warning })
        }
        "method" => plain(&i.method),
        "condition" => code(i.predicate.as_deref().unwrap_or_default()),
        _ => plain(&i.name),
    }
}

fn foreign_key_cell(k: &ForeignKey, id: &str) -> Text {
    match id {
        "table" => plain(&qualified(&k.table)),
        "columns" => plain(&k.columns.join(", ")),
        "references" => plain(&format!(
            "{} ({})",
            qualified(&k.referenced_table),
            k.referenced_columns.join(", ")
        )),
        "on-update" => action(k.on_update.sql()),
        "on-delete" => action(k.on_delete.sql()),
        _ => plain(&k.name),
    }
}

fn action(words: &str) -> Text {
    text(&words.to_lowercase(), Tone::Plain)
}

fn trigger_cell(t: &Trigger, id: &str) -> Text {
    match id {
        "fires" => plain(&fires(t)),
        "for-each" => plain(if t.for_each_row { "row" } else { "statement" }),
        "function" => plain(&t.function.as_ref().map(qualified).unwrap_or_default()),
        "enabled" => yes_or_no(t.enabled),
        "definition" => code(&t.definition),
        _ => plain(&t.name),
    }
}

fn fires(t: &Trigger) -> String {
    let timing = match t.timing {
        TriggerTiming::Before => "before",
        TriggerTiming::After => "after",
        TriggerTiming::InsteadOf => "instead of",
    };
    let events: Vec<&str> = t
        .events
        .iter()
        .map(|event| match event {
            TriggerEvent::Insert => "insert",
            TriggerEvent::Update => "update",
            TriggerEvent::Delete => "delete",
            TriggerEvent::Truncate => "truncate",
        })
        .collect();
    format!("{timing} {}", events.join(" or "))
}
