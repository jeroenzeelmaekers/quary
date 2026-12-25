//! The schema model read from a real server's catalog, checked against the fixture schema.
//! Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg --test introspection -- --ignored`.

use std::time::{Duration, Instant};

use quary_core::driver::{Driver, Event, RunOptions, Session};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnInfo, ForeignKey, Generated, Identity, ReferentialAction, SchemaObject, TableStructure, TriggerEvent,
    TriggerTiming,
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
    let without_equality = table.columns.iter().filter(|c| !c.has_equality);
    let without_equality: Vec<&str> = without_equality.map(|c| c.name.as_str()).collect();
    assert_eq!(without_equality, ["xml_col", "point_col"]);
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
        view.contains("JOIN public.orders o ON o.customer_id = c.id") && view.ends_with(';'),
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
fn keys_that_point_at_a_partition_are_listed_for_the_whole_table() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let name = "introspect parts";
    let schema = PgDriver.dialect().quote_ident(name);
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TABLE {schema}.whole (id int PRIMARY KEY, parent int REFERENCES {schema}.whole) \
               PARTITION BY RANGE (id); \
             CREATE TABLE {schema}.part PARTITION OF {schema}.whole \
               FOR VALUES FROM (0) TO (100) PARTITION BY RANGE (id); \
             CREATE TABLE {schema}.leaf PARTITION OF {schema}.part FOR VALUES FROM (0) TO (50); \
             CREATE TABLE {schema}.to_leaf (id int REFERENCES {schema}.leaf ON DELETE SET NULL); \
             CREATE TABLE {schema}.to_part (id int REFERENCES {schema}.part ON DELETE CASCADE); \
             CREATE TABLE {schema}.to_whole (id int REFERENCES {schema}.whole); \
             CREATE TABLE {schema}.parent (id int PRIMARY KEY); \
             CREATE TABLE {schema}.child (PRIMARY KEY (id)) INHERITS ({schema}.parent); \
             CREATE TABLE {schema}.to_child (id int REFERENCES {schema}.child ON DELETE CASCADE)",
        ),
    );
    let mut incoming = |table: &str| -> Vec<(String, String, ReferentialAction)> {
        let structure = structure(session, &ObjectRef::new(Some(name), table));
        let mut keys: Vec<_> = structure
            .referenced_by
            .into_iter()
            .map(|key| (key.table.name, key.referenced_table.name, key.on_delete))
            .collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        keys
    };
    let key = |from: &str, to: &str, on_delete| (from.to_owned(), to.to_owned(), on_delete);
    let (none, cascade, set_null) = (
        ReferentialAction::NoAction,
        ReferentialAction::Cascade,
        ReferentialAction::SetNull,
    );
    for (table, to_part) in [("whole", "part"), ("part", "part"), ("leaf", "leaf")] {
        assert_eq!(
            incoming(table),
            [
                key("to_leaf", "leaf", set_null),
                key("to_part", to_part, cascade),
                key("to_whole", table, none),
                key("whole", table, none),
            ],
            "{table}"
        );
    }
    assert_eq!(incoming("parent"), [key("to_child", "child", cascade)]);
    let mut parts_of = |table: &str| -> Vec<String> {
        let structure = structure(session, &ObjectRef::new(Some(name), table));
        structure.partition_of.into_iter().map(|whole| whole.name).collect()
    };
    assert_eq!(parts_of("leaf"), ["part", "whole"]);
    assert_eq!(parts_of("part"), ["whole"]);
    assert!(parts_of("whole").is_empty() && parts_of("child").is_empty());
    for (table, parts, inherited) in [
        ("whole", &["leaf", "part"][..], false),
        ("part", &["leaf"][..], false),
        ("leaf", &[][..], false),
        ("parent", &["child"][..], true),
        ("child", &[][..], false),
    ] {
        let structure = structure(session, &ObjectRef::new(Some(name), table));
        let expected: Vec<ObjectRef> = parts.iter().map(|part| ObjectRef::new(Some(name), part)).collect();
        assert_eq!(structure.parts, expected, "{table}");
        assert_eq!(structure.has_inheriting_tables, inherited, "{table}");
        assert!(!structure.has_foreign_parts, "{table}");
    }
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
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
    assert_eq!(column(&reading, "l").base_type.as_deref(), Some("integer"));
    assert_eq!(column(&reading, "t").base_type.as_deref(), Some("text[]"));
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

/// The rows of `sql`, each value as the server's text.
fn rows(session: &mut dyn Session, sql: &str) -> Vec<Vec<Option<String>>> {
    let mut found = Vec::new();
    let result = session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Rows(batch) = event {
            found.extend(
                batch
                    .iter()
                    .map(|row| row.iter().map(|value| value.as_deref().map(str::to_owned)).collect()),
            );
        }
    });
    if let Err(err) = result {
        panic!("{sql} failed: {err}");
    }
    found
}

/// What the server itself says about the relation `name`: its flags and options, then each
/// column, constraint, index, trigger and owned sequence.
fn described(session: &mut dyn Session, name: &str) -> Vec<Vec<Option<String>>> {
    let parts = [
        "SELECT 'relation', c.relkind, c.relpersistence, c.reloptions, kept.reloptions, c.relispopulated, \
           obj_description(c.oid, 'pg_class'), CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid) END \
         FROM pg_class c LEFT JOIN pg_class kept ON kept.oid = c.reltoastrelid WHERE c.oid = $",
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod), a.attcollation::regcollation, a.attnotnull, \
           a.attidentity, a.attgenerated, pg_get_expr(d.adbin, d.adrelid), col_description(a.attrelid, a.attnum) \
         FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
         WHERE a.attrelid = $ AND a.attnum > 0 ORDER BY a.attnum",
        "SELECT conname, contype, convalidated, pg_get_constraintdef(oid) \
         FROM pg_constraint WHERE conrelid = $ ORDER BY conname",
        "SELECT pg_get_indexdef(indexrelid), indisvalid FROM pg_index WHERE indrelid = $ ORDER BY 1",
        "SELECT pg_get_triggerdef(oid), tgenabled FROM pg_trigger \
         WHERE tgrelid = $ AND NOT tgisinternal ORDER BY tgname",
        "SELECT d.refobjsubid, d.deptype, s.seqrelid::regclass, s.seqtypid::regtype, s.seqstart, s.seqincrement, \
           s.seqmin, s.seqmax, s.seqcache, s.seqcycle, c.relpersistence \
         FROM pg_depend d JOIN pg_sequence s ON s.seqrelid = d.objid JOIN pg_class c ON c.oid = s.seqrelid \
         WHERE d.refobjid = $ AND d.classid = 'pg_class'::regclass ORDER BY 1",
    ];
    parts
        .iter()
        .flat_map(|sql| rows(session, &sql.replace('$', &format!("'{name}'::regclass"))))
        .collect()
}

fn create_statement(session: &mut dyn Session, schema: &str, name: &str, kind: ObjectKind) -> String {
    let object = SchemaObject {
        object: ObjectRef::new(Some(schema), name),
        kind,
        estimated_rows: None,
        comment: None,
        arguments: None,
        returns: None,
    };
    session
        .create_statement(&object)
        .unwrap_or_else(|err| panic!("the statement of {name}: {err}"))
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_server_says_the_same_of_what_the_create_statement_makes() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let (schema, other) = ("quary_create_again", "quary_create_other");
    let reset = format!("DROP SCHEMA IF EXISTS {schema} CASCADE; DROP SCHEMA IF EXISTS {other} CASCADE");
    exec(session, &reset);
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; CREATE SCHEMA {other}; SET search_path = {other}, {schema}, public; \
             CREATE COLLATION {other}.nocase (provider = icu, locale = 'und-u-ks-level2', deterministic = false); \
             CREATE TYPE {other}.mood AS ENUM ('fine', 'poor'); \
             CREATE FUNCTION {other}.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$; \
             CREATE TABLE {schema}.pair (a int, b int, PRIMARY KEY (a, b)); \
             CREATE TABLE {schema}.node ( \
               \"Odd Id\" bigint GENERATED ALWAYS AS IDENTITY (START WITH 1000 INCREMENT BY 10) PRIMARY KEY, \
               down int GENERATED BY DEFAULT AS IDENTITY (INCREMENT BY -2 MINVALUE -500 CACHE 5 CYCLE), \
               serial serial, email text COLLATE {other}.nocase UNIQUE, tag text DEFAULT 'it''s', \
               mood {other}.mood DEFAULT 'fine', since date DEFAULT '2024-02-01', room int, span int4range, \
               a int, b int, code text NOT NULL, up text, \
               twice int GENERATED ALWAYS AS (room * 2) STORED, \
               CONSTRAINT room_positive CHECK (room > 0) NO INHERIT, \
               UNIQUE NULLS NOT DISTINCT (tag), UNIQUE (code) DEFERRABLE INITIALLY DEFERRED, \
               UNIQUE (room) INCLUDE (tag), EXCLUDE USING gist (span WITH &&) WHERE (room > 1), \
               CONSTRAINT node_pair FOREIGN KEY (a, b) REFERENCES {schema}.pair \
                 MATCH FULL ON DELETE SET NULL (b) DEFERRABLE \
             ) WITH (fillfactor = 70, toast.autovacuum_enabled = false); \
             CREATE UNIQUE INDEX node_up ON {schema}.node (up); \
             CREATE INDEX node_tag ON {schema}.node (lower(tag)) WHERE mood = 'fine'; \
             ALTER TABLE {schema}.node ADD CONSTRAINT node_self FOREIGN KEY (tag) REFERENCES {schema}.node (up); \
             ALTER TABLE {schema}.node ADD CONSTRAINT node_later CHECK (a > 0) NOT VALID; \
             COMMENT ON TABLE {schema}.node IS 'a \"tree\" of it''s own'; \
             COMMENT ON COLUMN {schema}.node.code IS 'short code'; \
             CREATE TRIGGER node_touch BEFORE UPDATE OF code ON {schema}.node \
               FOR EACH ROW WHEN (OLD.a > 0) EXECUTE FUNCTION {other}.touch(); \
             CREATE TRIGGER node_off AFTER INSERT ON {schema}.node EXECUTE FUNCTION {other}.touch(); \
             ALTER TABLE {schema}.node ENABLE ALWAYS TRIGGER node_touch, DISABLE TRIGGER node_off; \
             CREATE UNLOGGED TABLE {schema}.fast (id serial PRIMARY KEY, x text COLLATE \"C\"); \
             CREATE VIEW {schema}.fine WITH (security_barrier, security_invoker) AS \
               SELECT code, mood FROM {schema}.node WHERE mood = 'fine' WITH LOCAL CHECK OPTION; \
             CREATE MATERIALIZED VIEW {schema}.leaf AS SELECT code FROM {schema}.node WITH NO DATA; \
             CREATE INDEX leaf_code ON {schema}.leaf (code); \
             COMMENT ON MATERIALIZED VIEW {schema}.leaf IS 'the leaves'; \
             RESET search_path"
        ),
    );
    let relations = [
        ("node", ObjectKind::Table, "TABLE"),
        ("fast", ObjectKind::Table, "TABLE"),
        ("fine", ObjectKind::View, "VIEW"),
        ("leaf", ObjectKind::MaterializedView, "MATERIALIZED VIEW"),
    ];
    exec(session, &format!("SET search_path = {other}, {schema}, public"));
    let statements = relations.map(|(name, kind, _)| create_statement(session, schema, name, kind));
    exec(session, "SET search_path = ''");
    let whole = relations.map(|(name, ..)| described(session, &format!("{schema}.{name}")));
    for (name, _, word) in relations {
        exec(session, &format!("DROP {word} IF EXISTS {schema}.{name} CASCADE"));
    }
    for sql in &statements {
        exec(session, sql);
    }
    let again = relations.map(|(name, ..)| described(session, &format!("{schema}.{name}")));
    exec(session, &format!("{reset}; RESET search_path"));
    for (((before, after), sql), (name, ..)) in whole.iter().zip(&again).zip(&statements).zip(relations) {
        assert!(!sql.contains("--"), "nothing of {name} is left out: {sql}");
        assert_eq!(after, before, "{sql}");
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_create_statement_names_what_it_leaves_out() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_left_out";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; CREATE SEQUENCE {schema}.shared; \
             CREATE TABLE {schema}.base (id int); \
             CREATE TABLE {schema}.guarded (n int DEFAULT nextval('{schema}.shared'), code text) \
               INHERITS ({schema}.base); \
             ALTER TABLE {schema}.guarded ENABLE ROW LEVEL SECURITY, REPLICA IDENTITY FULL, \
               ALTER code SET STORAGE EXTERNAL; \
             CREATE POLICY mine ON {schema}.guarded USING (id = 1); \
             CREATE RULE kept AS ON DELETE TO {schema}.guarded DO INSTEAD NOTHING; \
             CREATE STATISTICS {schema}.pairs ON n, code FROM {schema}.guarded; \
             GRANT SELECT ON {schema}.guarded TO PUBLIC; \
             INSERT INTO {schema}.guarded (code) VALUES ('twice'), ('twice')"
        ),
    );
    session
        .run(
            &format!("CREATE UNIQUE INDEX CONCURRENTLY dup_code ON {schema}.guarded (code)"),
            &RunOptions::default(),
            &mut |_| {},
        )
        .expect_err("two rows hold the same code");
    let sql = create_statement(session, schema, "guarded", ObjectKind::Table);
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    let (comment, statements) = sql.split_once("\n\n").expect("a comment comes first");
    assert_eq!(
        comment,
        format!(
            "-- Not included in this statement:\n\
             --   its grants\n\
             --   that it inherits from {schema}.base\n\
             --   row-level security\n\
             --   policies: mine\n\
             --   rules: kept\n\
             --   invalid indexes: dup_code\n\
             --   storage and statistics settings of columns: code\n\
             --   extended statistics: pairs\n\
             --   its replica identity\n\
             --   sequences its defaults read: {schema}.shared"
        )
    );
    assert!(!statements.contains("dup_code"), "{statements}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn reading_a_create_statement_leaves_the_search_path_as_it_was() {
    let (Some(mut session), Some(mut other)) = (session(), session()) else {
        return;
    };
    let (session, other) = (&mut *session, &mut *other);
    let schema = "quary_kept_path";
    let path = |session: &mut dyn Session| rows(session, "SHOW search_path");
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; CREATE VIEW {schema}.v AS SELECT 1 AS n; \
             SET search_path = {schema}, public"
        ),
    );
    let before = path(session);
    create_statement(session, schema, "v", ObjectKind::View);
    assert_eq!(path(session), before);

    exec(other, &format!("BEGIN; LOCK TABLE {schema}.v IN ACCESS EXCLUSIVE MODE"));
    exec(session, "SET statement_timeout = '300ms'");
    let view = SchemaObject {
        object: ObjectRef::new(Some(schema), "v"),
        kind: ObjectKind::View,
        estimated_rows: None,
        comment: None,
        arguments: None,
        returns: None,
    };
    let cancelled = session.create_statement(&view).expect_err("the view is locked");
    assert_eq!(cancelled.sqlstate.as_deref(), Some("57014"), "{cancelled}");
    assert_eq!(path(session), before, "after a read the server cancelled");
    exec(other, "ROLLBACK");

    exec(session, "RESET statement_timeout; BEGIN; CREATE TABLE mine (id int)");
    create_statement(session, schema, "mine", ObjectKind::Table);
    assert_eq!(path(session), before, "inside a transaction");
    exec(session, "COMMIT");
    let kept = structure(session, &ObjectRef::new(Some(schema), "mine"));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(names(&kept.columns), ["id"], "the transaction was still the user's");
}

fn as_table(schema: &str, name: &str) -> SchemaObject {
    SchemaObject {
        object: ObjectRef::new(Some(schema), name),
        kind: ObjectKind::Table,
        estimated_rows: None,
        comment: None,
        arguments: None,
        returns: None,
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_replaced_since_it_was_listed_is_written_as_what_it_is_now() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_replaced";
    let drop = format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE; \
         DROP FOREIGN DATA WRAPPER IF EXISTS {schema}_wrapper CASCADE"
    );
    exec(session, &drop);
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TABLE {schema}.parts (id int) PARTITION BY RANGE (id); \
             CREATE FOREIGN DATA WRAPPER {schema}_wrapper; \
             CREATE SERVER {schema}_server FOREIGN DATA WRAPPER {schema}_wrapper; \
             CREATE FOREIGN TABLE {schema}.far (id int) SERVER {schema}_server; \
             CREATE VIEW {schema}.seen AS SELECT 1 AS id"
        ),
    );
    let read = ["parts", "far", "seen"].map(|name| session.create_statement(&as_table(schema, name)));
    exec(session, &drop);
    let [parts, far, seen] = read;
    let parts = parts.expect_err("its partition key is not read").message;
    assert!(parts.contains("is a partitioned table"), "{parts}");
    let far = far.expect_err("its server is not read").message;
    assert!(far.contains("is a foreign table"), "{far}");
    let seen = seen.expect("a view can be written");
    assert!(seen.starts_with("CREATE VIEW"), "{seen}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_create_statement_is_the_same_whatever_the_session_writes_values_like() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_same_values";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            r"CREATE SCHEMA {schema}; CREATE TABLE {schema}.kept (
                tag text DEFAULT E'x\\''; q' CHECK (tag <> E'a\\b'), raw bytea DEFAULT '\x00ff',
                since date DEFAULT '2024-02-01', span interval DEFAULT '1 day 02:00',
                ratio float8 DEFAULT 0.1::float8)"
        ),
    );
    let usual = create_statement(session, schema, "kept", ObjectKind::Table);
    exec(
        session,
        "SET datestyle = 'German'; SET intervalstyle = 'sql_standard'; SET bytea_output = 'escape'; \
         SET extra_float_digits = -5; SET quote_all_identifiers = on",
    );
    let formatted = create_statement(session, schema, "kept", ObjectKind::Table);
    let removed_in_19 = session.run(
        "SET standard_conforming_strings = off",
        &RunOptions::default(),
        &mut |_| {},
    );
    let escaped = create_statement(session, schema, "kept", ObjectKind::Table);
    exec(
        session,
        &format!("RESET standard_conforming_strings; DROP SCHEMA {schema} CASCADE"),
    );
    assert!(usual.contains(r"DEFAULT 'x\''; q'::text"), "{usual}");
    assert!(usual.contains("DEFAULT '2024-02-01'::date"), "{usual}");
    assert_eq!(formatted, usual);
    assert_eq!(escaped, usual, "standard_conforming_strings: {removed_in_19:?}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_create_statement_names_what_the_columns_sequences_lose() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_sequence_notes";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE TABLE {schema}.plain (id serial, n int GENERATED ALWAYS AS IDENTITY); \
             CREATE TABLE {schema}.counted (id serial, n int GENERATED ALWAYS AS IDENTITY); \
             GRANT USAGE ON SEQUENCE {schema}.counted_id_seq TO PUBLIC; \
             COMMENT ON SEQUENCE {schema}.counted_id_seq IS 'handed out'; \
             COMMENT ON SEQUENCE {schema}.counted_n_seq IS 'counts'"
        ),
    );
    let [plain, counted] = ["plain", "counted"].map(|name| create_statement(session, schema, name, ObjectKind::Table));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert!(!plain.contains("--"), "{plain}");
    let (comment, _) = counted.split_once("\n\n").expect("a comment comes first");
    assert_eq!(
        comment,
        "-- Not included in this statement:\n\
         --   grants on sequences: counted_id_seq\n\
         --   comments on sequences: counted_id_seq, counted_n_seq"
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_locked_table_fails_the_read_instead_of_holding_it_up() {
    let (Some(mut session), Some(mut other)) = (session(), session()) else {
        return;
    };
    let (session, other) = (&mut *session, &mut *other);
    let schema = "quary_locked";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!("CREATE SCHEMA {schema}; CREATE TABLE {schema}.busy (id int); SET lock_timeout = '1min'"),
    );
    let table = ObjectRef::new(Some(schema), "busy");
    exec(
        other,
        &format!("BEGIN; LOCK TABLE {schema}.busy IN ACCESS EXCLUSIVE MODE"),
    );
    let refused = session
        .table_structure_unless_locked(&table)
        .expect_err("the table is locked");
    exec(other, "ROLLBACK");
    assert_eq!(refused.sqlstate.as_deref(), Some("55P03"), "{refused}");
    let kept = rows(session, "SHOW lock_timeout");
    let read = session.table_structure_unless_locked(&table);
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(
        kept,
        [[Some("1min".to_owned())]],
        "the setting is the session's own again"
    );
    assert_eq!(names(&read.expect("the lock is gone").columns), ["id"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn text_of_a_nondeterministic_collation_ties_without_being_the_same() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_ties";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!(
            "CREATE SCHEMA {schema}; \
             CREATE COLLATION {schema}.any_case (provider = icu, locale = 'und-u-ks-level2', deterministic = false); \
             CREATE DOMAIN {schema}.word AS text COLLATE {schema}.any_case; \
             CREATE VIEW {schema}.words AS SELECT 1 AS id, 'a'::text AS plain, 'a'::text COLLATE \"C\" AS c, \
               'a'::text COLLATE {schema}.any_case AS folded, 'a'::{schema}.word AS word, \
               ARRAY['a' COLLATE {schema}.any_case] AS list"
        ),
    );
    let words = structure(session, &ObjectRef::new(Some(schema), "words"));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    let ties: Vec<&str> = words
        .columns
        .iter()
        .filter(|c| c.ties_differ)
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(ties, ["folded", "word", "list"]);
}

fn find_kind<'a>(objects: &'a [SchemaObject], name: &str) -> &'a SchemaObject {
    objects
        .iter()
        .find(|o| o.object.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_search_path_of_a_new_session_orders_the_schemas() {
    let Some(mut session) = session() else { return };
    let schema = "quary_search_path";
    exec(&mut *session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(&mut *session, &format!("CREATE SCHEMA {schema}"));
    exec(&mut *session, &format!("SET search_path = {schema}, nowhere, public"));
    let listed = session.schemas();
    exec(&mut *session, &format!("DROP SCHEMA {schema} CASCADE"));
    let mut path: Vec<(u32, String)> = listed
        .expect("schemas")
        .into_iter()
        .filter_map(|schema| Some((schema.search_order?, schema.name)))
        .collect();
    path.sort();
    assert_eq!(path, [(1, schema.to_owned()), (2, "public".to_owned())]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_read_that_waits_for_a_lock_stops_when_asked_and_the_session_goes_on() {
    let (Some(mut session), Some(mut other)) = (session(), session()) else {
        return;
    };
    let schema = "quary_stopped_read";
    exec(&mut *session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        &mut *session,
        &format!("CREATE SCHEMA {schema}; CREATE TABLE {schema}.busy (id int)"),
    );
    exec(
        &mut *other,
        &format!("BEGIN; LOCK TABLE {schema}.busy IN ACCESS EXCLUSIVE MODE"),
    );
    let table = ObjectRef::new(Some(schema), "busy");
    let canceller = session.canceller();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    let started = Instant::now();
    let stopped = session.table_structure_unless_locked(&table);
    let took = started.elapsed();
    stopping.join().expect("the stopping thread does not panic");
    exec(&mut *other, "ROLLBACK");
    let read = session.table_structure_unless_locked(&table);
    exec(&mut *session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert!(stopped.is_err());
    assert!(took < Duration::from_secs(2), "took {took:?}");
    assert_eq!(names(&read.expect("the lock is gone").columns), ["id"]);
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

#[test]
#[ignore = "needs a Postgres server"]
fn a_view_replaced_by_a_materialized_view_is_read_as_one() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_replaced_view";
    exec(session, &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"));
    exec(
        session,
        &format!("CREATE SCHEMA {schema}; CREATE VIEW {schema}.v AS SELECT 1 AS a"),
    );
    let view = ObjectRef::new(Some(schema), "v");
    let objects = session.schema_objects(Some(schema)).expect("objects");
    let listed = find(&objects, "v").clone();
    let before = (structure(session, &view).kind, session.definition(&listed));
    exec(
        session,
        &format!("DROP VIEW {schema}.v; CREATE MATERIALIZED VIEW {schema}.v AS SELECT 1 AS a"),
    );
    let after = (structure(session, &view).kind, session.definition(&listed));
    exec(session, &format!("DROP SCHEMA {schema} CASCADE"));
    assert_eq!(before.0, Some(ObjectKind::View));
    assert_eq!(after.0, Some(ObjectKind::MaterializedView));
    let (before, after) = (before.1.expect("a view"), after.1.expect("a materialized view"));
    assert!(before.starts_with("CREATE VIEW "), "{before}");
    assert!(after.starts_with("CREATE MATERIALIZED VIEW "), "{after}");
}
