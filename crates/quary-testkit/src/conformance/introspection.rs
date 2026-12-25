use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{ReferentialAction, SchemaObject, TriggerEvent, TriggerTiming};
use quary_core::type_class::TypeClass;

use super::bench::Bench;

const TABLES: [&str; 5] = ["big_table", "customers", "event_log", "order_lines", "orders"];

fn schema_names(bench: &mut Bench<'_>) -> Vec<String> {
    match bench.session.schemas() {
        Ok(schemas) => schemas.into_iter().map(|schema| schema.name).collect(),
        Err(err) => panic!("schemas failed: {err}"),
    }
}

fn schema_objects(bench: &mut Bench<'_>, schema: Option<&str>) -> Vec<SchemaObject> {
    let objects = match bench.session.schema_objects(schema) {
        Ok(objects) => objects,
        Err(err) => panic!("schema_objects({schema:?}) failed: {err}"),
    };
    for object in &objects {
        assert_eq!(
            object.object.schema.as_deref(),
            schema,
            "the schema of {}",
            object.object.name
        );
    }
    objects
}

fn listed(objects: &[SchemaObject], name: &str) -> SchemaObject {
    let found: Vec<&SchemaObject> = objects.iter().filter(|o| o.object.name == name).collect();
    match found[..] {
        [only] => only.clone(),
        _ => panic!("schema_objects lists {name} {} times", found.len()),
    }
}

/// Schemas can come and go while the suite runs next to other tests, so what `objects` names has to
/// be a schema listed before it or after it.
pub(super) fn schemas(bench: &mut Bench<'_>) {
    let mut names = schema_names(bench);
    for expected in [bench.fixture.schema, bench.fixture.scratch] {
        let Some(expected) = expected else {
            panic!("the driver claims schemas, but the fixture names none");
        };
        let count = names.iter().filter(|name| *name == expected).count();
        assert_eq!(count, 1, "schemas lists {expected:?} once: {names:?}");
    }
    let objects = match bench.session.objects() {
        Ok(objects) => objects,
        Err(err) => panic!("objects failed: {err}"),
    };
    names.extend(schema_names(bench));
    for object in objects {
        let known = object
            .object
            .schema
            .as_ref()
            .is_some_and(|schema| names.contains(schema));
        assert!(
            known,
            "objects lists {:?}, whose schema schemas leaves out",
            object.object
        );
    }
}

pub(super) fn quoted_names(bench: &mut Bench<'_>) {
    let dialect = bench.dialect();
    let column = "select \"x\" `y`";
    let quoted = dialect.quote_ident(column);
    let table = bench.create("Order; \"Li`nes\"--", &format!("id integer, {quoted} varchar(40)"));
    bench.insert(&table, &[(TypeClass::Number, Some("1")), (TypeClass::Text, Some("a"))]);
    bench.insert(&table, &[(TypeClass::Number, Some("2")), (TypeClass::Text, Some("b"))]);
    let view = bench.free_name("VIEW", "recent's");
    bench.run(&format!(
        "CREATE VIEW {} AS {}",
        dialect.qualified(&view),
        dialect.select_all(&table)
    ));

    let objects = match bench.session.objects() {
        Ok(objects) => objects,
        Err(err) => panic!("objects failed: {err}"),
    };
    let scratch = bench.fixture.scratch;
    let in_schema = schema_objects(bench, scratch);
    for (object, kind) in [(&table, ObjectKind::Table), (&view, ObjectKind::View)] {
        let found = objects.iter().find(|o| o.object == *object).map(|o| o.kind);
        assert_eq!(found, Some(kind), "what objects says of {}", object.name);
        assert_eq!(listed(&in_schema, &object.name).kind, kind, "{}", object.name);
        let names: Vec<String> = bench.structure(object).columns.into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["id", column], "the columns of {}", object.name);
    }
    let selected = bench.run(&dialect.select_all(&view));
    assert_eq!(selected.rows.len(), 2);
    let names: Vec<String> = selected.columns.into_iter().flatten().map(|c| c.name).collect();
    assert_eq!(names, ["id", column], "the columns of the result");
}

pub(super) fn objects(bench: &mut Bench<'_>) {
    let schema = bench.fixture.schema;
    let in_schema = schema_objects(bench, schema);
    let objects = match bench.session.objects() {
        Ok(objects) => objects,
        Err(err) => panic!("objects failed: {err}"),
    };
    let expected = TABLES
        .iter()
        .map(|name| (*name, ObjectKind::Table))
        .chain([("customer_orders", ObjectKind::View), ("café_menü", ObjectKind::Table)]);
    for (name, kind) in expected {
        assert_eq!(listed(&in_schema, name).kind, kind, "{name}");
        let object = ObjectRef::new(schema, name);
        let found = objects.iter().find(|o| o.object == object).map(|o| o.kind);
        assert_eq!(found, Some(kind), "what objects says of {name}");
    }
}

pub(super) fn table_structure(bench: &mut Bench<'_>) {
    let table = |name: &str| ObjectRef::new(bench.fixture.schema, name);
    let (customers_ref, orders_ref, lines_ref) = (table("customers"), table("orders"), table("order_lines"));

    let customers = bench.structure(&customers_ref);
    let columns: Vec<_> = customers
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.type_class, c.nullable))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", TypeClass::Number, false),
            ("name", TypeClass::Text, false),
            ("email", TypeClass::Text, false),
        ],
        "the columns of customers"
    );
    assert_eq!(
        customers.row_key(),
        Some(&["id".to_owned()][..]),
        "the key of customers"
    );
    let unique: Vec<_> = customers.unique_keys.iter().map(|key| key.columns.join(",")).collect();
    assert_eq!(unique, ["email"], "the unique keys of customers");

    let orders = bench.structure(&orders_ref);
    let status = orders.column("status").and_then(|column| column.default.as_deref());
    assert!(
        status.is_some_and(|default| default.contains("open")),
        "the default of orders.status is 'open', not {status:?}"
    );
    let [to_customers] = &orders.foreign_keys[..] else {
        panic!("orders has one foreign key, not {:?}", orders.foreign_keys);
    };
    assert_eq!(
        (&to_customers.table, &to_customers.referenced_table),
        (&orders_ref, &customers_ref)
    );
    assert_eq!(to_customers.columns, ["customer_id"]);
    assert_eq!(to_customers.referenced_columns, ["id"]);
    if bench.fixture.cascades {
        assert_eq!(to_customers.on_delete, ReferentialAction::Cascade);
    } else {
        bench.leave_out("the database has no ON DELETE CASCADE");
    }
    assert!(
        customers.referenced_by.contains(to_customers),
        "customers does not list the key that points at it: {:?}",
        customers.referenced_by
    );
    let indexed = orders.indexes.iter().any(|index| index.columns == ["customer_id"]);
    assert!(indexed, "orders.customer_id has an index: {:?}", orders.indexes);
    if bench.fixture.triggers {
        let trigger = orders.triggers.iter().find(|t| t.name == "orders_touch_updated_at");
        let Some(trigger) = trigger else {
            panic!("orders has a trigger: {:?}", orders.triggers);
        };
        assert_eq!(trigger.timing, TriggerTiming::Before);
        assert_eq!(trigger.events, [TriggerEvent::Update]);
    } else {
        bench.leave_out("the database has no triggers");
    }

    let lines = bench.structure(&lines_ref);
    let key = lines.primary_key.as_ref().map(|key| key.columns.join(","));
    assert_eq!(key.as_deref(), Some("order_id,line_no"), "the key of order_lines");
    assert_eq!(lines.checks.len(), 1, "the checks of order_lines: {:?}", lines.checks);
    assert!(lines.checks[0].definition.contains("quantity"), "{:?}", lines.checks);

    let log = bench.structure(&bench.fixture_table("event_log"));
    assert_eq!(log.row_key(), None, "event_log has no key");
    let nullable: Vec<_> = log.columns.iter().map(|c| (c.name.as_str(), c.nullable)).collect();
    assert_eq!(nullable, [("logged_at", false), ("level", false), ("message", true)]);

    let menu = bench.structure(&bench.fixture_table("café_menü"));
    let names: Vec<_> = menu.columns.iter().take(3).map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "naïve_name", "日本語"]);

    let view = bench.structure(&bench.fixture_table("customer_orders"));
    let names: Vec<_> = view.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["customer_id", "name", "order_id", "status"]);
    assert_eq!(view.row_key(), None, "a view has no key");

    let missing = bench.fixture_table("quary_no_such_table");
    assert!(
        bench.session.table_structure(&missing).is_err(),
        "a missing table has a structure"
    );
}

/// A tab keeps the kind an object was listed with, so the structure has to say what it is now.
pub(super) fn replaced_objects(bench: &mut Bench<'_>) {
    let object = bench.free_name("TABLE", "replaced");
    let name = bench.dialect().qualified(&object);
    bench.run(&format!("CREATE VIEW {name} AS SELECT 1 AS id"));
    let before = bench.session.table_structure(&object);
    bench.run(&format!("DROP VIEW {name}"));
    bench.run(&format!("CREATE TABLE {name} (id integer)"));
    let after = bench.structure(&object).kind;
    let before = match before {
        Ok(structure) => structure.kind,
        Err(err) => panic!("the structure of the view could not be read: {err}"),
    };
    if before.is_none() && after.is_none() {
        bench.leave_out("the driver does not tell the kind of an object with its structure");
        return;
    }
    let expected = (Some(ObjectKind::View), Some(ObjectKind::Table));
    assert_eq!(
        (before, after),
        expected,
        "the kinds of a view and the table that replaced it"
    );
}

/// A database without functions lists no `order_total`.
pub(super) fn definitions(bench: &mut Bench<'_>) {
    let schema = bench.fixture.schema;
    let objects = schema_objects(bench, schema);
    let view = listed(&objects, "customer_orders");
    let routines = objects.into_iter().filter(|o| o.object.name == "order_total");
    for object in std::iter::once(view).chain(routines) {
        let name = &object.object.name;
        let text = match bench.session.definition(&object) {
            Ok(text) => text,
            Err(err) => panic!("the definition of {name} could not be read: {err}"),
        };
        assert!(
            text.to_uppercase().contains("CREATE") && text.contains(name.as_str()),
            "the definition of {name} does not create it: {text:?}"
        );
    }
}
