//! Generated data behind the driver traits, so the app runs and snapshots without a database
//! (`--demo`).

use std::time::Instant;

use quary_core::capabilities::Capabilities;
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnInfo, ColumnSource, ColumnValue, ConstraintSource, CreateSource, DefinitionTarget, EditableDefinition, Key,
    SchemaInfo, SchemaObject, TableStructure, changes_schema, create_sql,
};
use quary_core::split::{Flavor, TokenKind, tokens};
use quary_core::sql::transaction_end;
use quary_core::type_class::TypeClass;

const DATABASE: &str = "demo";
/// Rows returned for SQL that names none of the demo tables.
const DEFAULT_ROWS: u64 = 100_000;
/// How a statement that counts rows starts, without its spaces.
const COUNT: &str = "SELECTCOUNT(*)";
/// Said once per run, since nothing about the rows tells that the query did not make them.
const NOTICE: &str = "NOTICE: The demo returns sample rows and does not run your SQL. \
Add a PostgreSQL connection to run real queries.";

const SCHEMAS: [&str; 2] = ["audit", "public"];

/// What the demo's schemas hold besides their tables, so the sidebar shows every group.
const OTHERS: [(&str, &str, ObjectKind, Option<&str>); 6] = [
    ("public", "order_totals", ObjectKind::View, None),
    ("public", "daily_sales", ObjectKind::MaterializedView, None),
    ("public", "order_total", ObjectKind::Function, Some("bigint")),
    ("public", "orders_id_seq", ObjectKind::Sequence, None),
    ("public", "order_status", ObjectKind::Enum, None),
    ("audit", "record_event", ObjectKind::Procedure, Some("text")),
];

const ORDER_TOTALS: &str = "\
CREATE OR REPLACE VIEW public.order_totals AS
SELECT order_id, sum(quantity * unit_price) AS total
FROM public.order_lines
GROUP BY order_id;";

const ORDER_TOTAL: &str = "\
CREATE OR REPLACE FUNCTION public.order_total(bigint)
 RETURNS numeric
 LANGUAGE sql
 STABLE
AS $function$
    SELECT coalesce(sum(quantity * unit_price), 0)
    FROM public.order_lines
    WHERE order_id = $1
$function$;";

const RECORD_EVENT: &str = "\
CREATE OR REPLACE PROCEDURE audit.record_event(text)
 LANGUAGE sql
AS $procedure$
    INSERT INTO audit.events (note) VALUES ($1)
$procedure$;";

/// The one demo table without a primary key. Its `metadata` stands for a column the server
/// cannot sort, so no order gives each of its rows one place.
const KEYLESS: &str = "events";

const TABLES: [(&str, &str, u64); 5] = [
    ("public", "customers", 2_500),
    ("public", "order_lines", 100_000),
    ("public", "orders", 25_000),
    ("public", "products", 480),
    ("audit", "events", 60_000),
];

pub struct DemoDriver;

impl Driver for DemoDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    /// Its runs answer at once, so there is never one that cannot be stopped.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: true,
            databases: false,
            cancel: true,
            transactions: true,
            transactional_ddl: false,
            explain: &[],
            column_origin: false,
            structure: &[],
        }
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::<DemoSession>::default())
    }

    /// Generated in memory, so headless scenes and tests run it in place and stay deterministic.
    fn is_immediate(&self) -> bool {
        true
    }
}

/// Changes nothing, but knows whether a `BEGIN` it was sent has ended.
#[derive(Default)]
struct DemoSession {
    transaction: Transaction,
    /// Whether this script has sent [`NOTICE`].
    told: bool,
}

impl Session for DemoSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo {
            database: DATABASE.to_owned(),
            version: String::new(),
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(vec![DATABASE.to_owned()])
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(tables())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Ok(SCHEMAS
            .iter()
            .map(|&name| SchemaInfo {
                name: name.to_owned(),
                owner: None,
                comment: None,
                search_order: (name == "public").then_some(1),
            })
            .collect())
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        let tables = tables().into_iter().map(|t| SchemaObject {
            object: t.object,
            kind: t.kind,
            estimated_rows: t.estimated_rows,
            comment: None,
            arguments: None,
            returns: None,
        });
        let others = OTHERS.iter().map(|&(schema, name, kind, arguments)| SchemaObject {
            object: ObjectRef::new(Some(schema), name),
            kind,
            estimated_rows: None,
            comment: None,
            arguments: arguments.map(str::to_owned),
            returns: (kind == ObjectKind::Function).then(|| "numeric".to_owned()),
        });
        let mut objects: Vec<SchemaObject> = tables
            .chain(others)
            .filter(|o| o.object.schema.as_deref() == schema)
            .collect();
        objects.sort_by(|a, b| a.object.name.cmp(&b.object.name));
        Ok(objects)
    }

    /// Every demo table has the order lines' columns; only `events` has no primary key.
    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        let found = tables()
            .into_iter()
            .find(|t| t.object == *table)
            .ok_or_else(|| DbError::new(format!("relation \"{}\" does not exist", table.name)))?;
        let columns = COLUMNS
            .iter()
            .map(|&(name, ty, class)| ColumnInfo {
                name: name.to_owned(),
                type_name: ty.to_owned(),
                type_class: class,
                base_type: None,
                has_equality: true,
                orderable: table.name != KEYLESS || class != TypeClass::Json,
                ties_differ: false,
                nullable: name != "id",
                default: None,
                identity: None,
                generated: None,
                comment: None,
                enum_values: Vec::new(),
            })
            .collect();
        let primary_key = (table.name != KEYLESS).then(|| Key {
            name: format!("{}_pkey", table.name),
            columns: vec!["id".to_owned()],
        });
        Ok(TableStructure {
            kind: Some(found.kind),
            columns,
            primary_key,
            estimated_rows: found.estimated_rows,
            ..TableStructure::default()
        })
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        let structure = self.table_structure(&object.object)?;
        let source = CreateSource {
            columns: structure
                .columns
                .into_iter()
                .map(|c| ColumnSource {
                    name: c.name,
                    type_name: c.type_name,
                    collation: None,
                    not_null: !c.nullable,
                    value: ColumnValue::Given,
                    comment: None,
                })
                .collect(),
            constraints: structure
                .primary_key
                .into_iter()
                .map(|key| ConstraintSource {
                    name: key.name,
                    definition: format!("PRIMARY KEY ({})", key.columns.join(", ")),
                    after_indexes: false,
                })
                .collect(),
            ..CreateSource::default()
        };
        Ok(create_sql(&object.object, object.kind, &source, &AnsiDialect))
    }

    fn editable_definition(&mut self, target: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError> {
        let (sql, what) = match (target.schema(), target.name()) {
            (Some("public"), "order_totals") => (ORDER_TOTALS, "view"),
            (Some("public"), "order_total") => (ORDER_TOTAL, "function"),
            (Some("audit"), "record_event") => (RECORD_EVENT, "procedure"),
            _ => return Err(DbError::new("the demo keeps no definition of it")),
        };
        Ok(Some(EditableDefinition {
            sql: sql.to_owned(),
            about: format!("Saving replaces the {what}, which keeps its rights, its comment and what uses it."),
            recreate: format!("Dropping the {what} and creating it again would lose its rights and comment."),
            notes: Vec::new(),
            as_of_transaction: false,
        }))
    }

    fn begin_script(&mut self) {
        self.told = false;
    }

    /// Every statement returns order lines: as many as the table it names holds, up to the cap,
    /// from its `OFFSET` and no more than its `LIMIT`. `SELECT COUNT(*)` returns how many that is,
    /// and a statement that begins or ends a transaction or changes the schema returns nothing. One
    /// that writes rows fails. The first statement of a script that returns rows also gets [`NOTICE`].
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let started = Instant::now();
        if let Some(transaction) = transaction_after(sql) {
            self.transaction = transaction;
            sink(Event::Transaction(transaction));
            sink(Event::Finished(Finish::Changed(0, started.elapsed())));
            return Ok(());
        }
        if changes_rows(sql) {
            return Err(DbError::new("the demo's data cannot be changed"));
        }
        let held = rows_named(sql).unwrap_or(DEFAULT_ROWS);
        if !std::mem::replace(&mut self.told, true) {
            sink(Event::Notice(NOTICE.to_owned()));
        }
        if changes_schema(sql, AnsiDialect.flavor()) {
            sink(Event::Finished(Finish::Changed(0, started.elapsed())));
            return Ok(());
        }
        if is_count(sql) {
            sink(Event::Begin(vec![Column::new(0, "count", "int8", TypeClass::Number)]));
            sink(Event::Rows(vec![Box::from([Some(held.to_string().into_boxed_str())])]));
            sink(Event::Finished(Finish::Done(started.elapsed())));
            return Ok(());
        }
        let offset = clause(sql, "OFFSET").unwrap_or(0).min(held);
        let count = clause(sql, "LIMIT").map_or(held - offset, |limit| limit.min(held - offset));
        let cap = options.row_cap.map_or(u64::MAX, |cap| cap as u64);
        sink(Event::Begin(columns()));
        sink(Event::Rows(rows(offset, count.min(cap))));
        let took = started.elapsed();
        sink(Event::Finished(if count > cap {
            Finish::Capped(took)
        } else {
            Finish::Done(took)
        }));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(NothingToCancel)
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }
}

/// Where the transaction stands after `sql`, when it begins or ends one.
fn transaction_after(sql: &str) -> Option<Transaction> {
    if transaction_end(sql, Flavor::Generic).is_some() {
        return Some(Transaction::Idle);
    }
    let mut words = tokens(sql, Flavor::Generic)
        .filter(|token| token.kind != TokenKind::Comment)
        .map(|token| token.text(sql).to_ascii_uppercase());
    let begins = match words.next()?.as_str() {
        "BEGIN" => true,
        "START" => words.next().as_deref() == Some("TRANSACTION"),
        _ => false,
    };
    begins.then_some(Transaction::Open)
}

/// Whether `sql` is a statement that writes rows, by its first word.
fn changes_rows(sql: &str) -> bool {
    let first = tokens(sql, Flavor::Generic).find(|token| token.kind != TokenKind::Comment);
    let first = first.map(|token| token.text(sql).to_ascii_uppercase());
    matches!(first.as_deref(), Some("INSERT" | "UPDATE" | "DELETE"))
}

/// How many rows the first demo table that `sql` reads or writes holds, its name quoted or not and
/// with or without its schema.
fn rows_named(sql: &str) -> Option<u64> {
    let tokens: Vec<_> = tokens(sql, Flavor::Postgres)
        .filter(|token| token.kind != TokenKind::Comment)
        .collect();
    let name = |at: usize| {
        let token = tokens.get(at)?;
        match token.kind {
            TokenKind::Word => Some(token.text(sql).to_ascii_lowercase()),
            TokenKind::QuotedIdentifier => Some(token.text(sql).trim_matches('"').to_owned()),
            _ => None,
        }
    };
    let held = |at: usize| {
        let first = name(at)?;
        let (schema, table) = match tokens.get(at + 1).map(|token| token.text(sql)) {
            Some(".") => (Some(first), name(at + 2)?),
            _ => (None, first),
        };
        TABLES
            .iter()
            .find(|t| t.1 == table && schema.as_deref().is_none_or(|schema| t.0 == schema))
            .map(|t| t.2)
    };
    let leads_to_a_table = |at: usize| {
        let word = tokens[at].text(sql);
        ["FROM", "JOIN", "INTO", "UPDATE"]
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
    };
    (0..tokens.len())
        .filter(|&at| leads_to_a_table(at))
        .find_map(|at| held(at + 1))
}

/// Whether `sql` starts by counting rows, in any case and with any space between its parts.
fn is_count(sql: &str) -> bool {
    let start: String = sql.chars().filter(|c| !c.is_whitespace()).take(COUNT.len()).collect();
    start.eq_ignore_ascii_case(COUNT)
}

/// The number after `word` in `sql`, as `LIMIT 1000` or `limit 1000` writes it.
pub(crate) fn clause(sql: &str, word: &str) -> Option<u64> {
    let mut words = sql.split_whitespace();
    words.find(|w| w.eq_ignore_ascii_case(word))?;
    words.next()?.parse().ok()
}

/// A demo run finishes before anyone could stop it.
struct NothingToCancel;

impl Cancel for NothingToCancel {
    fn cancel(&self) {}
}

fn tables() -> Vec<DbObject> {
    TABLES
        .iter()
        .map(|&(schema, name, rows)| DbObject {
            object: ObjectRef::new(Some(schema), name),
            kind: ObjectKind::Table,
            estimated_rows: Some(rows),
        })
        .collect()
}

/// `count` generated tables in `schema`, for showing how the sidebar copes with a large catalog.
pub fn many_tables(schema: &str, count: usize) -> Vec<SchemaObject> {
    (0..count)
        .map(|i| SchemaObject {
            object: ObjectRef::new(Some(schema), &format!("table_{i:05}")),
            kind: ObjectKind::Table,
            estimated_rows: Some((i as u64 * 7_919) % 2_000_000),
            comment: None,
            arguments: None,
            returns: None,
        })
        .collect()
}

const COLUMNS: [(&str, &str, TypeClass); 14] = [
    ("id", "int8", TypeClass::Number),
    ("order_id", "int8", TypeClass::Number),
    ("sku", "text", TypeClass::Text),
    ("product", "text", TypeClass::Text),
    ("quantity", "int4", TypeClass::Number),
    ("unit_price", "numeric", TypeClass::Number),
    ("discount", "numeric", TypeClass::Number),
    ("currency", "bpchar", TypeClass::Text),
    ("status", "text", TypeClass::Text),
    ("warehouse", "text", TypeClass::Text),
    ("shipped_at", "timestamptz", TypeClass::DateTime),
    ("tracking_code", "text", TypeClass::Text),
    ("note", "text", TypeClass::Text),
    ("metadata", "jsonb", TypeClass::Json),
];
const PRODUCTS: [&str; 8] = [
    "Walnut desk",
    "Task lamp",
    "Monitor arm",
    "Felt desk pad",
    "Cable tray",
    "Laptop stand",
    "Bookshelf, oak",
    "Desk drawer",
];
const STATUSES: [&str; 5] = ["pending", "packed", "shipped", "delivered", "returned"];
const WAREHOUSES: [&str; 4] = ["ANR-1", "RTM-2", "LEJ-1", "LYS-3"];
const CURRENCIES: [&str; 3] = ["EUR", "USD", "GBP"];
const NOTES: [&str; 4] = [
    "Leave at the reception desk",
    "Fragile: glass top",
    "Call before delivery.\nGate code on file",
    "Gift wrap",
];

fn columns() -> Vec<Column> {
    COLUMNS
        .iter()
        .enumerate()
        .map(|(i, &(name, ty, class))| Column::new(i, name, ty, class))
        .collect()
}

/// The same `count` rows after the first `offset` on every run.
fn rows(offset: u64, count: u64) -> Vec<Row> {
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pick = |list: &[&'static str], r: u64| list[(r % list.len() as u64) as usize];
    let mut all: Vec<Row> = (1..=offset + count)
        .map(|id| {
            let r = next();
            let shipped = r >> 5 & 7 != 0;
            let some = |v: String| Some(v.into_boxed_str());
            Box::from([
                some(id.to_string()),
                some((id / 4 + 1).to_string()),
                some(format!("SKU-{:05}", r >> 9 & 0xffff)),
                some(pick(&PRODUCTS, r >> 3).to_owned()),
                some((r >> 13 & 7).wrapping_add(1).to_string()),
                some(format!("{}.{:02}", r >> 17 & 0x3ff, (r >> 27 & 0x7f) % 100)),
                (r >> 31 & 3 == 0).then(|| format!("0.{:02}", (r >> 33 & 7) * 5).into_boxed_str()),
                some(pick(&CURRENCIES, r >> 37).to_owned()),
                some(pick(&STATUSES, r >> 41).to_owned()),
                some(pick(&WAREHOUSES, r >> 45).to_owned()),
                shipped.then(|| {
                    format!(
                        "2026-{:02}-{:02} {:02}:{:02}:00+01",
                        r >> 47 & 11 | 1,
                        (r >> 51) % 28 + 1,
                        (r >> 55) % 24,
                        (r >> 58) % 60
                    )
                    .into_boxed_str()
                }),
                shipped.then(|| format!("1Z{:012X}", r & 0xffff_ffff_ffff).into_boxed_str()),
                (r >> 21 & 15 == 0).then(|| pick(&NOTES, r >> 25).into()),
                some(format!(
                    "{{\"channel\": \"{}\", \"priority\": {}}}",
                    if r & 1 == 0 { "web" } else { "store" },
                    r >> 61 & 3
                )),
            ])
        })
        .collect();
    all.split_off(offset.min(all.len() as u64) as usize)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use quary_core::script::{OnError, run_script};
    use quary_core::split::split;

    use super::*;

    fn run_with(sql: &str, options: &RunOptions) -> Vec<Event> {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let mut events = Vec::new();
        session
            .run(sql, options, &mut |event| events.push(event))
            .expect("the demo never fails");
        events
    }

    fn run(sql: &str) -> Vec<Event> {
        run_with(sql, &RunOptions::default())
    }

    fn row_count(events: &[Event]) -> usize {
        events
            .iter()
            .map(|event| match event {
                Event::Rows(rows) => rows.len(),
                _ => 0,
            })
            .sum()
    }

    #[test]
    fn the_demo_driver_describes_itself_through_the_trait() {
        let driver: Box<dyn Driver> = Box::new(DemoDriver);
        assert_eq!(driver.kind(), DriverKind::Demo);
        assert!(driver.is_immediate());
        let mut session = driver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        assert_eq!(session.server_info().map(|info| info.database), Ok("demo".to_owned()));
        assert_eq!(session.databases(), Ok(vec!["demo".to_owned()]));
        session.canceller().cancel();
    }

    #[test]
    fn the_demo_follows_the_statements_that_begin_and_end_a_transaction() {
        for sql in ["BEGIN", "begin;", "START TRANSACTION", "-- now\nBEGIN"] {
            assert_eq!(transaction_after(sql), Some(Transaction::Open), "{sql}");
        }
        for sql in ["COMMIT", "END", "ROLLBACK", "ABORT", "rollback work"] {
            assert_eq!(transaction_after(sql), Some(Transaction::Idle), "{sql}");
        }
        for sql in ["ROLLBACK TO SAVEPOINT a", "SAVEPOINT a", "SELECT 1", "START", ""] {
            assert_eq!(transaction_after(sql), None, "{sql}");
        }
    }

    #[test]
    fn the_demo_lists_its_tables_ordered_by_schema_as_inserted() {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let objects = session.objects().expect("the demo always lists");
        let names: Vec<&str> = objects.iter().map(|o| o.object.name.as_str()).collect();
        assert_eq!(names, ["customers", "order_lines", "orders", "products", "events"]);
        assert!(objects.iter().all(|o| o.kind == ObjectKind::Table));
        assert_eq!(objects[4].object.schema.as_deref(), Some("audit"));
        assert_eq!(objects[0].estimated_rows, Some(2_500));
    }

    #[test]
    fn the_demo_describes_its_schemas_and_every_kind_of_object() {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let schemas = session.schemas().expect("the demo lists its schemas");
        assert_eq!(schemas.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), SCHEMAS);
        let public = session.schema_objects(Some("public")).expect("the demo lists public");
        assert!(public.windows(2).all(|w| w[0].object.name <= w[1].object.name));
        assert!(public.iter().any(|o| o.kind == ObjectKind::MaterializedView));
        assert_eq!(session.schema_objects(Some("audit")).map(|o| o.len()), Ok(2));
        assert_eq!(session.schema_objects(None).map(|o| o.len()), Ok(0));
        assert_eq!(many_tables("public", 3)[2].object.name, "table_00002");
    }

    #[test]
    fn selecting_a_demo_table_streams_its_rows_between_begin_and_finished() {
        let products = ObjectRef::new(Some("public"), "products");
        let events = run(&DemoDriver.dialect().select_all(&products));
        assert_eq!(events.first(), Some(&Event::Notice(NOTICE.to_owned())));
        assert!(matches!(events.get(1), Some(Event::Begin(columns)) if columns.len() == 14));
        assert!(matches!(events.last(), Some(Event::Finished(Finish::Done(_)))));
        assert_eq!(row_count(&events), 480);
    }

    #[test]
    fn a_script_says_once_that_the_demo_does_not_run_its_sql() {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let sql = "SELECT 1;\nSELECT COUNT(*) FROM orders;\nSELECT * FROM products";
        let statements: Vec<_> = split(sql, Flavor::Postgres).into_iter().map(|s| s.range).collect();
        for run in 0..2 {
            let mut told = Vec::new();
            let mut statement = 0;
            run_script(
                session.as_mut(),
                sql,
                &statements,
                &RunOptions::default(),
                OnError::Stop,
                &|| false,
                &mut |event| match event {
                    Event::Statement(index) => statement = index,
                    Event::Notice(notice) => told.push((statement, notice)),
                    _ => {}
                },
            )
            .expect("the demo never fails");
            assert_eq!(statement, 2, "every statement ran");
            assert_eq!(told, [(0, NOTICE.to_owned())], "run {run}");
        }
    }

    #[test]
    fn a_statement_returns_as_many_rows_as_the_table_it_names_holds() {
        for (sql, rows) in [
            ("SELECT currency FROM orders WHERE currency = 'USD'", 25_000),
            ("select * from public.orders o", 25_000),
            ("SELECT * FROM \"public\".\"orders\"", 25_000),
            ("SELECT * FROM \"orders\"", 25_000),
            ("SELECT * FROM PUBLIC . Products", 480),
            ("SELECT * FROM events", 60_000),
            ("SELECT EXTRACT(day FROM shipped_at) FROM -- orders\n products", 480),
            ("SELECT * FROM nothing JOIN customers USING (id)", 2_500),
            ("UPDATE products SET note = 'from orders'", 480),
            ("INSERT INTO products (sku) SELECT sku FROM orders", 480),
            ("DELETE FROM customers", 2_500),
            ("SELECT * FROM audit.orders", 100_000),
            ("SELECT * FROM \"Orders\"", 100_000),
            ("SELECT 'from orders'", 100_000),
        ] {
            assert_eq!(rows_named(sql).unwrap_or(DEFAULT_ROWS), rows, "{sql}");
        }
        assert_eq!(row_count(&run("SELECT * FROM products WHERE id = 1")), 480);
    }

    #[test]
    fn other_sql_returns_the_default_number_of_rows() {
        assert_eq!(row_count(&run("SELECT now()")), 100_000);
    }

    #[test]
    fn a_demo_transaction_is_open_until_it_ends() {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let mut after = |sql: &str| {
            let ran = session.run(sql, &RunOptions::default(), &mut |_| {});
            ran.expect("the demo never fails");
            session.transaction_state()
        };
        assert_eq!(after("begin;"), Transaction::Open);
        assert_eq!(after("SELECT * FROM \"public\".\"products\""), Transaction::Open);
        assert_eq!(after("COMMIT"), Transaction::Idle);
    }

    #[test]
    fn the_row_cap_cuts_a_demo_result_short_and_says_so() {
        let options = RunOptions {
            row_cap: Some(480),
            ..RunOptions::default()
        };
        let run = |sql: &str| run_with(sql, &options);
        let capped = run("SELECT now()");
        assert_eq!(row_count(&capped), 480);
        assert!(matches!(capped.last(), Some(Event::Finished(Finish::Capped(_)))));
        let exact = run("SELECT * FROM \"public\".\"products\"");
        assert_eq!(row_count(&exact), 480);
        assert!(matches!(exact.last(), Some(Event::Finished(Finish::Done(_)))));
    }

    #[test]
    fn a_page_is_the_rows_after_its_offset_up_to_its_limit() {
        let sql = "SELECT * FROM \"public\".\"products\"\nORDER BY \"id\" ASC\nLIMIT 100 OFFSET 450";
        let events = run(sql);
        assert_eq!(row_count(&events), 30);
        let first = events.iter().find_map(|e| match e {
            Event::Rows(rows) => rows.first().cloned(),
            _ => None,
        });
        assert_eq!(first.and_then(|r| r[0].clone()).as_deref(), Some("451"));
        assert_eq!(rows(2, 1)[0], rows(0, 3)[2]);
        assert_eq!(row_count(&run("select * from products limit 100 offset 450")), 30);
        for sql in [
            "SELECT COUNT(*)\nFROM \"public\".\"orders\"",
            "select count(*) from orders",
            "Select count ( * ) from orders",
        ] {
            let count = run(sql);
            assert!(
                matches!(&count[2], Event::Rows(rows) if rows[0][0].as_deref() == Some("25000")),
                "{sql}"
            );
        }
        assert_eq!(row_count(&run("SELECT count(id) FROM orders")), 25_000);
    }

    #[test]
    fn every_demo_table_but_events_has_a_primary_key() {
        let mut session = DemoDriver
            .connect(&ConnectionTarget::default())
            .expect("the demo always connects");
        let orders = session
            .table_structure(&ObjectRef::new(Some("public"), "orders"))
            .expect("the demo describes its tables");
        assert_eq!(orders.row_key(), Some(&["id".to_owned()][..]));
        assert_eq!(orders.estimated_rows, Some(25_000));
        let events = session
            .table_structure(&ObjectRef::new(Some("audit"), "events"))
            .expect("the demo describes its tables");
        assert_eq!(events.row_key(), None);
        assert!(session.table_structure(&ObjectRef::new(None, "nothing")).is_err());
    }

    #[test]
    fn unit_prices_have_every_number_of_cents_from_0_to_99() {
        let price = COLUMNS
            .iter()
            .position(|c| c.0 == "unit_price")
            .expect("order lines have a price");
        let cents: BTreeSet<u64> = rows(0, 10_000)
            .iter()
            .filter_map(|row| row[price].as_deref()?.split_once('.')?.1.parse().ok())
            .collect();
        assert_eq!(cents, (0..100).collect::<BTreeSet<u64>>());
    }

    #[test]
    fn demo_columns_carry_their_type_class() {
        let columns = columns();
        let class = |name: &str| columns.iter().find(|c| c.name == name).map(|c| c.class);
        assert_eq!(class("quantity"), Some(TypeClass::Number));
        assert_eq!(class("sku"), Some(TypeClass::Text));
        assert_eq!(class("shipped_at"), Some(TypeClass::DateTime));
        assert_eq!(class("metadata"), Some(TypeClass::Json));
        assert!(rows(0, 3).iter().all(|row| row.len() == columns.len()));
    }
}
