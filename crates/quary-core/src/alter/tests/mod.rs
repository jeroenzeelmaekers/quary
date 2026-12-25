mod commits;
mod compare;
mod order;
mod rebuilds;
mod refusals;
mod spelling;
mod warnings;

use std::collections::HashMap;

use super::*;
use crate::dialect::{AnsiDialect, Dialect, NameLimit};
use crate::schema::{Check, ForeignKey, Index, Key};
use crate::type_class::TypeClass;

/// The usual SQL, but it cannot do what its `changes` says.
struct Database {
    changes: Changes,
}

#[derive(Clone, Copy, PartialEq)]
enum Changes {
    /// Everything, under a lock that is waited for no longer than it says, with names of at most ten
    /// bytes. Tables a foreign key links are locked along.
    Held,
    /// A column only by writing all of it, as MySQL does.
    WholeColumns,
    /// Everything, under a setting of the session.
    Settled,
    /// Tables, columns and indexes by name only, as SQLite does.
    Few,
    /// As `Few`, and the rest by making the table again, as SQLite does.
    Again,
}

static HELD: Database = Database { changes: Changes::Held };
static WHOLE_COLUMNS: Database = Database {
    changes: Changes::WholeColumns,
};
static SETTLED: Database = Database {
    changes: Changes::Settled,
};
static FEW: Database = Database { changes: Changes::Few };
static AGAIN: Database = Database {
    changes: Changes::Again,
};

impl Dialect for Database {
    fn quote_ident(&self, name: &str) -> String {
        AnsiDialect.quote_ident(name)
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        AnsiDialect.literal(value, class)
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        AnsiDialect.limit_offset(limit, offset)
    }

    fn placeholder(&self, position: usize) -> String {
        AnsiDialect.placeholder(position)
    }

    fn as_text(&self, expr: &str, class: TypeClass) -> String {
        AnsiDialect.as_text(expr, class)
    }

    fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
        AnsiDialect.comparable(expr, class, type_name)
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        AnsiDialect.like_ignoring_case(text, pattern)
    }

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        let modified = |column: &NewColumn| {
            let default = column.default.as_ref().map(|sql| format!(" DEFAULT ({sql})"));
            let kept = column.kept.as_ref().map(|kept| format!(" AS IT WAS {}", kept.sql));
            format!(
                "MODIFY COLUMN {} {}{}{}{}",
                self.quote_ident(&column.name),
                column.type_name,
                if column.nullable { "" } else { " NOT NULL" },
                default.unwrap_or_default(),
                kept.unwrap_or_default()
            )
        };
        let altered = |actions: Vec<String>| {
            let sql = format!("ALTER TABLE {} {}", self.qualified(table), actions.join(", "));
            Ok(vec![Written::new(sql, Cost::Rewrites)])
        };
        match (self.changes, step) {
            (Changes::WholeColumns, Step::MoveColumns(moves)) => {
                let moved = moves.iter().map(|Move { column, to }| match to {
                    Place::First => format!("{} FIRST", modified(column)),
                    Place::After(name) => format!("{} AFTER {}", modified(column), self.quote_ident(name)),
                });
                altered(moved.collect())
            }
            (Changes::WholeColumns, Step::RepeatColumns(columns)) if columns.iter().all(|new| new.using.is_none()) => {
                altered(columns.iter().map(|new| modified(&new.column)).collect())
            }
            (
                Changes::Few | Changes::Again,
                Step::RenameTable(_)
                | Step::AddColumn(_)
                | Step::DropColumn(_)
                | Step::RenameColumn { .. }
                | Step::AddIndex(_)
                | Step::DropIndex(_),
            )
            | (Changes::Held | Changes::Settled | Changes::WholeColumns, _) => common(self, table, step),
            (Changes::Few | Changes::Again, _) => Err(step.unsupported()),
        }
    }

    fn rebuild(&self, edits: &TableEdits) -> Result<Option<Rebuild>, AlterError> {
        let changes = edits.changes().iter().enumerate();
        let done: Vec<usize> = changes
            .filter(|(_, change)| matches!(change, Alter::SetNullable { .. } | Alter::SetType { .. }))
            .map(|(at, _)| at)
            .collect();
        if self.changes != Changes::Again || done.is_empty() {
            return Ok(None);
        }
        let check = |after: Option<usize>, sql: &str, refused: Option<&str>| Proof {
            after,
            sql: text(sql),
            rows_tell: refused.is_none(),
            refused: refused.map(text),
        };
        Ok(Some(Rebuild {
            settings: vec![Setting::named("KEYS", "0")],
            statements: texts(&["MAKE", "COPY", "SWAP"]),
            done,
            checks: vec![
                check(Some(0), "TRY", Some("It did not work before")),
                check(Some(2), "COUNT", None),
                check(None, "LOOK", None),
            ],
            cautions: vec![Caution {
                change: None,
                warning: Warning::Rebuilds,
            }],
            names: vec![(text("new_items"), text("items"))],
        }))
    }

    fn hold_structure(&self, table: &ObjectRef, _read: &TableStructure) -> Option<String> {
        (self.changes == Changes::Held).then(|| format!("HOLD {}", table.name))
    }

    fn structure_settings(&self, _types: &[&str]) -> Vec<Setting> {
        match self.changes {
            Changes::Settled => vec![Setting {
                name: text("mode"),
                read: text("KEYS"),
                write: text("KEYS"),
                value: text("strict"),
                is_text: true,
                keeps: &["quoted"],
            }],
            _ => Vec::new(),
        }
    }

    /// Only of `tax`.
    fn written_columns(&self, _read: &TableStructure) -> HashMap<String, String> {
        let tax = || (text("tax"), text("\"price\" * 0.2"));
        (self.changes == Changes::WholeColumns).then(tax).into_iter().collect()
    }

    fn repeats_columns(&self) -> bool {
        self.changes == Changes::WholeColumns
    }

    fn fills_new_columns(&self) -> bool {
        self.changes == Changes::WholeColumns
    }

    fn keeps_views_working(&self) -> bool {
        self.changes != Changes::WholeColumns
    }

    fn limit_lock_wait(&self) -> Option<&'static str> {
        (self.changes == Changes::Held).then_some("LIMIT WAITS")
    }

    fn locks_linked_tables(&self) -> bool {
        self.changes == Changes::Held
    }

    fn longest_name(&self) -> Option<NameLimit> {
        (self.changes == Changes::Held).then_some(NameLimit::Bytes(10))
    }
}

fn text(value: &str) -> String {
    value.to_owned()
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| text(value)).collect()
}

fn column(name: &str, type_name: &str, nullable: bool) -> ColumnInfo {
    ColumnInfo {
        name: text(name),
        number: None,
        type_name: text(type_name),
        type_class: TypeClass::Text,
        orderable: true,
        loses_type: false,
        nullable,
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    }
}

fn index(name: &str, column: &str, primary: bool, unique: bool) -> Index {
    Index {
        name: text(name),
        columns: texts(&[column]),
        unique,
        primary,
        method: text("btree"),
        predicate: None,
        valid: true,
        definition: format!("CREATE INDEX {name} ON shop.items USING btree ({column})"),
    }
}

fn table() -> ObjectRef {
    ObjectRef::new(Some("shop"), "items")
}

/// `shop.items`, with a key, a unique key, an index, a check, a computed column, and foreign keys in
/// both directions. Its columns are numbered from 1.
fn items() -> TableStructure {
    let mut read = TableStructure {
        columns: vec![
            column("id", "bigint", false),
            column("sku", "text", false),
            column("price", "numeric(10,2)", true),
            ColumnInfo {
                generated: Some(Generated {
                    expression: text("price * 0.2"),
                    stored: true,
                }),
                ..column("tax", "numeric", true)
            },
            ColumnInfo {
                default: Some(text("'x'")),
                ..column("note", "text", true)
            },
        ],
        primary_key: Some(Key {
            name: text("items_pkey"),
            columns: texts(&["id"]),
        }),
        unique_keys: vec![Key {
            name: text("items_sku_key"),
            columns: texts(&["sku"]),
        }],
        indexes: vec![
            index("items_pkey", "id", true, true),
            index("items_sku_key", "sku", false, true),
            index("items_price_idx", "price", false, false),
        ],
        foreign_keys: vec![ForeignKey {
            name: text("items_sku_fkey"),
            table: table(),
            columns: texts(&["sku"]),
            referenced_table: ObjectRef::new(Some("shop"), "products"),
            referenced_columns: texts(&["sku"]),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::Cascade,
        }],
        referenced_by: vec![ForeignKey {
            name: text("lines_item_fkey"),
            table: ObjectRef::new(Some("shop"), "lines"),
            columns: texts(&["item_id"]),
            referenced_table: table(),
            referenced_columns: texts(&["id"]),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }],
        checks: vec![Check {
            name: text("items_price_check"),
            definition: text("CHECK ((price > 0)) NOT VALID"),
        }],
        comment: Some(text("stock")),
        estimated_rows: Some(10),
        ..TableStructure::default()
    };
    for (number, column) in (1..).zip(&mut read.columns) {
        column.number = Some(number);
    }
    read
}

/// `read` from a database that keeps no number for a column.
fn unnumbered(mut read: TableStructure) -> TableStructure {
    for column in &mut read.columns {
        column.number = None;
    }
    read
}

fn staged(changes: Vec<Alter>) -> TableEdits {
    staged_on(items(), changes)
}

fn staged_on(read: TableStructure, changes: Vec<Alter>) -> TableEdits {
    let mut edits = TableEdits::new(table(), read);
    for change in changes {
        edits.stage(change);
    }
    edits
}

fn planned(changes: Vec<Alter>) -> Plan {
    match staged(changes).plan(&AnsiDialect) {
        Ok(plan) => plan,
        Err(error) => panic!("the changes were refused: {error}"),
    }
}

/// The statements for `changes`, each without the `ALTER TABLE` of the table.
fn written(changes: Vec<Alter>) -> Vec<String> {
    let start = "ALTER TABLE \"shop\".\"items\" ";
    planned(changes)
        .statements
        .into_iter()
        .map(|statement| statement.sql.replacen(start, "", 1))
        .collect()
}

fn refused(changes: Vec<Alter>, dialect: &dyn Dialect) -> AlterError {
    match staged(changes).plan(dialect) {
        Ok(plan) => panic!("it was written: {plan:?}"),
        Err(error) => error,
    }
}

fn rename(column: &str, name: &str) -> Alter {
    Alter::RenameColumn {
        column: text(column),
        name: text(name),
    }
}

fn retype(column: &str, type_name: &str) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: None,
    }
}

fn convert(column: &str, type_name: &str, using: &str) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: Some(text(using)),
    }
}

fn set_default(column: &str, default: Option<&str>) -> Alter {
    Alter::SetDefault {
        column: text(column),
        default: default.map(text),
    }
}

fn set_nullable(column: &str, nullable: bool) -> Alter {
    Alter::SetNullable {
        column: text(column),
        nullable,
    }
}

fn order(columns: &[&str]) -> Alter {
    Alter::OrderColumns(texts(columns))
}

fn drop_column(column: &str) -> Alter {
    Alter::DropColumn(text(column))
}

fn new_column(name: &str, type_name: &str) -> NewColumn {
    NewColumn {
        name: text(name),
        type_name: text(type_name),
        nullable: true,
        ..NewColumn::default()
    }
}

fn key(columns: &[&str]) -> NewKey {
    NewKey {
        name: None,
        columns: texts(columns),
    }
}

fn index_on(column: &str) -> Alter {
    Alter::AddIndex(NewIndex {
        parts: vec![IndexPart::column(column)],
        ..NewIndex::default()
    })
}

fn foreign_key(columns: &[&str], referenced: &str, referenced_columns: &[&str]) -> NewForeignKey {
    NewForeignKey {
        name: None,
        columns: texts(columns),
        referenced_table: ObjectRef::new(Some("shop"), referenced),
        referenced_columns: texts(referenced_columns),
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    }
}
