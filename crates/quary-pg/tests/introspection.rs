//! The schema model read from a real server's catalog, checked against the fixture schema.
//! Ignored by default and skipped when no server is named:
//! `QUARY_TEST_POSTGRES_URL=postgres://… cargo test -p quary-pg --test introspection -- --ignored`.

use std::time::Instant;

use quary_core::driver::{Driver, RunOptions, Session};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnInfo, ForeignKey, Generated, Identity, ReferentialAction, SchemaObject, TableStructure, TriggerEvent,
    TriggerTiming, create_table_sql, create_view_sql,
};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;

fn session() -> Option<Box<dyn Session>> {
    quary_testkit::pg()
}

fn exec(session: &mut dyn Session, sql: &str) {
    if let Err(err) = session.run(sql, &RunOptions::default(), &mut |_| {}) {
        panic!("{sql} failed: {err}");
    }
}

fn public(name: &str) -> ObjectRef {
    ObjectRef::new(Some("public"), name)
}

fn structure(session: &mut dyn Session, table: &ObjectRef) -> TableStructure {
    session
        .table_structure(table)
        .unwrap_or_else(|err| panic!("structure of {table:?}: {err}"))
}

fn column<'a>(table: &'a TableStructure, name: &str) -> &'a ColumnInfo {
    table
        .column(name)
        .unwrap_or_else(|| panic!("no column {name} in {:?}", names(&table.columns)))
}

fn names(columns: &[ColumnInfo]) -> Vec<&str> {
    columns.iter().map(|c| c.name.as_str()).collect()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn find<'a>(objects: &'a [SchemaObject], name: &str) -> &'a SchemaObject {
    let found: Vec<&SchemaObject> = objects.iter().filter(|o| o.object.name == name).collect();
    assert_eq!(found.len(), 1, "{name} listed once");
    found[0]
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_public_schema_lists_every_fixture_object() {
    let Some(mut session) = session() else { return };
    let schemas = session.schemas().expect("schemas");
    assert!(schemas.iter().any(|s| s.name == "public"));
    assert!(
        !schemas
            .iter()
            .any(|s| s.name.starts_with("pg_") || s.name == "information_schema")
    );
    let objects = session.schema_objects(Some("public")).expect("objects");
    let expected = [
        ("every_type", ObjectKind::Table),
        ("event_log", ObjectKind::Table),
        ("customers", ObjectKind::Table),
        ("orders", ObjectKind::Table),
        ("order_lines", ObjectKind::Table),
        ("Mixed Case \"Quoted\" Table", ObjectKind::Table),
        ("café_menü", ObjectKind::Table),
        ("big_table", ObjectKind::Table),
        ("every_type_id_seq", ObjectKind::Sequence),
        ("customers_id_seq", ObjectKind::Sequence),
        ("orders_id_seq", ObjectKind::Sequence),
        ("customer_orders", ObjectKind::View),
        ("order_totals", ObjectKind::MaterializedView),
        ("order_total", ObjectKind::Function),
        ("touch_updated_at", ObjectKind::Function),
        ("mood", ObjectKind::Enum),
        ("positive_int", ObjectKind::Domain),
    ];
    for (name, kind) in expected {
        let object = find(&objects, name);
        assert_eq!(object.kind, kind, "{name}");
        assert_eq!(object.object, public(name));
    }
    assert_eq!(
        find(&objects, "order_total").arguments.as_deref(),
        Some("wanted bigint")
    );
    assert_eq!(find(&objects, "touch_updated_at").arguments.as_deref(), Some(""));
    assert_eq!(find(&objects, "orders").arguments, None);
    let big = find(&objects, "big_table")
        .estimated_rows
        .expect("big_table was analyzed");
    assert!((90_000..=110_000).contains(&big), "{big}");
    assert_eq!(find(&objects, "order_totals").estimated_rows, Some(3));
    assert_eq!(find(&objects, "customer_orders").estimated_rows, None);
    let mut sorted = objects.clone();
    sorted.sort_by(|a, b| a.object.name.cmp(&b.object.name));
    assert!(objects.iter().all(|o| o.object.schema.as_deref() == Some("public")));
    assert_eq!(objects.len(), sorted.len());
}

#[test]
#[ignore = "needs a Postgres server"]
fn only_columns_the_server_cannot_sort_are_left_out_of_a_stable_order() {
    let Some(mut session) = session() else { return };
    let table = structure(&mut *session, &public("every_type"));
    let unsortable: Vec<&str> = table
        .columns
        .iter()
        .filter(|c| !c.orderable)
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(unsortable, ["xml_col", "point_col"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn every_column_has_its_type_class_and_shape() {
    let Some(mut session) = session() else { return };
    let table = structure(&mut *session, &public("every_type"));
    assert_eq!(table.columns.len(), 35);
    assert_eq!(table.columns[0].name, "id");
    assert_eq!(table.columns[34].name, "domain_col");
    let id = column(&table, "id");
    assert_eq!(
        (id.type_name.as_str(), id.type_class, id.nullable),
        ("bigint", TypeClass::Number, false)
    );
    assert_eq!(id.identity, Some(Identity::Always));
    assert_eq!(id.default, None);
    assert!(!id.is_writable());
    let expected = [
        ("small_int", "smallint", TypeClass::Number),
        ("numeric_col", "numeric(12,4)", TypeClass::Number),
        ("money_col", "money", TypeClass::Number),
        ("bool_col", "boolean", TypeClass::Bool),
        ("char_col", "character(4)", TypeClass::Text),
        ("varchar_col", "character varying(40)", TypeClass::Text),
        ("bytea_col", "bytea", TypeClass::Binary),
        ("timetz_col", "time with time zone", TypeClass::DateTime),
        ("timestamptz_col", "timestamp with time zone", TypeClass::DateTime),
        ("interval_col", "interval", TypeClass::DateTime),
        ("uuid_col", "uuid", TypeClass::Uuid),
        ("json_col", "json", TypeClass::Json),
        ("jsonb_col", "jsonb", TypeClass::Json),
        ("inet_col", "inet", TypeClass::Other),
        ("bit_col", "bit(8)", TypeClass::Other),
        ("int_array", "integer[]", TypeClass::Array),
        ("text_array", "text[]", TypeClass::Array),
        ("int_range", "int4range", TypeClass::Other),
        ("enum_col", "mood", TypeClass::Enum),
        ("domain_col", "positive_int", TypeClass::Number),
    ];
    for (name, type_name, class) in expected {
        let c = column(&table, name);
        assert_eq!((c.type_name.as_str(), c.type_class), (type_name, class), "{name}");
        assert!(c.nullable, "{name}");
        assert!(
            c.default.is_none() && c.identity.is_none() && c.generated.is_none(),
            "{name}"
        );
    }
    assert_eq!(column(&table, "enum_col").enum_values, strings(&["sad", "ok", "happy"]));
    assert!(column(&table, "text_col").enum_values.is_empty());
    let key = table.primary_key.as_ref().expect("every_type has a primary key");
    assert_eq!(
        (key.name.as_str(), key.columns.clone()),
        ("every_type_pkey", strings(&["id"]))
    );
    assert!(table.checks.is_empty(), "{:?}", table.checks);
    assert_eq!(table.estimated_rows, Some(3));
}

#[test]
#[ignore = "needs a Postgres server"]
fn defaults_nullability_and_a_table_without_keys() {
    let Some(mut session) = session() else { return };
    let log = structure(&mut *session, &public("event_log"));
    assert_eq!(names(&log.columns), ["logged_at", "level", "message"]);
    assert_eq!(column(&log, "logged_at").default.as_deref(), Some("now()"));
    assert!(!column(&log, "logged_at").nullable && !column(&log, "level").nullable);
    assert!(column(&log, "message").nullable);
    assert_eq!(log.primary_key, None);
    assert!(log.unique_keys.is_empty() && log.indexes.is_empty() && log.foreign_keys.is_empty());
    assert_eq!(log.row_key(), None);
    let orders = structure(&mut *session, &public("orders"));
    assert_eq!(column(&orders, "status").default.as_deref(), Some("'open'::text"));
    assert_eq!(column(&orders, "id").identity, Some(Identity::ByDefault));
    assert!(column(&orders, "id").is_writable());
}

#[test]
#[ignore = "needs a Postgres server"]
fn keys_point_both_ways() {
    let Some(mut session) = session() else { return };
    let customers = structure(&mut *session, &public("customers"));
    assert_eq!(customers.unique_keys.len(), 1);
    assert_eq!(customers.unique_keys[0].name, "customers_email_key");
    assert_eq!(customers.unique_keys[0].columns, strings(&["email"]));
    let customer_fk = ForeignKey {
        name: "orders_customer_id_fkey".to_owned(),
        table: public("orders"),
        columns: strings(&["customer_id"]),
        referenced_table: public("customers"),
        referenced_columns: strings(&["id"]),
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::Cascade,
    };
    assert!(customers.foreign_keys.is_empty());
    assert_eq!(customers.referenced_by, std::slice::from_ref(&customer_fk));
    let orders = structure(&mut *session, &public("orders"));
    assert_eq!(orders.foreign_keys, [customer_fk]);
    assert_eq!(orders.referenced_by.len(), 1);
    assert_eq!(orders.referenced_by[0].name, "order_lines_order_id_fkey");
    assert_eq!(orders.referenced_by[0].table, public("order_lines"));
    let lines = structure(&mut *session, &public("order_lines"));
    let key = lines.primary_key.as_ref().expect("order_lines has a primary key");
    assert_eq!(key.columns, strings(&["order_id", "line_no"]));
    assert_eq!(lines.row_key(), Some(&strings(&["order_id", "line_no"])[..]));
    assert_eq!(lines.checks.len(), 1);
    assert_eq!(lines.checks[0].name, "order_lines_quantity_check");
    assert_eq!(lines.checks[0].definition, "CHECK (quantity > 0)");
    assert_eq!(lines.foreign_keys[0].referenced_table, public("orders"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn indexes_and_triggers() {
    let Some(mut session) = session() else { return };
    let orders = structure(&mut *session, &public("orders"));
    let index_names: Vec<&str> = orders.indexes.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(index_names, ["orders_customer_id_idx", "orders_pkey"]);
    let by_customer = &orders.indexes[0];
    assert_eq!(by_customer.columns, strings(&["customer_id"]));
    assert!(!by_customer.unique && !by_customer.primary && by_customer.valid);
    assert_eq!(by_customer.method, "btree");
    assert_eq!(by_customer.predicate, None);
    assert_eq!(
        by_customer.definition,
        "CREATE INDEX orders_customer_id_idx ON public.orders USING btree (customer_id)"
    );
    assert!(orders.indexes[1].unique && orders.indexes[1].primary);
    assert_eq!(orders.triggers.len(), 1);
    let trigger = &orders.triggers[0];
    assert_eq!(trigger.name, "orders_touch_updated_at");
    assert_eq!(
        (
            trigger.timing,
            trigger.events.clone(),
            trigger.for_each_row,
            trigger.enabled
        ),
        (TriggerTiming::Before, vec![TriggerEvent::Update], true, true)
    );
    assert_eq!(trigger.function, public("touch_updated_at"));
    assert!(
        trigger
            .definition
            .starts_with("CREATE TRIGGER orders_touch_updated_at BEFORE UPDATE ON orders FOR EACH ROW"),
        "{}",
        trigger.definition
    );
    let big = structure(&mut *session, &public("big_table"));
    assert!(big.size_bytes.is_some_and(|n| n > 1_000_000), "{:?}", big.size_bytes);
}

#[test]
#[ignore = "needs a Postgres server"]
fn quoted_and_unicode_names_round_trip() {
    let Some(mut session) = session() else { return };
    let mixed = public("Mixed Case \"Quoted\" Table");
    let table = structure(&mut *session, &mixed);
    assert_eq!(names(&table.columns), ["Id", "select", "with space", "semi;colon--"]);
    assert_eq!(
        table.primary_key.as_ref().map(|k| k.columns.clone()),
        Some(strings(&["Id"]))
    );
    assert_eq!(table.indexes[0].columns, strings(&["Id"]));
    let cafe = structure(&mut *session, &public("café_menü"));
    assert_eq!(names(&cafe.columns), ["id", "naïve_name", "日本語", "🦀 crab"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn views_and_routines_show_their_definitions() {
    let Some(mut session) = session() else { return };
    let objects = session.schema_objects(Some("public")).expect("objects");
    let view = session
        .definition(find(&objects, "customer_orders"))
        .expect("view definition");
    let d = PgDriver.dialect();
    let qualified = |name: &str| d.qualified(&public(name));
    assert!(
        view.starts_with(&format!("CREATE VIEW {} AS\n", qualified("customer_orders"))),
        "{view}"
    );
    assert!(
        view.contains("JOIN orders o ON o.customer_id = c.id") && view.ends_with(';'),
        "{view}"
    );
    let totals = session
        .definition(find(&objects, "order_totals"))
        .expect("materialized view definition");
    assert!(
        totals.starts_with(&format!("CREATE MATERIALIZED VIEW {} AS\n", qualified("order_totals"))),
        "{totals}"
    );
    let total = session
        .definition(find(&objects, "order_total"))
        .expect("function definition");
    assert!(
        total.starts_with("CREATE OR REPLACE FUNCTION public.order_total(wanted bigint)"),
        "{total}"
    );
    let touch = session
        .definition(find(&objects, "touch_updated_at"))
        .expect("trigger function definition");
    assert!(
        touch.contains("RETURNS trigger") && touch.contains("LANGUAGE plpgsql"),
        "{touch}"
    );
    let structure = structure(&mut *session, &public("customer_orders"));
    assert_eq!(names(&structure.columns), ["customer_id", "name", "order_id", "status"]);
    assert_eq!(structure.primary_key, None);
    assert!(session.definition(find(&objects, "orders")).is_err());
    let missing = session
        .table_structure(&public("quary_no_such_table"))
        .expect_err("a missing table fails");
    assert_eq!(missing.sqlstate.as_deref(), Some("42P01"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn every_kind_and_comment_in_a_quoted_schema() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let d = PgDriver.dialect();
    let name = "Intro Spect ü";
    let schema = d.quote_ident(name);
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             COMMENT ON SCHEMA {schema} IS 'for introspection'; \
             CREATE TABLE {schema}.node (id int PRIMARY KEY, parent int REFERENCES {schema}.node ON UPDATE SET NULL, \
               a int, twice int GENERATED ALWAYS AS (a * 2) STORED, code text NOT NULL, \
               CONSTRAINT node_code_key UNIQUE (code)); \
             COMMENT ON TABLE {schema}.node IS 'a tree'; \
             COMMENT ON COLUMN {schema}.node.code IS 'short code'; \
             CREATE UNIQUE INDEX node_upper_code ON {schema}.node (upper(code)) WHERE a > 0; \
             CREATE TABLE {schema}.measure (at date NOT NULL, v int) PARTITION BY RANGE (at); \
             CREATE TABLE {schema}.measure_2026 PARTITION OF {schema}.measure \
               FOR VALUES FROM ('2026-01-01') TO ('2027-01-01'); \
             CREATE TYPE {schema}.pair AS (l int, r int); \
             CREATE PROCEDURE {schema}.tidy(keep int, \"Odd Arg\" text) LANGUAGE sql AS 'SELECT 1'; \
             CREATE FUNCTION {schema}.tidy(keep int) RETURNS int LANGUAGE sql AS 'SELECT keep'; \
             CREATE SEQUENCE {schema}.\"Seq\"",
        ),
    );
    let listed = session.schemas().expect("schemas");
    let info = listed
        .iter()
        .find(|s| s.name == name)
        .expect("the quoted schema is listed");
    assert_eq!(info.comment.as_deref(), Some("for introspection"));
    assert!(info.owner.is_some());
    let objects = session.schema_objects(Some(name)).expect("objects");
    let kinds: Vec<(&str, ObjectKind, Option<&str>)> = objects
        .iter()
        .map(|o| (o.object.name.as_str(), o.kind, o.arguments.as_deref()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Seq", ObjectKind::Sequence, None),
            ("measure", ObjectKind::PartitionedTable, None),
            ("measure_2026", ObjectKind::Table, None),
            ("node", ObjectKind::Table, None),
            ("pair", ObjectKind::Composite, None),
            (
                "tidy",
                ObjectKind::Procedure,
                Some("IN keep integer, IN \"Odd Arg\" text")
            ),
            ("tidy", ObjectKind::Function, Some("keep integer")),
        ]
    );
    assert!(objects.iter().all(|o| o.object.schema.as_deref() == Some(name)));
    assert_eq!(find_kind(&objects, "node").comment.as_deref(), Some("a tree"));
    let procedure = objects
        .iter()
        .find(|o| o.kind == ObjectKind::Procedure)
        .expect("the procedure");
    let text = session.definition(procedure).expect("procedure definition");
    assert!(text.starts_with("CREATE OR REPLACE PROCEDURE"), "{text}");
    let node = structure(session, &ObjectRef::new(Some(name), "node"));
    assert_eq!(node.comment.as_deref(), Some("a tree"));
    assert_eq!(column(&node, "code").comment.as_deref(), Some("short code"));
    assert_eq!(
        column(&node, "twice").generated,
        Some(Generated {
            expression: "a * 2".to_owned(),
            stored: true
        })
    );
    assert_eq!(column(&node, "twice").default, None);
    assert_eq!(node.foreign_keys.len(), 1);
    assert_eq!(node.foreign_keys[0].on_update, ReferentialAction::SetNull);
    assert_eq!(node.foreign_keys[0].on_delete, ReferentialAction::NoAction);
    assert_eq!(
        node.referenced_by, node.foreign_keys,
        "a self reference points both ways"
    );
    let upper = node
        .indexes
        .iter()
        .find(|i| i.name == "node_upper_code")
        .expect("the expression index");
    assert_eq!(upper.columns, strings(&["upper(code)"]));
    assert!(upper.unique && !upper.primary);
    assert_eq!(upper.predicate.as_deref(), Some("a > 0"));
    let measure = structure(session, &ObjectRef::new(Some(name), "measure"));
    assert_eq!(names(&measure.columns), ["at", "v"]);
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn partitioned_tables_show_each_foreign_key_once() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let key = |table: &str, referenced: &str| ForeignKey {
        name: "region_visits_region_id_zone_fkey".to_owned(),
        table: public(table),
        columns: strings(&["region_id", "zone"]),
        referenced_table: public(referenced),
        referenced_columns: strings(&["id", "zone"]),
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    };
    let visits = structure(session, &public("region_visits"));
    assert_eq!(visits.foreign_keys, [key("region_visits", "regions")]);
    assert!(visits.referenced_by.is_empty());
    let visits_2026 = structure(session, &public("region_visits_2026"));
    assert_eq!(
        visits_2026.foreign_keys,
        [key("region_visits_2026", "regions")],
        "a partition keeps the key it inherits"
    );
    let regions = structure(session, &public("regions"));
    assert!(regions.foreign_keys.is_empty());
    assert_eq!(regions.referenced_by, [key("region_visits", "regions")]);
    for partition in ["regions_north", "regions_south"] {
        let referenced = structure(session, &public(partition));
        assert!(referenced.foreign_keys.is_empty(), "{partition}");
        assert_eq!(referenced.referenced_by.len(), 1, "{partition}");
        let incoming = &referenced.referenced_by[0];
        assert_eq!(incoming.table, public("region_visits"), "{partition}");
        assert_eq!(incoming.referenced_table, public(partition));
        assert_eq!(incoming.columns, strings(&["region_id", "zone"]));
    }
    let objects = session.schema_objects(Some("public")).expect("objects");
    assert_eq!(find(&objects, "regions").kind, ObjectKind::PartitionedTable);
    assert_eq!(find(&objects, "region_visits").kind, ObjectKind::PartitionedTable);
    assert_eq!(find(&objects, "region_visits_2026").kind, ObjectKind::Table);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_domain_over_a_domain_has_its_base_type_class() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_domain_chain";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TYPE {schema}.mood AS ENUM ('low', 'high'); \
             CREATE DOMAIN {schema}.feeling AS {schema}.mood; \
             CREATE DOMAIN {schema}.strong_feeling AS {schema}.feeling; \
             CREATE DOMAIN {schema}.small AS integer; \
             CREATE DOMAIN {schema}.level AS {schema}.small CHECK (VALUE < 10); \
             CREATE DOMAIN {schema}.tags AS text[]; \
             CREATE DOMAIN {schema}.short_tags AS {schema}.tags; \
             CREATE TABLE {schema}.reading (l {schema}.level, f {schema}.strong_feeling, t {schema}.short_tags)"
        ),
    );
    let reading = structure(session, &ObjectRef::new(Some(schema), "reading"));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(column(&reading, "l").type_name, format!("{schema}.level"));
    assert_eq!(column(&reading, "l").type_class, TypeClass::Number);
    assert_eq!(column(&reading, "f").type_class, TypeClass::Enum);
    assert_eq!(column(&reading, "f").enum_values, strings(&["low", "high"]));
    assert_eq!(column(&reading, "t").type_class, TypeClass::Array);
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_index_whose_concurrent_build_failed_is_listed_as_not_valid() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_invalid_index";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TABLE {schema}.coupon (code text NOT NULL); \
             INSERT INTO {schema}.coupon VALUES ('twice'), ('twice')"
        ),
    );
    let build = format!("CREATE UNIQUE INDEX CONCURRENTLY coupon_code ON {schema}.coupon (code)");
    session
        .run(&build, &RunOptions::default(), &mut |_| {})
        .expect_err("two rows hold the same code");
    let coupon = structure(session, &ObjectRef::new(Some(schema), "coupon"));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(coupon.indexes.len(), 1);
    assert!(coupon.indexes[0].unique && !coupon.indexes[0].valid);
    assert_eq!(coupon.row_key(), None, "an index alone addresses no row");
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_create_statement_of_a_table_and_a_view_makes_them_again() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_create_again";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE FUNCTION {schema}.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$; \
             CREATE TABLE {schema}.node (\"Odd Id\" int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
               parent int CONSTRAINT node_parent REFERENCES {schema}.node ON UPDATE CASCADE ON DELETE SET NULL, \
               code varchar(12) NOT NULL DEFAULT 'it''s' UNIQUE, a int CHECK (a > 0), \
               twice int GENERATED ALWAYS AS (a * 2) STORED); \
             CREATE UNIQUE INDEX node_upper ON {schema}.node (upper(code)) WHERE a > 1; \
             COMMENT ON TABLE {schema}.node IS 'a \"tree\" of it''s own'; \
             COMMENT ON COLUMN {schema}.node.code IS 'short code'; \
             CREATE TRIGGER node_touch BEFORE UPDATE OF code ON {schema}.node \
               FOR EACH ROW WHEN (OLD.a > 0) EXECUTE FUNCTION {schema}.touch(); \
             ALTER TABLE {schema}.node DISABLE TRIGGER node_touch; \
             CREATE MATERIALIZED VIEW {schema}.leaf AS SELECT code FROM {schema}.node; \
             CREATE INDEX leaf_code ON {schema}.leaf (code); \
             COMMENT ON MATERIALIZED VIEW {schema}.leaf IS 'the leaves'"
        ),
    );
    let (node, leaf) = (
        ObjectRef::new(Some(schema), "node"),
        ObjectRef::new(Some(schema), "leaf"),
    );
    let read = |session: &mut dyn Session, object: &ObjectRef| TableStructure {
        size_bytes: None,
        estimated_rows: None,
        ..structure(session, object)
    };
    let tables = read(session, &node);
    let views = read(session, &leaf);
    let objects = session.schema_objects(Some(schema)).expect("objects");
    let definition = session.definition(find(&objects, "leaf")).expect("view definition");
    let d = PgDriver.dialect();
    let table_sql = create_table_sql(&node, &tables, d);
    let view_sql = create_view_sql(&leaf, ObjectKind::MaterializedView, &definition, &views, d);
    exec(session, &format!("DROP TABLE {schema}.node CASCADE"));
    exec(session, &table_sql);
    exec(session, &view_sql);
    let (tables_again, views_again) = (read(session, &node), read(session, &leaf));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(tables_again, tables, "{table_sql}");
    assert_eq!(views_again, views, "{view_sql}");
}

fn find_kind<'a>(objects: &'a [SchemaObject], name: &str) -> &'a SchemaObject {
    objects
        .iter()
        .find(|o| o.object.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

const MANY_TABLES: usize = 5_000;
const TABLES_PER_TRANSACTION: usize = 500;

#[test]
#[ignore = "needs a Postgres server"]
fn a_schema_with_five_thousand_tables_lists_in_one_query() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_many_tables";
    let drop_tables = |session: &mut dyn Session| {
        for start in (1..=MANY_TABLES).step_by(TABLES_PER_TRANSACTION) {
            let end = start + TABLES_PER_TRANSACTION - 1;
            exec(
                session,
                &format!(
                    "DO $$ BEGIN FOR i IN {start}..{end} LOOP \
                     EXECUTE format('DROP TABLE IF EXISTS {schema}.t%s', i); END LOOP; END $$"
                ),
            );
        }
        exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    };
    if session.schemas().expect("schemas").iter().any(|s| s.name == schema) {
        drop_tables(session);
    }
    exec(session, &format!("CREATE SCHEMA {schema}"));
    for start in (1..=MANY_TABLES).step_by(TABLES_PER_TRANSACTION) {
        let end = start + TABLES_PER_TRANSACTION - 1;
        exec(
            session,
            &format!(
                "DO $$ BEGIN FOR i IN {start}..{end} LOOP \
                 EXECUTE format('CREATE TABLE {schema}.t%s (id integer PRIMARY KEY, n integer)', i); \
                 END LOOP; END $$"
            ),
        );
    }
    let started = Instant::now();
    let objects = session.schema_objects(Some(schema)).expect("objects");
    let listed = started.elapsed();
    let started = Instant::now();
    let one = structure(session, &ObjectRef::new(Some(schema), "t4321"));
    let described = started.elapsed();
    drop_tables(session);
    eprintln!(
        "listed {} tables in {listed:?}; described one of them in {described:?}",
        objects.len()
    );
    assert_eq!(objects.len(), MANY_TABLES);
    assert!(objects.iter().all(|o| o.kind == ObjectKind::Table));
    assert_eq!(names(&one.columns), ["id", "n"]);
    assert!(listed.as_secs() < 5, "listing took {listed:?}");
}
