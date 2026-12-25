//! Definitions of views, routines and triggers read from a real server, edited and run again.
//! Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg --test definitions -- --ignored`.

use quary_core::driver::{Driver, Event, RunOptions, Session};
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{DefinitionTarget, EditableDefinition, SchemaObject};
use quary_pg::PgDriver;

fn session() -> Option<Box<dyn Session>> {
    quary_testkit::pg()
}

fn exec(session: &mut dyn Session, sql: &str) {
    if let Err(err) = session.run(sql, &RunOptions::default(), &mut |_| {}) {
        panic!("{sql} failed: {err}");
    }
}

fn refusal(session: &mut dyn Session, sql: &str) -> DbError {
    match session.run(sql, &RunOptions::default(), &mut |_| {}) {
        Ok(()) => panic!("{sql} ran"),
        Err(err) => err,
    }
}

/// The first column of every row `sql` returns, `NULL` as empty text.
fn values(session: &mut dyn Session, sql: &str) -> Vec<String> {
    let mut found = Vec::new();
    let result = session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Rows(batch) = event {
            found.extend(
                batch
                    .iter()
                    .filter_map(|row| row.first())
                    .map(|value| value.as_deref().unwrap_or_default().to_owned()),
            );
        }
    });
    if let Err(err) = result {
        panic!("{sql} failed: {err}");
    }
    found
}

fn object(schema: &str, name: &str, kind: ObjectKind, arguments: Option<&str>) -> DefinitionTarget {
    DefinitionTarget::Object(SchemaObject {
        object: ObjectRef::new(Some(schema), name),
        kind,
        estimated_rows: None,
        comment: None,
        arguments: arguments.map(str::to_owned),
        returns: None,
    })
}

fn view(schema: &str, name: &str) -> DefinitionTarget {
    object(schema, name, ObjectKind::View, None)
}

fn function(schema: &str, name: &str, arguments: &str) -> DefinitionTarget {
    object(schema, name, ObjectKind::Function, Some(arguments))
}

fn trigger(schema: &str, table: &str, name: &str) -> DefinitionTarget {
    DefinitionTarget::Trigger {
        table: ObjectRef::new(Some(schema), table),
        name: name.to_owned(),
    }
}

/// The object called `name` as the sidebar lists it.
fn listed(session: &mut dyn Session, schema: &str, name: &str) -> DefinitionTarget {
    let objects = session
        .schema_objects(Some(schema))
        .unwrap_or_else(|err| panic!("the objects of {schema}: {err}"));
    let found = objects.into_iter().find(|o| o.object.name == name);
    DefinitionTarget::Object(found.unwrap_or_else(|| panic!("{name} is listed")))
}

fn read(session: &mut dyn Session, target: &DefinitionTarget) -> EditableDefinition {
    session
        .editable_definition(target)
        .unwrap_or_else(|err| panic!("the definition of {}: {err}", target.label()))
        .unwrap_or_else(|| panic!("{} is on the server", target.label()))
}

/// `sql` with `from` replaced, which has to be there.
fn edited(sql: &str, from: &str, to: &str) -> String {
    assert!(sql.contains(from), "{from:?} is in {sql}");
    sql.replacen(from, to, 1)
}

/// Makes the schema `name` anew with what `create` makes in it.
fn scratch(session: &mut dyn Session, name: &str, create: &str) {
    exec(session, &format!("DROP SCHEMA IF EXISTS {name} CASCADE"));
    exec(session, &format!("CREATE SCHEMA {name}; {create}"));
}

fn drop_scratch(session: &mut dyn Session, name: &str) {
    exec(session, &format!("DROP SCHEMA {name} CASCADE"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_edited_fixture_view_and_function_are_read_back_with_the_change() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let orders = view("public", "customer_orders");
    let total = function("public", "order_total", "wanted bigint");
    let count = "SELECT count(*) FROM public.customer_orders";
    let one = "SELECT public.order_total(1)::numeric(20, 2)";
    let more = "SELECT (public.order_total(1) - 1000)::numeric(20, 2)";
    exec(session, "BEGIN");

    let before = read(session, &orders);
    let held = values(session, count);
    assert!(before.sql.starts_with("CREATE OR REPLACE VIEW "), "{}", before.sql);
    let sql = edited(&before.sql, "o.status\n", "o.status,\n    c.id + 1 AS next_id\n");
    exec(session, &sql);
    assert_eq!(read(session, &orders).sql, sql);
    assert_eq!(values(session, count), held);

    let before = read(session, &total);
    let sum = values(session, one);
    let sql = edited(&before.sql, ", 0) FROM", ", 0) + 1000 FROM");
    exec(session, &sql);
    assert_eq!(read(session, &total).sql, sql);
    assert_eq!(values(session, more), sum);

    exec(session, "ROLLBACK");
    assert_eq!(read(session, &total), before);
}

#[test]
#[ignore = "needs a Postgres server"]
fn running_a_definition_unchanged_changes_nothing_whatever_the_search_path_is() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let (schema, other) = ("quary_edit_here", "quary_edit_there");
    scratch(session, other, &format!("CREATE TABLE {other}.items (id text)"));
    scratch(
        session,
        schema,
        &format!(
            "CREATE TABLE {schema}.items (id int); \
             CREATE VIEW {schema}.v WITH (security_barrier = true) AS SELECT id FROM {schema}.items; \
             COMMENT ON VIEW {schema}.v IS 'kept'; GRANT SELECT ON {schema}.v TO PUBLIC; \
             CREATE FUNCTION {schema}.f(wanted {schema}.items) RETURNS int LANGUAGE sql AS 'SELECT 1'"
        ),
    );
    exec(session, &format!("SET search_path = {schema}"));
    let targets = [listed(session, schema, "v"), listed(session, schema, "f")];
    exec(session, &format!("SET search_path = {other}"));
    let kept = format!(
        "SELECT concat_ws('|', oid, relacl, reloptions, obj_description(oid, 'pg_class')) \
         FROM pg_class WHERE oid = '{schema}.v'::regclass"
    );
    let as_it_was = values(session, &kept);
    let created = format!(
        "SELECT relname FROM pg_class WHERE relnamespace = '{other}'::regnamespace AND relkind <> 'r' \
         UNION ALL SELECT proname FROM pg_proc WHERE pronamespace = '{other}'::regnamespace"
    );
    let mut read_again = Vec::new();
    for target in &targets {
        let before = read(session, target);
        exec(session, &before.sql);
        read_again.push((before, read(session, target)));
    }
    let as_it_is = values(session, &kept);
    let elsewhere = values(session, &created);
    drop_scratch(session, schema);
    drop_scratch(session, other);
    for (before, after) in read_again {
        assert_eq!(before, after);
    }
    assert_eq!(as_it_was, as_it_is, "its rights, options and comment");
    assert!(as_it_was[0].contains("security_barrier=true") && as_it_was[0].ends_with("|kept"));
    assert!(elsewhere.is_empty(), "{elsewhere:?} came up in the other schema");
}

#[test]
#[ignore = "needs a Postgres server"]
fn each_overload_is_read_and_replaced_by_its_arguments() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_overloads";
    scratch(
        session,
        schema,
        &format!(
            "CREATE FUNCTION {schema}.f(a int) RETURNS text LANGUAGE sql AS $$ SELECT 'number' $$; \
             CREATE FUNCTION {schema}.f(a text) RETURNS text LANGUAGE sql AS $$ SELECT 'words' $$; \
             CREATE PROCEDURE {schema}.p(a int) LANGUAGE sql AS 'SELECT 1'; \
             CREATE FUNCTION {schema}.nth(anyelement) RETURNS anyelement LANGUAGE internal WINDOW AS 'window_lag'; \
             CREATE AGGREGATE {schema}.agg(int) (SFUNC = int4pl, STYPE = int)"
        ),
    );
    let words = read(session, &function(schema, "f", "a text"));
    let changed = edited(&words.sql, "'words'", "'changed'");
    exec(session, &changed);
    let said = values(
        session,
        &format!("SELECT {schema}.f(1) UNION ALL SELECT {schema}.f('x'::text)"),
    );
    let procedure = listed(session, schema, "p");
    let procedure = read(session, &procedure);
    exec(session, &procedure.sql);
    let window = read(session, &function(schema, "nth", "anyelement"));
    let aggregate = session.editable_definition(&function(schema, "agg", "integer"));
    let missing = session.editable_definition(&function(schema, "f", "a numeric"));
    let objects = session.schema_objects(Some(schema)).expect("objects");
    drop_scratch(session, schema);

    assert_eq!(said, ["number", "changed"]);
    assert!(
        procedure.sql.starts_with("CREATE OR REPLACE PROCEDURE "),
        "{}",
        procedure.sql
    );
    assert!(
        procedure.about.contains("replaces the procedure"),
        "{}",
        procedure.about
    );
    assert!(window.sql.contains("WINDOW"), "{}", window.sql);
    let aggregate = aggregate.expect_err("an aggregate has no definition").message;
    assert!(aggregate.contains("is an aggregate"), "{aggregate}");
    assert_eq!(missing.expect("the catalog can be read"), None);
    let returns = |name: &str| -> Vec<Option<&str>> {
        objects
            .iter()
            .filter(|o| o.object.name == name)
            .map(|o| o.returns.as_deref())
            .collect()
    };
    assert_eq!(returns("f"), [Some("text"), Some("text")]);
    assert_eq!(returns("p"), [None]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_function_is_found_whatever_search_path_it_was_listed_under() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_definitions_listed";
    let create = format!(
        "CREATE TYPE {schema}.mood AS ENUM ('ok');
         CREATE FUNCTION {schema}.rated(m {schema}.mood) RETURNS integer LANGUAGE sql AS 'SELECT 1'"
    );
    scratch(session, schema, &create);
    for (listed_under, read_under) in [(schema, "public"), ("public", schema), (schema, schema)] {
        exec(session, &format!("SET search_path = {listed_under}"));
        let target = listed(session, schema, "rated");
        exec(session, &format!("SET search_path = {read_under}"));
        assert!(read(session, &target).sql.contains("SELECT 1"));
        let DefinitionTarget::Object(object) = &target else {
            panic!("a function is an object");
        };
        match session.definition(object) {
            Ok(text) => assert!(text.contains("SELECT 1"), "{text}"),
            Err(err) => panic!("listed under {listed_under}, read under {read_under}: {err}"),
        }
    }
    exec(session, "RESET search_path");
    drop_scratch(session, schema);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_change_a_replace_cannot_make_is_refused_and_leaves_the_object() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_refused";
    scratch(
        session,
        schema,
        &format!(
            "CREATE VIEW {schema}.v AS SELECT 1 AS a, 2 AS b; \
             CREATE FUNCTION {schema}.f(a int) RETURNS int LANGUAGE sql AS 'SELECT 1'"
        ),
    );
    let targets = [view(schema, "v"), function(schema, "f", "a integer")];
    let before = [0, 1].map(|at| read(session, &targets[at]));
    let renamed = refusal(session, &edited(&before[0].sql, "AS a", "AS c"));
    let retyped = refusal(session, &edited(&before[1].sql, "RETURNS integer", "RETURNS bigint"));
    let renamed_argument = refusal(session, &edited(&before[1].sql, "a integer", "b integer"));
    let mistake = refusal(session, &edited(&before[1].sql, "SELECT 1", "SELEC 1"));
    let after = [0, 1].map(|at| read(session, &targets[at]));
    drop_scratch(session, schema);
    for err in [&renamed, &retyped, &renamed_argument] {
        assert!(PgDriver.refuses_replace(err), "{err:?}");
    }
    assert!(!PgDriver.refuses_replace(&mistake), "{mistake:?}");
    assert_eq!(after, before);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_trigger_is_replaced_and_fires_as_it_did() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_triggers";
    scratch(
        session,
        schema,
        &format!(
            "CREATE FUNCTION {schema}.touch() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'; \
             CREATE TABLE {schema}.o (id int); \
             CREATE TRIGGER fires BEFORE INSERT ON {schema}.o FOR EACH ROW EXECUTE FUNCTION {schema}.touch(); \
             CREATE TRIGGER off BEFORE INSERT ON {schema}.o FOR EACH ROW EXECUTE FUNCTION {schema}.touch(); \
             COMMENT ON TRIGGER off ON {schema}.o IS 'kept'; \
             ALTER TABLE {schema}.o DISABLE TRIGGER off; \
             CREATE CONSTRAINT TRIGGER late AFTER INSERT ON {schema}.o DEFERRABLE \
               FOR EACH ROW EXECUTE FUNCTION {schema}.touch(); \
             CREATE TABLE {schema}.parts (id int) PARTITION BY RANGE (id); \
             CREATE TABLE {schema}.part PARTITION OF {schema}.parts FOR VALUES FROM (0) TO (10); \
             CREATE TRIGGER each_row AFTER INSERT ON {schema}.parts FOR EACH ROW EXECUTE FUNCTION {schema}.touch()"
        ),
    );
    let fires = read(session, &trigger(schema, "o", "fires"));
    exec(session, &edited(&fires.sql, "BEFORE INSERT", "BEFORE INSERT OR UPDATE"));
    let fires_now = read(session, &trigger(schema, "o", "fires"));

    let off = read(session, &trigger(schema, "o", "off"));
    exec(session, &off.sql);
    let off_now = read(session, &trigger(schema, "o", "off"));
    let state = values(
        session,
        &format!(
            "SELECT concat(tgenabled, obj_description(oid, 'pg_trigger')) FROM pg_trigger \
             WHERE tgrelid = '{schema}.o'::regclass AND tgname = 'off'"
        ),
    );

    let late = read(session, &trigger(schema, "o", "late"));
    let late_refused = refusal(session, &late.sql);
    let part = read(session, &trigger(schema, "part", "each_row"));
    refusal(
        session,
        &edited(&part.sql, "CREATE TRIGGER", "CREATE OR REPLACE TRIGGER"),
    );
    let missing = session.editable_definition(&trigger(schema, "o", "gone"));
    drop_scratch(session, schema);

    assert!(fires.sql.starts_with("CREATE OR REPLACE TRIGGER "), "{}", fires.sql);
    assert!(fires.notes.is_empty(), "{:?}", fires.notes);
    assert!(fires_now.sql.contains("BEFORE INSERT OR UPDATE"), "{}", fires_now.sql);
    assert!(off.sql.contains("DISABLE TRIGGER"), "{}", off.sql);
    assert_eq!(off, off_now);
    assert_eq!(state, ["Dkept"]);
    assert!(late.sql.starts_with("CREATE CONSTRAINT TRIGGER "), "{}", late.sql);
    assert!(
        late.about.contains("cannot replace a constraint trigger"),
        "{}",
        late.about
    );
    assert_eq!(late_refused.sqlstate.as_deref(), Some("42710"), "{late_refused}");
    assert!(
        part.about.contains(&format!("the one on {schema}.parts")),
        "{}",
        part.about
    );
    assert_eq!(missing.expect("the catalog can be read"), None);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_view_replaced_by_a_materialized_view_is_read_as_one() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_kinds";
    scratch(session, schema, &format!("CREATE VIEW {schema}.v AS SELECT 1 AS a"));
    exec(
        session,
        &format!("DROP VIEW {schema}.v; CREATE MATERIALIZED VIEW {schema}.v AS SELECT 1 AS a"),
    );
    let definition = read(session, &view(schema, "v"));
    let refused = refusal(session, &definition.sql);
    exec(session, &format!("DROP MATERIALIZED VIEW {schema}.v"));
    let gone = session.editable_definition(&view(schema, "v"));
    drop_scratch(session, schema);
    assert!(
        definition.sql.contains("CREATE MATERIALIZED VIEW "),
        "{}",
        definition.sql
    );
    assert!(
        definition.about.contains("cannot replace a materialized view"),
        "{}",
        definition.about
    );
    assert_eq!(refused.sqlstate.as_deref(), Some("42P07"), "{refused}");
    assert_eq!(gone.expect("the catalog can be read"), None);
}

#[test]
#[ignore = "needs a Postgres server"]
fn what_else_to_know_of_an_object_is_noted() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let handler = read(session, &function("pg_catalog", "plpgsql_call_handler", ""));
    let notes = handler.notes.join("\n");
    assert!(notes.contains("written in C"), "{notes}");
    assert!(notes.contains("part of the extension plpgsql"), "{notes}");

    exec(session, "BEGIN; SET LOCAL ROLE pg_read_all_data");
    let others = [
        view("public", "customer_orders"),
        function("public", "order_total", "wanted bigint"),
        trigger("public", "orders", "orders_touch_updated_at"),
    ]
    .map(|target| read(session, &target).notes.join("\n"));
    exec(session, "ROLLBACK");
    for notes in others {
        assert!(notes.contains("the server will refuse a change"), "{notes}");
    }
}

/// How the triggers of `schema` fire, each as `table code`.
fn firing(session: &mut dyn Session, schema: &str) -> Vec<String> {
    values(
        session,
        &format!(
            "SELECT concat_ws(' ', c.relname, t.tgenabled) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
             WHERE c.relnamespace = '{schema}'::regnamespace ORDER BY c.relname"
        ),
    )
}

/// A table with a partition that has partitions, and a trigger that fires differently at each level.
fn partitioned(schema: &str) -> String {
    format!(
        "CREATE FUNCTION {schema}.touch() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'; \
         CREATE TABLE {schema}.a (id int) PARTITION BY RANGE (id); \
         CREATE TABLE {schema}.b PARTITION OF {schema}.a FOR VALUES FROM (0) TO (10) PARTITION BY RANGE (id); \
         CREATE TABLE {schema}.c PARTITION OF {schema}.b FOR VALUES FROM (0) TO (5); \
         CREATE TABLE {schema}.d PARTITION OF {schema}.b FOR VALUES FROM (5) TO (10); \
         CREATE TRIGGER t AFTER INSERT ON {schema}.a FOR EACH ROW EXECUTE FUNCTION {schema}.touch(); \
         ALTER TABLE {schema}.b DISABLE TRIGGER t; ALTER TABLE {schema}.c ENABLE ALWAYS TRIGGER t"
    )
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_trigger_fires_on_each_partition_as_it_did() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_partitions";
    scratch(session, schema, &partitioned(schema));
    let target = trigger(schema, "a", "t");
    let before = read(session, &target);
    let fired = firing(session, schema);
    exec(session, &before.sql);
    let after = read(session, &target);
    let fires = firing(session, schema);
    drop_scratch(session, schema);
    assert_eq!(fired, ["a O", "b D", "c A", "d D"]);
    assert_eq!(fires, fired);
    assert_eq!(after, before);
    assert_eq!(before.sql.matches("ALTER TABLE").count(), 2, "{}", before.sql);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_trigger_whose_state_the_user_cannot_set_back_is_left_as_it_was() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_rights";
    exec(session, "BEGIN");
    exec(session, &format!("CREATE SCHEMA {schema}; {}", partitioned(schema)));
    exec(
        session,
        &format!(
            "CREATE ROLE quary_edit_guest; GRANT USAGE ON SCHEMA {schema} TO quary_edit_guest; \
             GRANT TRIGGER ON ALL TABLES IN SCHEMA {schema} TO quary_edit_guest; \
             SET LOCAL ROLE quary_edit_guest"
        ),
    );
    let before = read(session, &trigger(schema, "a", "t"));
    let fired = firing(session, schema);
    exec(session, "SAVEPOINT quary_save");
    let refused = refusal(session, &before.sql);
    exec(session, "ROLLBACK TO SAVEPOINT quary_save");
    let fires = firing(session, schema);
    exec(session, "ROLLBACK");
    assert_eq!(refused.sqlstate.as_deref(), Some("42501"), "{refused}");
    assert_eq!(fires, fired);
    let notes = before.notes.join("\n");
    assert!(notes.contains("will refuse the whole save"), "{notes}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_constant_reads_back_the_same_under_the_session_s_own_settings() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_constants";
    scratch(
        session,
        schema,
        &format!("CREATE VIEW {schema}.v AS SELECT 'a\\b'::text AS path, '2026-01-01 12:00+00'::timestamptz AS at"),
    );
    let target = view(schema, "v");
    let mut texts = Vec::new();
    for zone in ["UTC", "Asia/Tokyo"] {
        exec(session, &format!("SET TimeZone = '{zone}'"));
        texts.push(read(session, &target).sql);
    }
    let takes_escapes = session
        .run(
            "SET standard_conforming_strings = off",
            &RunOptions::default(),
            &mut |_| {},
        )
        .is_ok();
    let before = read(session, &target);
    exec(session, &before.sql);
    let after = read(session, &target);
    let path = values(session, &format!("SELECT path FROM {schema}.v"));
    drop_scratch(session, schema);
    assert_eq!(texts[0], texts[1]);
    assert_eq!(before, after, "with escapes in strings: {takes_escapes}");
    assert_eq!(path, ["a\\b"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_transaction_that_keeps_its_snapshot_is_told() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let orders = view("public", "customer_orders");
    let told = [
        "BEGIN",
        "BEGIN ISOLATION LEVEL REPEATABLE READ",
        "BEGIN ISOLATION LEVEL SERIALIZABLE",
    ]
    .map(|begin| {
        exec(session, begin);
        let read = read(session, &orders).as_of_transaction;
        exec(session, "ROLLBACK");
        read
    });
    assert_eq!(told, [false, true, true]);
    assert!(!read(session, &orders).as_of_transaction);
}

#[test]
#[ignore = "needs a Postgres server"]
fn what_was_just_created_is_found_by_its_name() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_named";
    scratch(session, schema, &format!("CREATE VIEW {schema}.v AS SELECT 1 AS a"));
    let body = "RETURNS int LANGUAGE sql AS 'SELECT 1'";
    for arguments in ["a int", "a text", "a date"] {
        exec(session, &format!("CREATE FUNCTION {schema}.f({arguments}) {body}"));
    }
    exec(
        session,
        &format!("CREATE OR REPLACE FUNCTION {schema}.f(a text) {body}"),
    );
    exec(session, &format!("SET search_path = {schema}"));
    let mut named = |schema: Option<&str>, name: &str, kind: ObjectKind| {
        let object = ObjectRef::new(schema, name);
        session.named(&object, kind).expect("the catalog can be read")
    };
    let routines = named(Some(schema), "f", ObjectKind::Function);
    let views = named(None, "v", ObjectKind::View);
    let none = named(None, "v", ObjectKind::Function);
    drop_scratch(session, schema);
    let arguments: Vec<_> = routines.iter().map(|r| r.arguments.as_deref()).collect();
    assert_eq!(arguments, [Some("a text"), Some("a date"), Some("a integer")]);
    assert_eq!(routines[0].returns.as_deref(), Some("integer"));
    assert_eq!(views.len(), 1);
    assert!(DefinitionTarget::Object(views[0].clone()).is_same(&view(schema, "v")));
    assert!(none.is_empty());
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_replace_takes_the_dependence_on_an_extension_away() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let schema = "quary_edit_extension";
    scratch(
        session,
        schema,
        &format!(
            "CREATE FUNCTION {schema}.f() RETURNS int LANGUAGE sql AS 'SELECT 1'; \
             ALTER FUNCTION {schema}.f() DEPENDS ON EXTENSION plpgsql"
        ),
    );
    let target = function(schema, "f", "");
    let before = read(session, &target);
    exec(session, &before.sql);
    let after = read(session, &target);
    drop_scratch(session, schema);
    let notes = before.notes.join("\n");
    assert!(notes.contains("DEPENDS ON EXTENSION plpgsql"), "{notes}");
    assert!(after.notes.is_empty(), "{:?}", after.notes);
}
