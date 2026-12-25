//! The steps a commit is made of, and how most databases spell them.

use std::fmt;

use crate::dialect::Dialect;
use crate::object::ObjectRef;
use crate::query::raw;
use crate::schema::{Identity, ReferentialAction};
use crate::type_class::TypeClass;

use super::{IndexOn, NewCheck, NewColumn, NewForeignKey, NewIndex, NewKey, Place, TableDraft};

/// One thing done to a table. Every name is the one the object has when the step runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Its indexes are steps of their own.
    CreateTable(TableDraft),
    RenameTable(String),
    TableComment(Option<String>),
    AddColumn(NewColumn),
    DropColumn(String),
    RenameColumn {
        from: String,
        to: String,
    },
    /// New types for columns, all at once: each conversion reads the values the others had before.
    ChangeTypes(Vec<Retype>),
    /// `column` is the whole column as the step leaves it, for a database that has to repeat it, as
    /// MySQL's `MODIFY` does, and `edit` what is different.
    ChangeColumn {
        column: NewColumn,
        edit: ColumnEdit,
    },
    /// Every change to these columns but their names and places, all at once, for a database that
    /// [repeats](Dialect::repeats_columns) a whole column to change it. It takes the place of
    /// [`Step::ChangeTypes`] and [`Step::ChangeColumn`]: were they statements that each are saved on their
    /// own, a refused type would leave a column that has lost its default. A database that takes several
    /// in one statement should get them so.
    RepeatColumns(Vec<Repeated>),
    /// Other places for columns, one after the other and as few as it takes: each finds the ones before it
    /// in place. A database that takes several in one statement should get them so, since it may copy the
    /// table for each statement.
    MoveColumns(Vec<Move>),
    AddPrimaryKey(NewKey),
    DropPrimaryKey(String),
    AddUnique(NewKey),
    DropUnique(String),
    AddForeignKey(NewForeignKey),
    DropForeignKey(String),
    AddCheck(NewCheck),
    DropCheck(String),
    AddIndex(NewIndex),
    DropIndex(String),
}

/// Another place for one column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    /// The whole column, as in [`Step::ChangeColumn`].
    pub column: NewColumn,
    pub to: Place,
}

/// One column with every change to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repeated {
    /// The whole column as the step leaves it.
    pub column: NewColumn,
    /// The column as the step finds it.
    pub read: NewColumn,
    /// How an old value becomes a new one, `None` for the server's own conversion.
    pub using: Option<String>,
}

/// A new type for one column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retype {
    /// The whole column as the step leaves it.
    pub column: NewColumn,
    /// The type the column had.
    pub from: String,
    /// How an old value becomes a new one, `None` for the server's own conversion.
    pub using: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnEdit {
    Default,
    Nullable,
    Comment,
}

/// A statement of a step and what it costs others that use the table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub sql: String,
    pub cost: Cost,
    /// Whether nobody else can read the table from here to the commit.
    pub blocks_reads: bool,
}

/// What a statement does while it locks the table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cost {
    /// Nothing that grows with the table.
    #[default]
    Brief,
    /// Reads every row.
    Scans,
    BuildsIndex,
    /// Writes every row, or may.
    Rewrites,
}

impl Written {
    /// A statement that keeps others from reading the table, as most changes to one do.
    pub fn new(sql: impl Into<String>, cost: Cost) -> Written {
        Written {
            sql: sql.into(),
            cost,
            blocks_reads: true,
        }
    }
}

/// Something a database has no statement for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// What it cannot do: `drop a check`.
    pub what: &'static str,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "this database cannot {}", self.what)
    }
}

impl std::error::Error for Unsupported {}

impl Step {
    pub fn unsupported(&self) -> Unsupported {
        let what = match self {
            Step::CreateTable(_) => "create this table",
            Step::RenameTable(_) => "rename a table",
            Step::TableComment(_) => "keep a comment on a table",
            Step::AddColumn(_) => "add this column",
            Step::DropColumn(_) => "drop a column",
            Step::RenameColumn { .. } => "rename a column",
            Step::ChangeTypes(types) if types.iter().any(|new| new.using.is_some()) => {
                "convert a column with an expression"
            }
            Step::ChangeTypes(_) => "change the type of a column",
            Step::RepeatColumns(columns) if columns.iter().any(|new| new.using.is_some()) => {
                "convert a column with an expression"
            }
            Step::RepeatColumns(_) => "repeat a whole column to change it",
            Step::ChangeColumn { edit, .. } => match edit {
                ColumnEdit::Default => "change the default of a column",
                ColumnEdit::Nullable => "change whether a column may be NULL",
                ColumnEdit::Comment => "keep a comment on a column",
            },
            Step::MoveColumns(_) => "put its columns in another order",
            Step::AddPrimaryKey(_) => "add a primary key to a table that exists",
            Step::DropPrimaryKey(_) => "drop a primary key",
            Step::AddUnique(_) => "add a unique key to a table that exists",
            Step::DropUnique(_) => "drop a unique key",
            Step::AddForeignKey(_) => "add a foreign key to a table that exists",
            Step::DropForeignKey(_) => "drop a foreign key",
            Step::AddCheck(_) => "add a check to a table that exists",
            Step::DropCheck(_) => "drop a check",
            Step::AddIndex(_) => "add this index",
            Step::DropIndex(_) => "drop an index",
        };
        Unsupported { what }
    }
}

/// `step` in standard SQL, with `CREATE INDEX` and `COMMENT ON` as most databases that have them
/// write them. A dialect calls it for the steps it spells no other way.
pub fn common(dialect: &dyn Dialect, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
    let on = dialect.qualified(table);
    let quoted = |name: &str| dialect.quote_ident(name);
    let alter = |action: String, cost: Cost| vec![Written::new(format!("ALTER TABLE {on} {action}"), cost)];
    let drop_constraint = |name: &str| alter(format!("DROP CONSTRAINT {}", quoted(name)), Cost::Brief);
    Ok(match step {
        Step::CreateTable(draft) => {
            let mut written = vec![Written::new(create_table(dialect, draft), Cost::Brief)];
            if draft.comment.is_some() {
                written.push(table_comment(dialect, table, draft.comment.as_deref()));
            }
            let commented = draft.columns.iter().filter(|column| column.comment.is_some());
            written.extend(commented.map(|column| column_comment(dialect, table, column)));
            written
        }
        Step::RenameTable(name) => alter(format!("RENAME TO {}", quoted(name)), Cost::Brief),
        Step::TableComment(comment) => vec![table_comment(dialect, table, comment.as_deref())],
        Step::AddColumn(column) => add_column(dialect, table, column),
        Step::DropColumn(name) => alter(format!("DROP COLUMN {}", quoted(name)), Cost::Brief),
        Step::RenameColumn { from, to } => {
            alter(format!("RENAME COLUMN {} TO {}", quoted(from), quoted(to)), Cost::Brief)
        }
        Step::ChangeTypes(types) if types.iter().any(|new| new.using.is_some()) => return Err(step.unsupported()),
        Step::ChangeTypes(types) => {
            let actions: Vec<String> = types
                .iter()
                .map(|new| {
                    let name = quoted(&new.column.name);
                    format!("ALTER COLUMN {name} SET DATA TYPE {}", new.column.type_name.trim())
                })
                .collect();
            alter(actions.join(", "), Cost::Rewrites)
        }
        Step::ChangeColumn { column, edit } => {
            let name = quoted(&column.name);
            match edit {
                ColumnEdit::Default => alter(
                    match &column.default {
                        Some(default) => format!("ALTER COLUMN {name} SET DEFAULT {}", enclosed(default)),
                        None => format!("ALTER COLUMN {name} DROP DEFAULT"),
                    },
                    Cost::Brief,
                ),
                ColumnEdit::Nullable if column.nullable => {
                    alter(format!("ALTER COLUMN {name} DROP NOT NULL"), Cost::Brief)
                }
                ColumnEdit::Nullable => alter(format!("ALTER COLUMN {name} SET NOT NULL"), Cost::Scans),
                ColumnEdit::Comment => vec![column_comment(dialect, table, column)],
            }
        }
        Step::RepeatColumns(_) | Step::MoveColumns(_) => return Err(step.unsupported()),
        Step::AddPrimaryKey(new) => alter(format!("ADD {}", key(dialect, "PRIMARY KEY", new)), Cost::BuildsIndex),
        Step::AddUnique(new) => alter(format!("ADD {}", key(dialect, "UNIQUE", new)), Cost::BuildsIndex),
        Step::AddForeignKey(new) => alter(format!("ADD {}", foreign_key(dialect, new)), Cost::Scans),
        Step::AddCheck(new) => alter(format!("ADD {}", check(dialect, new)), Cost::Scans),
        Step::DropPrimaryKey(name) | Step::DropUnique(name) | Step::DropForeignKey(name) | Step::DropCheck(name) => {
            drop_constraint(name)
        }
        Step::AddIndex(new) => vec![Written::new(create_index(dialect, &on, new), Cost::BuildsIndex)],
        Step::DropIndex(name) => {
            let index = ObjectRef::new(table.schema.as_deref(), name);
            vec![Written::new(
                format!("DROP INDEX {}", dialect.qualified(&index)),
                Cost::Brief,
            )]
        }
    })
}

/// What `step` adds, as it stands in a `CREATE TABLE`: a column, a key or a check. `None` for any other
/// step.
pub fn clause(dialect: &dyn Dialect, step: &Step) -> Option<String> {
    Some(match step {
        Step::AddColumn(column) => column_clause(dialect, column),
        Step::AddPrimaryKey(new) => key(dialect, "PRIMARY KEY", new),
        Step::AddUnique(new) => key(dialect, "UNIQUE", new),
        Step::AddForeignKey(new) => foreign_key(dialect, new),
        Step::AddCheck(new) => check(dialect, new),
        _ => return None,
    })
}

/// `sql` in parentheses, on one line unless a `#` in it could be a comment that hides the last one.
pub fn enclosed(sql: &str) -> String {
    let sql = sql.trim();
    if sql.contains('#') {
        raw::wrapped(sql)
    } else {
        format!("({sql})")
    }
}

fn add_column(dialect: &dyn Dialect, table: &ObjectRef, column: &NewColumn) -> Vec<Written> {
    let on = dialect.qualified(table);
    let filled = NewColumn {
        default: column.fill.clone().or_else(|| column.default.clone()),
        ..column.clone()
    };
    let mut written = vec![Written::new(
        format!("ALTER TABLE {on} ADD COLUMN {}", column_clause(dialect, &filled)),
        Cost::Rewrites,
    )];
    if column.fill.is_some() {
        let name = dialect.quote_ident(&column.name);
        let action = match &column.default {
            Some(default) => format!("SET DEFAULT {}", enclosed(default)),
            None => "DROP DEFAULT".to_owned(),
        };
        written.push(Written::new(
            format!("ALTER TABLE {on} ALTER COLUMN {name} {action}"),
            Cost::Brief,
        ));
    }
    if column.comment.is_some() {
        written.push(column_comment(dialect, table, column));
    }
    written
}

fn column_clause(dialect: &dyn Dialect, column: &NewColumn) -> String {
    let mut clause = format!("{} {}", dialect.quote_ident(&column.name), column.type_name.trim());
    if let Some(generated) = &column.generated {
        let kept = if generated.stored { "STORED" } else { "VIRTUAL" };
        let expression = enclosed(&generated.expression);
        clause.push_str(&format!(" GENERATED ALWAYS AS {expression} {kept}"));
    }
    match column.identity {
        Some(Identity::Always) => clause.push_str(" GENERATED ALWAYS AS IDENTITY"),
        Some(Identity::ByDefault) => clause.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
        None => {}
    }
    if let Some(default) = &column.default {
        clause.push_str(&format!(" DEFAULT {}", enclosed(default)));
    }
    if !column.nullable {
        clause.push_str(" NOT NULL");
    }
    clause
}

fn create_table(dialect: &dyn Dialect, draft: &TableDraft) -> String {
    let columns = draft.columns.iter().map(|column| column_clause(dialect, column));
    let keys = draft
        .primary_key
        .iter()
        .map(|new| key(dialect, "PRIMARY KEY", new))
        .chain(draft.unique_keys.iter().map(|new| key(dialect, "UNIQUE", new)))
        .chain(draft.checks.iter().map(|new| check(dialect, new)))
        .chain(draft.foreign_keys.iter().map(|new| foreign_key(dialect, new)));
    let clauses: Vec<String> = columns.chain(keys).collect();
    format!(
        "CREATE TABLE {} (\n  {}\n)",
        dialect.qualified(&draft.table),
        clauses.join(",\n  ")
    )
}

fn named(dialect: &dyn Dialect, name: Option<&String>, constraint: String) -> String {
    match name {
        Some(name) => format!("CONSTRAINT {} {constraint}", dialect.quote_ident(name)),
        None => constraint,
    }
}

fn columns(dialect: &dyn Dialect, names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| dialect.quote_ident(name)).collect();
    format!("({})", quoted.join(", "))
}

fn key(dialect: &dyn Dialect, what: &str, new: &NewKey) -> String {
    let constraint = format!("{what} {}", columns(dialect, &new.columns));
    named(dialect, new.name.as_ref(), constraint)
}

fn check(dialect: &dyn Dialect, new: &NewCheck) -> String {
    let constraint = format!("CHECK {}", enclosed(&new.expression));
    named(dialect, new.name.as_ref(), constraint)
}

fn foreign_key(dialect: &dyn Dialect, new: &NewForeignKey) -> String {
    let mut constraint = format!(
        "FOREIGN KEY {} REFERENCES {}",
        columns(dialect, &new.columns),
        dialect.qualified(&new.referenced_table)
    );
    if !new.referenced_columns.is_empty() {
        constraint.push_str(&format!(" {}", columns(dialect, &new.referenced_columns)));
    }
    for (event, action) in [("UPDATE", new.on_update), ("DELETE", new.on_delete)] {
        if action != ReferentialAction::NoAction {
            constraint.push_str(&format!(" ON {event} {}", action.sql()));
        }
    }
    named(dialect, new.name.as_ref(), constraint)
}

fn create_index(dialect: &dyn Dialect, on: &str, new: &NewIndex) -> String {
    let mut sql = String::from(if new.unique {
        "CREATE UNIQUE INDEX "
    } else {
        "CREATE INDEX "
    });
    if let Some(name) = &new.name {
        sql.push_str(&format!("{} ", dialect.quote_ident(name)));
    }
    sql.push_str(&format!("ON {on} "));
    if let Some(method) = &new.method {
        sql.push_str(&format!("USING {} ", dialect.quote_ident(method)));
    }
    let parts: Vec<String> = new
        .parts
        .iter()
        .map(|part| {
            let on = match &part.on {
                IndexOn::Column(name) => dialect.quote_ident(name),
                IndexOn::Expression(expression) => enclosed(expression),
            };
            if part.descending { format!("{on} DESC") } else { on }
        })
        .collect();
    sql.push_str(&format!("({})", parts.join(", ")));
    if let Some(predicate) = &new.predicate {
        sql.push_str(&format!(" WHERE {}", enclosed(predicate)));
    }
    sql
}

fn table_comment(dialect: &dyn Dialect, table: &ObjectRef, comment: Option<&str>) -> Written {
    let comment = dialect.literal(comment, TypeClass::Text);
    Written::new(
        format!("COMMENT ON TABLE {} IS {comment}", dialect.qualified(table)),
        Cost::Brief,
    )
}

fn column_comment(dialect: &dyn Dialect, table: &ObjectRef, column: &NewColumn) -> Written {
    let comment = dialect.literal(column.comment.as_deref(), TypeClass::Text);
    let name = format!("{}.{}", dialect.qualified(table), dialect.quote_ident(&column.name));
    Written::new(format!("COMMENT ON COLUMN {name} IS {comment}"), Cost::Brief)
}
