//! What a driver hands the suite.

use quary_core::capabilities::{ExplainFormat, StructureChange};
use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::type_class::TypeClass;

/// The password to put in a [`Refused`] target: no error may repeat it.
pub const SECRET: &str = "hunter2";

/// Text that breaks a literal, a pattern or a script when it is not quoted right.
pub const HOSTILE_TEXT: [&str; 13] = [
    "",
    "plain",
    "O'Brien",
    "'; DROP TABLE users; --",
    "\\",
    "\\'; SELECT pg_sleep(10); --",
    "C:\\temp\\new",
    "tab\tand\nnewline",
    "$$ dollar $$ quoted",
    "\"double\"",
    "E'escape'",
    "unicode ✓ 日本語",
    "percent % under_score",
];

/// A driver, the database loaded from `fixtures/` it is checked against, and what only its own SQL can
/// say. `{schema}` in any of the SQL stands for the quoted [`scratch`](Fixture::scratch) schema.
pub struct Fixture<'a> {
    pub driver: &'a dyn Driver,
    pub target: ConnectionTarget,
    /// The schema the fixture's tables are in, `None` for a database without schemas.
    pub schema: Option<&'a str>,
    /// The schema the suite makes its own tables in, which can be the same one.
    pub scratch: Option<&'a str>,
    /// Statements that run before the first case, such as the one that creates the scratch schema.
    pub prepare: Vec<String>,
    /// Statements that run after the last case, whatever failed.
    pub cleanup: Vec<String>,
    pub refused: Vec<Refused>,
    /// At least one type for every class the database has.
    pub types: &'a [TypeCase],
    /// The classes no type of the database belongs to. The report lists them.
    pub missing_classes: &'a [TypeClass],
    /// A single query that runs for at least ten seconds unless it is stopped.
    pub slow_query: &'a str,
    /// How to see on the server that a cancelled statement stopped; `None` only for a database that
    /// runs inside the process.
    pub running: Option<Running>,
    /// Whether the server says where in a statement an error is.
    pub error_positions: bool,
    /// Whether a foreign key can have `ON DELETE CASCADE`, as the one of `orders` then has.
    pub cascades: bool,
    /// Whether the database has triggers, as `orders` then has one.
    pub triggers: bool,
    /// Scripts with what the dialect's splitter has to read right, at least one.
    pub scripts: &'a [ScriptCase],
    /// How the database spells a structure change its driver claims; [`standard_change`] has the
    /// usual spelling. Empty when it cannot make the change.
    pub change: fn(StructureChange) -> &'static [&'static str],
    /// The statement that explains `SELECT 1` in each format the driver claims.
    pub explain: &'a [(ExplainFormat, &'a str)],
}

/// A target that does not connect.
pub struct Refused {
    /// What is wrong with it, for the report.
    pub why: &'static str,
    pub target: ConnectionTarget,
    /// What the error has to name; empty when any message will do.
    pub names: String,
}

/// Two queries that follow a session's statement on the server.
#[derive(Clone, Copy, Debug)]
pub struct Running {
    /// Returns what tells the session it runs on from the others.
    pub session: &'static str,
    /// Counts the statements the session `{session}` is running, asked from another session: 1 or 0.
    pub count: &'static str,
}

/// A type and values of it, spelled exactly as the server prints them.
#[derive(Clone, Copy, Debug)]
pub struct TypeCase {
    pub class: TypeClass,
    /// The type as SQL.
    pub ty: &'static str,
    pub values: &'static [&'static str],
}

/// A script and what each of its statements returns.
#[derive(Clone, Copy, Debug)]
pub struct ScriptCase {
    pub name: &'static str,
    pub sql: &'static str,
    /// For each statement the first value of its first row, `None` for one that returns no rows.
    pub results: &'static [Option<&'static str>],
}

/// The statements that make `change` in the spelling most databases share, empty when there is none.
///
/// They act on `{table}`, whose columns are `id integer NOT NULL`, `parent_id integer`, `code
/// varchar(20) NOT NULL`, `label varchar(20)`, `amount integer` and `note varchar(20)`, without any
/// key. `{parent}` is a table with the primary key `id`, and `{renamed}` a free name without its
/// schema. `{table_name}` and `{parent_name}` are the two tables without theirs, for a database that
/// refuses it there. The names in the statements are what the suite looks for afterwards; a trigger has to be
/// called `conformance_touch`.
pub fn standard_change(change: StructureChange) -> &'static [&'static str] {
    match change {
        StructureChange::RenameTable => &["ALTER TABLE {table} RENAME TO {renamed}"],
        StructureChange::AddColumn => &["ALTER TABLE {table} ADD COLUMN added integer"],
        StructureChange::DropColumn => &["ALTER TABLE {table} DROP COLUMN note"],
        StructureChange::RenameColumn => &["ALTER TABLE {table} RENAME COLUMN label TO title"],
        StructureChange::ColumnType => &["ALTER TABLE {table} ALTER COLUMN amount TYPE varchar(40)"],
        StructureChange::ColumnNullability => &["ALTER TABLE {table} ALTER COLUMN note SET NOT NULL"],
        StructureChange::ColumnDefault => &["ALTER TABLE {table} ALTER COLUMN label SET DEFAULT 'new'"],
        StructureChange::PrimaryKey => &["ALTER TABLE {table} ADD PRIMARY KEY (id)"],
        StructureChange::UniqueKey => &["ALTER TABLE {table} ADD UNIQUE (code)"],
        StructureChange::ForeignKey => &["ALTER TABLE {table} ADD FOREIGN KEY (parent_id) REFERENCES {parent} (id)"],
        StructureChange::Check => &["ALTER TABLE {table} ADD CHECK (amount > 0)"],
        StructureChange::Index => &["CREATE INDEX conformance_label ON {table} (label)"],
        StructureChange::Trigger => &[],
        StructureChange::Comment => &["COMMENT ON TABLE {table} IS 'a note'"],
    }
}
