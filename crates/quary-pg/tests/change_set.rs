//! Change sets committed on a real server, each test in a schema of its own that it drops again.
//! Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::collections::BTreeMap;
use std::time::Duration;

use quary_core::changes::{
    self, AnyRow, ApplyError, Change, ChangeError, ChangeSet, CommitError, CopyPlan, NewValue, RowRef, RowState,
    Standing, apply,
};
use quary_core::driver::{Driver, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::grid::{Ordinal, Row, Value};
use quary_core::object::ObjectRef;
use quary_core::query::{QueryColumn, RowIdentity};
use quary_core::schema::{ColumnInfo, TableStructure};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;
use quary_testkit::editing::{self, Opened, open_as, staged};
use quary_testkit::{rows, scalar};

/// A session and a schema that is dropped with it.
struct Scratch {
    session: Box<dyn Session>,
    schema: String,
}

impl Scratch {
    /// Runs `setup` with `{schema}` standing for a new schema, `None` without a server.
    fn new(name: &str, setup: &str) -> Option<Scratch> {
        let session = quary_testkit::pg()?;
        let mut scratch = Scratch {
            session,
            schema: format!("quary changes {name}"),
        };
        scratch.sql("DROP SCHEMA IF EXISTS {schema} CASCADE");
        scratch.sql("CREATE SCHEMA {schema}");
        scratch.sql(setup);
        Some(scratch)
    }

    fn written(&self, sql: &str) -> String {
        sql.replace("{schema}", &PgDriver.dialect().quote_ident(&self.schema))
    }

    fn sql(&mut self, sql: &str) -> Vec<Row> {
        let sql = self.written(sql);
        rows(&mut *self.session, &sql)
    }

    fn scalar(&mut self, sql: &str) -> Option<String> {
        let sql = self.written(sql);
        scalar(&mut *self.session, &sql)
    }

    fn open(&mut self, table: &str) -> Opened {
        let object = ObjectRef::new(Some(&self.schema), table);
        open(&mut *self.session, object)
    }

    fn apply(&mut self, changes: &ChangeSet) -> Result<(), ApplyError> {
        commit(&mut *self.session, changes)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let sql = self.written("DROP SCHEMA IF EXISTS {schema} CASCADE");
        let _ = self.session.run(&sql, &RunOptions::default(), &mut |_| {});
    }
}

fn open(session: &mut dyn Session, object: ObjectRef) -> Opened {
    editing::open(session, PgDriver.dialect(), object)
}

fn commit(session: &mut dyn Session, changes: &ChangeSet) -> Result<(), ApplyError> {
    editing::commit(session, PgDriver.dialect(), changes)
}

fn new(value: &str) -> NewValue {
    NewValue::value(value)
}

fn text(value: &str) -> Value {
    Some(value.into())
}

fn sqlstate(error: &ApplyError) -> Option<&str> {
    match error {
        ApplyError::Refused { error, .. } | ApplyError::NotCommitted(error) => error.sqlstate.as_deref(),
        _ => None,
    }
}

const PEOPLE: &str = "CREATE TABLE {schema}.people (id int PRIMARY KEY, name text DEFAULT 'nobody', \
       age int CHECK (age > 0), twice int GENERATED ALWAYS AS (age * 2) STORED, \
       serial int GENERATED ALWAYS AS IDENTITY); \
     INSERT INTO {schema}.people (id, name, age) VALUES (1, 'Ada', 36), (2, 'Alan', 41), (3, 'Grace', 85)";

const NAMES: &str = "SELECT string_agg(coalesce(name, '-'), ',' ORDER BY id) FROM {schema}.people";

fn described(name: &str, type_name: &str, class: TypeClass) -> ColumnInfo {
    ColumnInfo {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        type_class: class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: true,
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    }
}

#[test]
fn the_statements_are_spelled_for_postgres() {
    let structure = TableStructure {
        columns: vec![
            described("id", "integer", TypeClass::Number),
            described("price", "numeric", TypeClass::Number),
            described("note", "text", TypeClass::Text),
            described("done", "boolean", TypeClass::Bool),
            described("at", "timestamp", TypeClass::DateTime),
        ],
        ..TableStructure::default()
    };
    let identity = RowIdentity::Key(vec![QueryColumn::new("id", "integer", TypeClass::Number)]);
    let reader = match identity.locate(|_| Some(Ordinal::in_row(0))) {
        Ok(reader) => reader,
        Err(reason) => panic!("{reason}"),
    };
    let key = |id: &str| match reader.key(&[text(id)]) {
        Ok(key) => key,
        Err(err) => panic!("{err}"),
    };
    let mut changes = ChangeSet::new(ObjectRef::new(Some("public"), "t"), &structure, identity);
    let row = |id: &str| {
        let values = [
            ("price", text("1.50")),
            ("note", text("")),
            ("done", None),
            ("at", None),
        ];
        staged(changes.read_row(key(id), values))
    };
    let (first, second) = (row("1"), row("2"));
    staged(changes.step("Edit", |staged| {
        staged.delete(&first);
        staged.update(&second, "price", new("-2.5"))?;
        staged.update(&second, "note", new("a\\'b"))?;
        staged.update(&second, "done", new("t"))?;
        staged.update(&second, "at", NewValue::expr("now()"))?;
        staged.insert([("price", new("7")), ("note", NewValue::Null), ("done", new("false"))])?;
        staged.insert([])
    }));
    let statements = staged(changes.to_statements(PgDriver.dialect()));
    let sql: Vec<&str> = statements.iter().map(|statement| statement.sql.as_str()).collect();
    assert_eq!(
        sql,
        [
            "DELETE FROM \"public\".\"t\"\n\
             WHERE \"id\" OPERATOR(pg_catalog.=) '1'\n  \
             AND pg_catalog.format('%s', \"price\") COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) '1.50'\n  \
             AND (\"note\" IS DISTINCT FROM NULL \
             AND pg_catalog.format('%s', \"note\") COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) '')\n  \
             AND \"done\" IS NOT DISTINCT FROM NULL\n  \
             AND \"at\" IS NOT DISTINCT FROM NULL",
            "UPDATE \"public\".\"t\"\n\
             SET \"price\" = '-2.5', \"note\" = E'a\\x5C''b', \"done\" = true, \"at\" = (\nnow()\n)\n\
             WHERE \"id\" OPERATOR(pg_catalog.=) '2'\n  \
             AND pg_catalog.format('%s', \"price\") COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) '1.50'\n  \
             AND (\"note\" IS DISTINCT FROM NULL \
             AND pg_catalog.format('%s', \"note\") COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) '')\n  \
             AND \"done\" IS NOT DISTINCT FROM NULL\n  \
             AND \"at\" IS NOT DISTINCT FROM NULL",
            "INSERT INTO \"public\".\"t\" (\"price\", \"note\", \"done\")\nVALUES ('7', NULL, false)",
            "INSERT INTO \"public\".\"t\" DEFAULT VALUES",
        ]
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn updates_inserts_and_deletes_are_committed_together() {
    let Some(mut db) = Scratch::new("commit", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("O'Brien \\ \"x\"\n"));
    people.update(0, "age", NewValue::expr("age + 1"));
    people.delete(1);
    people.update(2, "name", NewValue::Default);
    people.insert(&[("id", new("4")), ("name", new(""))]);
    people.insert(&[("id", new("5")), ("name", NewValue::Null), ("age", new("7"))]);
    people.insert(&[("id", new("6"))]);
    assert_eq!(db.apply(&people.changes), Ok(()));
    let after = db.open("people").values;
    let expected = [
        ["1", "O'Brien \\ \"x\"\n", "37", "74", "1"].map(text),
        ["3", "nobody", "85", "170", "3"].map(text),
        [text("4"), text(""), None, None, text("4")],
        [text("5"), None, text("7"), text("14"), text("5")],
        [text("6"), text("nobody"), None, None, text("6")],
    ];
    assert_eq!(after, expected);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_constraint_failure_rolls_everything_back_and_names_its_statement() {
    let Some(mut db) = Scratch::new("constraint", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.delete(0);
    people.update(1, "age", new("-1"));
    people.insert(&[("id", new("4"))]);
    let error = match db.apply(&people.changes) {
        Ok(()) => panic!("the check constraint holds"),
        Err(error) => error,
    };
    assert_eq!((error.statement(), sqlstate(&error)), (Some(1), Some("23514")));
    assert_eq!(db.session.transaction_state(), Transaction::Idle);
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
    let at = RowRef::Read(people.rows[1].key().clone());
    assert_eq!(people.changes.cell(&at, "age"), Some(&new("-1")));
    people.update(1, "age", new("42"));
    assert_eq!(db.apply(&people.changes), Ok(()));
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Alan,Grace,nobody"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cell_another_session_changed_is_not_overwritten() {
    let Some(mut db) = Scratch::new("conflict", PEOPLE) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let mut people = db.open("people");
    people.update(0, "name", new("mine"));
    people.update(1, "name", new("mine"));
    let theirs = db.written("UPDATE {schema}.people SET name = 'theirs' WHERE id = 2");
    rows(&mut *other, &theirs);
    let change = Change::Update(people.rows[1].key().clone());
    assert_eq!(
        db.apply(&people.changes),
        Err(ApplyError::WrongRowCount {
            index: 1,
            change,
            rows: 0,
            expected: 1
        })
    );
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,theirs,Grace"));
    let mut people = db.open("people");
    people.update(1, "name", new("mine"));
    let elsewhere = db.written("UPDATE {schema}.people SET age = 50 WHERE id = 2");
    rows(&mut *other, &elsewhere);
    assert_eq!(db.apply(&people.changes), Ok(()));
    let both = db.scalar("SELECT name || age FROM {schema}.people WHERE id = 2");
    assert_eq!(both.as_deref(), Some("mine50"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_another_session_changed_or_deleted_is_not_deleted() {
    let Some(mut db) = Scratch::new("conflicting delete", PEOPLE) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    for (theirs, left) in [
        ("UPDATE {schema}.people SET age = 50 WHERE id = 2", "Ada,Alan,Grace"),
        ("DELETE FROM {schema}.people WHERE id = 2", "Ada,Grace"),
    ] {
        let mut people = db.open("people");
        people.delete(0);
        people.delete(1);
        rows(&mut *other, &db.written(theirs));
        let result = db.apply(&people.changes);
        assert!(
            matches!(result, Err(ApplyError::WrongRowCount { index: 1, rows: 0, .. })),
            "{result:?}"
        );
        assert_eq!(db.scalar(NAMES).as_deref(), Some(left));
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_change_committed_while_the_statement_waits_for_it_is_seen() {
    let Some(mut db) = Scratch::new("waiting", PEOPLE) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let mut people = db.open("people");
    people.update(1, "name", new("mine"));
    rows(&mut *other, "BEGIN");
    let theirs = db.written("UPDATE {schema}.people SET name = 'theirs' WHERE id = 2");
    rows(&mut *other, &theirs);
    let changes = &people.changes;
    let session = &mut *db.session;
    let result = std::thread::scope(|scope| {
        let committing = scope.spawn(move || commit(session, changes));
        while scalar(&mut *other, "SELECT count(*) FROM pg_locks WHERE NOT granted").as_deref() == Some("0")
            && !committing.is_finished()
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        rows(&mut *other, "COMMIT");
        committing.join()
    });
    assert!(
        matches!(result, Ok(Err(ApplyError::WrongRowCount { index: 0, rows: 0, .. }))),
        "{result:?}"
    );
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,theirs,Grace"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_value_of_every_type_is_written_back_as_it_was_read() {
    let setup = "CREATE TABLE {schema}.every_type (LIKE public.every_type INCLUDING INDEXES)";
    let Some(mut db) = Scratch::new("every type", setup) else {
        return;
    };
    let fixture = open(&mut *db.session, ObjectRef::new(Some("public"), "every_type"));
    let expected = fixture.values.clone();
    assert_eq!(expected.len(), 3);
    let cells = |row: &[Value]| -> Vec<(String, NewValue)> {
        let set = |value: &Value| value.clone().map_or(NewValue::Null, NewValue::Value);
        fixture.names.iter().cloned().zip(row.iter().map(set)).collect()
    };
    let mut copy = db.open("every_type");
    for row in &expected {
        let cells = cells(row);
        let named: Vec<(&str, NewValue)> = cells.iter().map(|(name, new)| (name.as_str(), new.clone())).collect();
        copy.insert(&named);
    }
    assert_eq!(db.apply(&copy.changes), Ok(()));
    let mut copy = db.open("every_type");
    assert_eq!(copy.values, expected);
    for row in 0..3 {
        for (name, new) in cells(&expected[(row + 1) % 3]).into_iter().skip(1) {
            copy.update(row, &name, new);
        }
    }
    assert_eq!(db.apply(&copy.changes), Ok(()));
    let mut copy = db.open("every_type");
    for (row, values) in copy.values.clone().iter().enumerate() {
        assert_eq!(values[0], expected[row][0]);
        assert_eq!(values[1..], expected[(row + 1) % 3][1..]);
        copy.delete(row);
    }
    assert_eq!(db.apply(&copy.changes), Ok(()));
    assert!(db.open("every_type").rows.is_empty());
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_number_is_stored_as_typed_or_refused() {
    let setup = "CREATE TABLE {schema}.numbers (id int PRIMARY KEY, whole int, wide float8, small real, \
           exact numeric); INSERT INTO {schema}.numbers VALUES (1)";
    let Some(mut db) = Scratch::new("numbers", setup) else {
        return;
    };
    let mut numbers = db.open("numbers");
    numbers.update(0, "wide", new("-0"));
    numbers.update(0, "small", new("0.1"));
    numbers.update(0, "exact", new("1.10"));
    assert_eq!(db.apply(&numbers.changes), Ok(()));
    let mut numbers = db.open("numbers");
    assert_eq!(numbers.values[0][2..], ["-0", "0.1", "1.10"].map(text));
    numbers.update(0, "whole", new("1.5"));
    let error = match db.apply(&numbers.changes) {
        Ok(()) => panic!("1.5 is not an integer"),
        Err(error) => error,
    };
    assert_eq!(sqlstate(&error), Some("22P02"));
}

const PLACES: &str = "CREATE TABLE {schema}.places (id int PRIMARY KEY, place int NOT NULL, \
       CONSTRAINT one_each UNIQUE (place) {deferral}); \
     INSERT INTO {schema}.places VALUES (1, 1), (2, 2), (3, 3)";

const ORDER: &str = "SELECT string_agg(id || ':' || place, ',' ORDER BY id) FROM {schema}.places";

#[test]
#[ignore = "needs a Postgres server"]
fn unique_values_and_keys_move_along_a_chain() {
    let Some(mut db) = Scratch::new("chain", &PLACES.replace("{deferral}", "")) else {
        return;
    };
    let mut places = db.open("places");
    for (row, place) in ["2", "3", "4"].into_iter().enumerate() {
        places.update(row, "place", new(place));
        places.update(row, "id", new(place));
    }
    places.insert(&[("id", new("1")), ("place", new("1"))]);
    assert_eq!(db.apply(&places.changes), Ok(()));
    assert_eq!(db.scalar(ORDER).as_deref(), Some("1:1,2:2,3:3,4:4"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_trade_unique_values_only_under_a_deferred_constraint() {
    for (name, deferral, after) in [
        ("immediate swap", "", "1:1,2:2,3:3"),
        ("deferred swap", "DEFERRABLE INITIALLY DEFERRED", "1:2,2:1,3:3"),
    ] {
        let Some(mut db) = Scratch::new(name, &PLACES.replace("{deferral}", deferral)) else {
            return;
        };
        let mut places = db.open("places");
        places.update(0, "place", new("2"));
        places.update(1, "place", new("1"));
        let result = db.apply(&places.changes);
        let refused = result.as_ref().err().and_then(sqlstate);
        assert_eq!(refused, deferral.is_empty().then_some("23505"));
        assert_eq!(db.scalar(ORDER).as_deref(), Some(after));
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_deferred_constraint_that_fails_at_the_commit_changes_nothing() {
    let setup = PLACES.replace("{deferral}", "DEFERRABLE INITIALLY DEFERRED");
    let Some(mut db) = Scratch::new("deferred", &setup) else {
        return;
    };
    let mut places = db.open("places");
    places.update(0, "place", new("2"));
    let error = match db.apply(&places.changes) {
        Ok(()) => panic!("two rows have the same place"),
        Err(error) => error,
    };
    assert!(matches!(error, ApplyError::NotCommitted(_)), "{error:?}");
    assert_eq!((error.statement(), sqlstate(&error)), (None, Some("23505")));
    assert_eq!(db.scalar(ORDER).as_deref(), Some("1:1,2:2,3:3"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_tree_of_rows_is_deleted_from_its_leaves() {
    for (name, action) in [("tree", ""), ("cascading tree", "ON DELETE CASCADE")] {
        let setup = format!(
            "CREATE TABLE {{schema}}.nodes (id int PRIMARY KEY, parent int REFERENCES {{schema}}.nodes {action}); \
             INSERT INTO {{schema}}.nodes VALUES (1, NULL), (2, 1), (3, 2), (4, NULL)"
        );
        let Some(mut db) = Scratch::new(name, &setup) else {
            return;
        };
        let mut nodes = db.open("nodes");
        for row in 0..3 {
            nodes.delete(row);
        }
        assert_eq!(db.apply(&nodes.changes), Ok(()), "{name}");
        let left = db.scalar("SELECT string_agg(id::text, ',') FROM {schema}.nodes");
        assert_eq!(left.as_deref(), Some("4"));
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_transaction_the_user_has_open_is_neither_joined_nor_ended() {
    let Some(mut db) = Scratch::new("open transaction", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("mine"));
    db.sql("BEGIN");
    db.sql("DELETE FROM {schema}.people WHERE id = 3");
    assert_eq!(db.apply(&people.changes), Err(ApplyError::TransactionOpen));
    assert_eq!(db.session.transaction_state(), Transaction::Open);
    db.sql("ROLLBACK");
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancelled_commit_changes_nothing() {
    let Some(mut db) = Scratch::new("cancelled", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("mine"));
    people.update(1, "name", NewValue::expr("SELECT 'slow' FROM pg_sleep(30)"));
    people.update(2, "name", new("mine"));
    let canceller = db.session.canceller();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            canceller.cancel();
        });
        db.apply(&people.changes)
    });
    assert_eq!(result, Err(ApplyError::Cancelled));
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
}

const TREE: &str = "CREATE TABLE {schema}.nodes (id int PRIMARY KEY, name text, \
       parent int REFERENCES {schema}.nodes {action}); \
     INSERT INTO {schema}.nodes VALUES (1, 'root', NULL), (2, 'leaf', 1), (5, 'other', NULL)";

const NODES: &str = "SELECT string_agg(concat_ws(':', id, name, parent), ',' ORDER BY id) FROM {schema}.nodes";

fn missed(result: &Result<(), ApplyError>) -> bool {
    matches!(result, Err(ApplyError::WrongRowCount { rows: 0, .. }))
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_edit_never_lands_on_a_row_renamed_to_the_key_of_a_deleted_one() {
    let Some(mut db) = Scratch::new("renamed", PEOPLE) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let mut people = db.open("people");
    people.update(0, "id", new("02"));
    people.update(1, "id", new("9"));
    rows(&mut *other, &db.written("DELETE FROM {schema}.people WHERE id = 2"));
    let result = db.apply(&people.changes);
    assert!(missed(&result), "{result:?}");
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Grace"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_edit_never_lands_on_a_row_renamed_after_a_cascading_delete() {
    let setup = TREE.replace("{action}", "ON DELETE CASCADE");
    let Some(mut db) = Scratch::new("renamed by cascade", &setup) else {
        return;
    };
    let mut nodes = db.open("nodes");
    nodes.delete(0);
    nodes.update(2, "id", new("02"));
    nodes.update(1, "id", new("3"));
    let result = db.apply(&nodes.changes);
    assert!(missed(&result), "{result:?}");
    assert_eq!(db.scalar(NODES).as_deref(), Some("1:root,2:leaf:1,5:other"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_that_wait_for_each_other_s_values_never_trade_a_key() {
    let Some(mut db) = Scratch::new("waiting keys", &PLACES.replace("{deferral}", "")) else {
        return;
    };
    let mut places = db.open("places");
    places.update(1, "place", new("1"));
    places.update(0, "id", new("2"));
    places.update(0, "place", new("2"));
    let refused = places.changes.to_statements(PgDriver.dialect());
    assert_eq!(
        refused,
        Err(ChangeError::KeysTraded {
            taker: places.rows[0].key().clone(),
            holder: places.rows[1].key().clone()
        })
    );
    assert_eq!(db.scalar(ORDER).as_deref(), Some("1:1,2:2,3:3"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_parent_and_its_child_are_renamed_together() {
    let setup = TREE.replace("{action}", "ON UPDATE CASCADE");
    let Some(mut db) = Scratch::new("renamed tree", &setup) else {
        return;
    };
    let mut nodes = db.open("nodes");
    nodes.update(0, "id", new("10"));
    nodes.update(1, "id", new("20"));
    assert_eq!(db.apply(&nodes.changes), Ok(()));
    assert_eq!(db.scalar(NODES).as_deref(), Some("5:other,10:root,20:leaf:10"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_child_is_moved_before_its_old_parent_is_deleted() {
    for (name, action) in [("moved child", ""), ("moved child restrict", "ON DELETE RESTRICT")] {
        let Some(mut db) = Scratch::new(name, &TREE.replace("{action}", action)) else {
            return;
        };
        let mut nodes = db.open("nodes");
        nodes.delete(0);
        nodes.update(1, "parent", new("5"));
        assert_eq!(db.apply(&nodes.changes), Ok(()), "{name}");
        assert_eq!(db.scalar(NODES).as_deref(), Some("2:leaf:5,5:other"));
    }
}

/// Stages the move of row 2 from row 1 to row 5 with the deletion of `deleted`, and requires the
/// commit to fail and change nothing.
fn assert_not_lost(name: &str, setup: &str, deleted: &[usize]) {
    let Some(mut db) = Scratch::new(name, setup) else {
        return;
    };
    let before = db.scalar(NODES);
    let mut nodes = db.open("nodes");
    nodes.update(1, "parent", new("5"));
    for row in deleted {
        nodes.delete(*row);
    }
    let error = match db.apply(&nodes.changes) {
        Ok(()) => panic!("{name}: the moved row was lost"),
        Err(error) => error,
    };
    let said = match &error {
        ApplyError::WrongRowCount { rows: 0, .. } => "changed or deleted since it was read",
        refused if sqlstate(refused) == Some("23503") => "take the deletion back",
        other => panic!("{name}: {other:?}"),
    };
    assert!(error.to_string().contains(said), "{name}: {error}");
    assert_eq!(db.scalar(NODES), before, "{name}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_moved_row_is_never_lost_to_a_delete_of_the_same_commit() {
    let (cascade, set_null) = (
        TREE.replace("{action}", "ON DELETE CASCADE"),
        TREE.replace("{action}", "ON DELETE SET NULL"),
    );
    let under_the_deleted = format!("{cascade}; UPDATE {{schema}}.nodes SET parent = 1 WHERE id = 5");
    assert_not_lost("lost under sibling", &under_the_deleted, &[0]);
    assert_not_lost("lost with both", &cascade, &[0, 2]);
    assert_not_lost("cleared with both", &set_null, &[0, 2]);
    let managed = format!(
        "{}; ALTER TABLE {{schema}}.nodes ADD manager int REFERENCES {{schema}}.nodes ON DELETE CASCADE; \
         UPDATE {{schema}}.nodes SET manager = 1 WHERE id = 2",
        TREE.replace("{action}", "")
    );
    assert_not_lost("lost to a second reference", &managed, &[0]);
}

/// Makes deleting row 1 delete row 2 through a table of links to `{linked}`.
const LINKED: &str = "CREATE TABLE {schema}.links (id int PRIMARY KEY, \
       node int REFERENCES {schema}.{linked} ON DELETE CASCADE); \
     ALTER TABLE {schema}.nodes ADD link int REFERENCES {schema}.links ON DELETE CASCADE; \
     INSERT INTO {schema}.links VALUES (7, 1); \
     UPDATE {schema}.nodes SET link = 7 WHERE id = 2";

/// [`TREE`] with its rows in a partition of a partition.
const PARTED: &str = "CREATE TABLE {schema}.nodes (id int PRIMARY KEY, name text, \
       parent int REFERENCES {schema}.nodes {action}) PARTITION BY RANGE (id); \
     CREATE TABLE {schema}.positive PARTITION OF {schema}.nodes \
       FOR VALUES FROM (0) TO (1000) PARTITION BY RANGE (id); \
     CREATE TABLE {schema}.low PARTITION OF {schema}.positive FOR VALUES FROM (0) TO (100); \
     INSERT INTO {schema}.nodes VALUES (1, 'root', NULL), (2, 'leaf', 1), (5, 'other', NULL)";

#[test]
#[ignore = "needs a Postgres server"]
fn a_moved_row_is_never_lost_to_a_delete_through_another_table() {
    for (name, tree, linked) in [
        ("lost through a link", TREE, "nodes"),
        ("lost through the table", PARTED, "nodes"),
        ("lost through a partition", PARTED, "low"),
    ] {
        let setup = format!("{tree}; {LINKED}")
            .replace("{action}", "")
            .replace("{linked}", linked);
        assert_not_lost(name, &setup, &[0]);
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_new_reference_the_server_would_clear_is_refused_in_a_partition_too() {
    let setup = PARTED.replace("{action}", "ON UPDATE SET NULL");
    let Some(mut db) = Scratch::new("cleared reference", &setup) else {
        return;
    };
    for table in ["nodes", "positive", "low"] {
        let mut nodes = db.open(table);
        nodes.update(1, "parent", new("5"));
        nodes.update(2, "id", new("50"));
        let refused = nodes.changes.to_statements(PgDriver.dialect());
        assert!(
            matches!(refused, Err(ChangeError::ReferenceCleared { .. })),
            "{table}: {refused:?}"
        );
    }
}

/// Requires a new reference next to a changed key to be refused on the whole table when only the
/// table `low`, whose rows it reads, holds the reference, and both to be kept in two commits.
fn assert_part_s_reference_is_kept(name: &str, setup: &str) {
    let Some(mut db) = Scratch::new(name, setup) else {
        return;
    };
    let mut nodes = db.open("nodes");
    nodes.update(1, "parent", new("5"));
    nodes.update(2, "id", new("50"));
    let refused = nodes.changes.to_statements(PgDriver.dialect());
    assert!(
        matches!(refused, Err(ChangeError::ReferenceCleared { .. })),
        "{name}: {refused:?}"
    );
    for (row, column, value) in [(2, "id", "50"), (1, "parent", "50")] {
        let mut nodes = db.open("nodes");
        nodes.update(row, column, new(value));
        assert_eq!(db.apply(&nodes.changes), Ok(()), "{name}: {column}");
    }
    assert_eq!(db.scalar(NODES).as_deref(), Some("1:root,2:leaf:50,50:other"), "{name}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_new_reference_that_only_a_partition_would_clear_is_refused_on_the_whole_table() {
    let parted = PARTED.replace("REFERENCES {schema}.nodes {action}", "");
    let setup = format!(
        "{parted}; ALTER TABLE {{schema}}.low \
           ADD FOREIGN KEY (parent) REFERENCES {{schema}}.low ON UPDATE SET NULL"
    );
    assert_part_s_reference_is_kept("cleared in a partition", &setup);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_new_reference_that_only_an_inheriting_table_would_clear_is_refused_on_its_parent() {
    let setup = "CREATE TABLE {schema}.nodes (id int, name text, parent int); \
         CREATE TABLE {schema}.low (PRIMARY KEY (id), \
           FOREIGN KEY (parent) REFERENCES {schema}.low ON UPDATE SET NULL) INHERITS ({schema}.nodes); \
         INSERT INTO {schema}.low VALUES (1, 'root', NULL), (2, 'leaf', 1), (5, 'other', NULL)";
    assert_part_s_reference_is_kept("cleared in a child", setup);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_new_reference_over_a_column_only_the_inheriting_table_has_is_refused_on_its_parent() {
    let setup = "CREATE TABLE {schema}.nodes (id int, name text, parent int); \
         CREATE TABLE {schema}.low (region int DEFAULT 1, UNIQUE (id, region), \
           FOREIGN KEY (parent, region) REFERENCES {schema}.low (id, region) ON UPDATE SET NULL) \
           INHERITS ({schema}.nodes); \
         INSERT INTO {schema}.low VALUES (1, 'root', NULL), (2, 'leaf', 1), (5, 'other', NULL)";
    assert_part_s_reference_is_kept("cleared over a column of the child", setup);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_whose_parent_was_deleted_can_be_renamed_with_another() {
    let setup = TREE.replace("{action}", "ON DELETE SET NULL");
    let Some(mut db) = Scratch::new("renamed orphan", &setup) else {
        return;
    };
    let mut nodes = db.open("nodes");
    nodes.delete(0);
    nodes.update(2, "id", new("50"));
    nodes.update(1, "id", new("20"));
    assert_eq!(db.apply(&nodes.changes), Ok(()));
    assert_eq!(db.scalar(NODES).as_deref(), Some("20:leaf,50:other"));
}

/// Numbers that are the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % limit
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    id: u64,
    name: String,
    parent: Option<u64>,
}

/// Each row's key and parent before a round of random edits; `tag` keeps the first key.
const FOREST: [(u64, Option<u64>); 6] = [
    (1, None),
    (2, Some(1)),
    (3, Some(1)),
    (4, Some(2)),
    (5, None),
    (6, Some(5)),
];

fn forest(db: &mut Scratch) -> BTreeMap<u64, Node> {
    let number = |value: &Value| value.as_deref().and_then(|text| text.parse::<u64>().ok());
    db.sql("SELECT tag, id, name, parent FROM {schema}.nodes")
        .iter()
        .filter_map(|row| {
            let node = Node {
                id: number(&row[1])?,
                name: row[2].as_deref()?.to_owned(),
                parent: number(&row[3]),
            };
            Some((number(&row[0])?, node))
        })
        .collect()
}

/// Stages random edits and returns what each edited row has to become, `None` for a deleted one,
/// and whether its parent was edited. When the row `gone` is about to be deleted by someone else,
/// that row is renamed and others may take its key, spelled differently.
fn edit_at_random(
    random: &mut Random,
    round: usize,
    first: usize,
    gone: Option<u64>,
    nodes: &mut Opened,
) -> BTreeMap<u64, Option<(Node, bool)>> {
    let mut wanted = BTreeMap::new();
    for row in (0..FOREST.len()).map(|nth| (first + nth) % FOREST.len()) {
        let (id, parent) = FOREST[row];
        let mut node = Node {
            id,
            name: format!("n{id}"),
            parent,
        };
        if let Some(gone) = gone {
            if id == gone {
                node.id = 9;
                nodes.update(row, "id", new("9"));
            } else if random.below(4) == 0 {
                node.id = gone;
                nodes.update(row, "id", new(&format!("0{gone}")));
            }
        } else {
            match random.below(6) {
                0 | 1 => continue,
                2 => {
                    nodes.delete(row);
                    wanted.insert(id, None);
                    continue;
                }
                _ => {}
            }
            if random.below(2) == 0 {
                node.parent = Some(random.below(8)).filter(|to| *to > 0);
                let to = node.parent.map_or(NewValue::Null, |to| new(&to.to_string()));
                nodes.update(row, "parent", to);
            }
            if random.below(4) == 0 {
                node.id = random.below(9) + 1;
                let zero = if random.below(3) == 0 { "0" } else { "" };
                nodes.update(row, "id", new(&format!("{zero}{}", node.id)));
            }
            if random.below(2) == 0 {
                node.name = format!("x{round}");
                nodes.update(row, "name", new(&node.name));
            }
        }
        let staged = RowRef::Read(nodes.rows[row].key().clone());
        if nodes.changes.row_state(&staged) == RowState::Modified {
            let moved = node.parent != parent;
            wanted.insert(id, Some((node, moved)));
        }
    }
    wanted
}

/// Whether the table is what the edits ask for. A parent that was not edited may have been changed
/// by the server, and a row that was not edited may have been deleted by it.
fn is_as_staged(now: &BTreeMap<u64, Node>, wanted: &BTreeMap<u64, Option<(Node, bool)>>, renames_follow: bool) -> bool {
    let renamed = |id: u64| match wanted.get(&id) {
        Some(Some((node, _))) if renames_follow => Some(node.id),
        _ => None,
    };
    let edited = wanted.iter().all(|(tag, wanted)| match (now.get(tag), wanted) {
        (None, None) => true,
        (Some(found), Some((node, moved))) => {
            let placed = found.parent == node.parent
                || node
                    .parent
                    .is_some_and(|parent| found.parent.is_some() && found.parent == renamed(parent));
            found.id == node.id && found.name == node.name && (placed || !moved)
        }
        _ => false,
    });
    let others = now
        .iter()
        .filter(|(tag, _)| !wanted.contains_key(*tag))
        .all(|(tag, found)| found.id == *tag && found.name == format!("n{tag}"));
    edited && others
}

const ACTIONS: [&str; 4] = ["NO ACTION", "CASCADE", "SET NULL", "SET DEFAULT"];

/// With this seed the test fails when a move runs before a delete that spreads, when an update after
/// a changed key checks only what it writes, and when a reference the server clears is not refused.
#[test]
#[ignore = "needs a Postgres server"]
fn random_edits_of_a_tree_are_saved_as_staged_or_not_at_all() {
    let mut random = Random(7);
    for on_delete in ACTIONS {
        for on_update in ACTIONS {
            let name = format!("random {on_delete} {on_update}");
            let setup = format!(
                "CREATE TABLE {{schema}}.nodes (id int PRIMARY KEY, name text, parent int DEFAULT 5 \
                   REFERENCES {{schema}}.nodes ON DELETE {on_delete} ON UPDATE {on_update}, tag int)"
            );
            let Some(mut db) = Scratch::new(&name, &setup) else {
                return;
            };
            let mut saved = 0;
            for round in 0..75 {
                db.sql("TRUNCATE {schema}.nodes");
                for (id, parent) in FOREST {
                    let parent = parent.map_or("NULL".to_owned(), |parent| parent.to_string());
                    db.sql(&format!(
                        "INSERT INTO {{schema}}.nodes VALUES ({id}, 'n{id}', {parent}, {id})"
                    ));
                }
                let mut nodes = db.open("nodes");
                let first = random.below(6) as usize;
                let gone = (random.below(4) == 0).then(|| [3, 4, 6][random.below(3) as usize]);
                let wanted = edit_at_random(&mut random, round, first, gone, &mut nodes);
                if let Some(gone) = gone {
                    db.sql(&format!("DELETE FROM {{schema}}.nodes WHERE id = {gone}"));
                }
                let before = forest(&mut db);
                let statements = match nodes.changes.to_statements(PgDriver.dialect()) {
                    Ok(statements) => statements,
                    Err(ChangeError::KeysTraded { .. } | ChangeError::ReferenceCleared { .. }) => continue,
                    Err(error) => panic!("{name}, round {round}: {error}"),
                };
                let result = apply(&mut *db.session, &statements, &|| false, &mut |_| {});
                let now = forest(&mut db);
                if result.is_ok() {
                    saved += 1;
                    let as_staged = is_as_staged(&now, &wanted, on_update == "CASCADE");
                    assert!(as_staged, "{name}, round {round}: {statements:#?}\nmade {now:#?}");
                } else {
                    assert_eq!(now, before, "{name}, round {round}: {result:?}");
                }
            }
            assert!(saved > 0, "{name}: no round was saved");
        }
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_checked_whole_conflicts_with_a_change_of_any_column() {
    let setup = "CREATE TABLE {schema}.log (at int, message text); \
         INSERT INTO {schema}.log VALUES (1, 'a'), (2, NULL)";
    let Some(mut db) = Scratch::new("whole rows", setup) else {
        return;
    };
    let object = ObjectRef::new(Some(&db.schema), "log");
    let mut log = open_as(
        &mut *db.session,
        PgDriver.dialect(),
        object,
        ChangeSet::checking_whole_rows,
    );
    log.update(0, "message", new("b"));
    log.update(1, "message", new("c"));
    assert_eq!(db.apply(&log.changes), Ok(()));

    let Some(mut db) = Scratch::new("whole keyed rows", PEOPLE) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let object = ObjectRef::new(Some(&db.schema), "people");
    let mut people = open_as(
        &mut *db.session,
        PgDriver.dialect(),
        object,
        ChangeSet::checking_whole_rows,
    );
    people.update(1, "name", new("mine"));
    rows(
        &mut *other,
        &db.written("UPDATE {schema}.people SET age = 50 WHERE id = 2"),
    );
    let result = db.apply(&people.changes);
    assert!(missed(&result), "{result:?}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_transaction_that_fails_after_its_last_statement_is_not_reported_as_saved() {
    let Some(mut db) = Scratch::new("failed question", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("break"));
    db.sql(
        "CREATE FUNCTION {schema}.transaction_timestamp() RETURNS timestamptz LANGUAGE plpgsql AS $$ BEGIN \
           IF EXISTS (SELECT FROM {schema}.people WHERE name = 'break') THEN RAISE 'asked too late'; END IF; \
           RETURN pg_catalog.transaction_timestamp(); END $$",
    );
    db.sql("SET search_path = {schema}, pg_catalog");
    assert_eq!(db.apply(&people.changes), Err(ApplyError::TransactionLost { index: 0 }));
    assert_eq!(db.session.transaction_state(), Transaction::Idle);
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
}

/// Commits `changes` while another session waits for the committing one to sleep and closes its
/// connection.
fn commit_and_drop(db: &mut Scratch, changes: &ChangeSet) -> Option<Result<(), ApplyError>> {
    let mut other = quary_testkit::pg()?;
    let pid = db.scalar("SELECT pg_backend_pid()")?;
    let session = &mut *db.session;
    let result = std::thread::scope(|scope| {
        let committing = scope.spawn(move || commit(session, changes));
        let asleep = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {pid} AND wait_event = 'PgSleep'");
        while scalar(&mut *other, &asleep).as_deref() == Some("0") && !committing.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        rows(&mut *other, &format!("SELECT pg_terminate_backend({pid})"));
        committing.join()
    });
    db.session = other;
    match result {
        Ok(result) => Some(result),
        Err(_) => panic!("the commit panicked"),
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_connection_dropped_in_a_statement_changes_nothing() {
    let Some(mut db) = Scratch::new("dropped", PEOPLE) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("mine"));
    people.update(1, "name", NewValue::expr("SELECT 'slow' FROM pg_sleep(30)"));
    people.update(2, "name", new("mine"));
    let Some(result) = commit_and_drop(&mut db, &people.changes) else {
        return;
    };
    assert!(
        matches!(result, Err(ApplyError::Refused { index: 1, .. })),
        "{result:?}"
    );
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_connection_dropped_in_the_commit_leaves_the_outcome_open() {
    let setup = format!(
        "{PEOPLE}; CREATE FUNCTION {{schema}}.linger() RETURNS trigger LANGUAGE plpgsql \
           AS $$ BEGIN PERFORM pg_sleep(30); RETURN NULL; END $$; \
         CREATE CONSTRAINT TRIGGER lingers AFTER UPDATE ON {{schema}}.people \
           DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {{schema}}.linger()"
    );
    let Some(mut db) = Scratch::new("dropped commit", &setup) else {
        return;
    };
    let mut people = db.open("people");
    people.update(0, "name", new("mine"));
    let Some(result) = commit_and_drop(&mut db, &people.changes) else {
        return;
    };
    assert!(matches!(result, Err(ApplyError::Unconfirmed(_))), "{result:?}");
    assert_eq!(db.scalar(NAMES).as_deref(), Some("Ada,Alan,Grace"));
}

/// Commits `opened` as the app does, which reads the structure of the table again first.
fn commit_as_read(session: &mut dyn Session, opened: &Opened, structure: &TableStructure) -> Result<(), CommitError> {
    let commit = changes::Commit {
        table: opened.object.clone(),
        structure: structure.clone(),
        statements: staged(opened.changes.to_statements(PgDriver.dialect())),
    };
    changes::commit(session, &commit, &|| false, &mut |_| {})
}

const STOCK: &str = "CREATE TABLE {schema}.stock (id int PRIMARY KEY, name varchar(5), amount int CHECK (amount >= 0));
     INSERT INTO {schema}.stock VALUES (1, 'desk', 5), (2, 'lamp', 7)";

#[test]
#[ignore = "needs a Postgres server"]
fn the_cell_a_refused_value_is_in_is_found_and_nothing_is_saved() {
    let Some(mut scratch) = Scratch::new("blamed", STOCK) else {
        return;
    };
    let mut opened = scratch.open("stock");
    let structure = scratch
        .session
        .table_structure(&opened.object)
        .expect("the table is there");
    opened.update(0, "amount", new("6"));
    opened.update(1, "amount", new("many"));
    opened.update(1, "name", new("light"));
    let result = commit_as_read(&mut *scratch.session, &opened, &structure);
    let Err(CommitError::Failed(ApplyError::Refused { index, error, .. })) = result else {
        panic!("{result:?}")
    };
    assert_eq!(index, 1);
    let row = RowRef::Read(opened.rows[1].key().clone());
    assert_eq!(opened.changes.blamed(&row, &error, &structure), ["amount"]);
    let kept = scratch.scalar("SELECT string_agg(amount::text, ',' ORDER BY id) FROM {schema}.stock");
    assert_eq!(kept.as_deref(), Some("5,7"));
    assert_eq!(scratch.session.transaction_state(), Transaction::Idle);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_altered_meanwhile_holds_the_commit_back() {
    let Some(mut scratch) = Scratch::new("altered", STOCK) else {
        return;
    };
    let mut opened = scratch.open("stock");
    let structure = scratch
        .session
        .table_structure(&opened.object)
        .expect("the table is there");
    opened.update(0, "amount", new("6"));
    scratch.sql("ALTER TABLE {schema}.stock ADD COLUMN note text");
    let result = commit_as_read(&mut *scratch.session, &opened, &structure);
    assert_eq!(
        result,
        Err(CommitError::Altered(vec!["column \"note\" is new".to_owned()]))
    );
    let kept = scratch.scalar("SELECT amount FROM {schema}.stock WHERE id = 1");
    assert_eq!(kept.as_deref(), Some("5"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn comparing_tells_whether_a_commit_was_saved() {
    let Some(mut scratch) = Scratch::new("compared", STOCK) else {
        return;
    };
    let mut opened = scratch.open("stock");
    let structure = scratch
        .session
        .table_structure(&opened.object)
        .expect("the table is there");
    opened.update(0, "amount", new("6"));
    opened.update(1, "name", NewValue::Null);
    let checks = staged(opened.changes.to_checks(PgDriver.dialect()));
    let standing = changes::compare(&mut *scratch.session, &checks, PgDriver.dialect());
    assert_eq!(standing, Ok(Standing::AsRead));
    assert_eq!(commit_as_read(&mut *scratch.session, &opened, &structure), Ok(()));
    let standing = changes::compare(&mut *scratch.session, &checks, PgDriver.dialect());
    assert_eq!(standing, Ok(Standing::Changed));
    scratch.sql("UPDATE {schema}.stock SET amount = 5 WHERE id = 1");
    let standing = changes::compare(&mut *scratch.session, &checks, PgDriver.dialect());
    assert_eq!(standing, Ok(Standing::Mixed { as_read: 1, rows: 2 }));
}

/// How the rows stand for a role that may only do what `grants` say, with the first row of the stock
/// staged to be deleted. `{role}` stands for the role.
fn compared_as(role: &str, grants: &str) -> Option<Result<Standing, DbError>> {
    let setup = format!(
        "{STOCK}; DROP ROLE IF EXISTS {{role}}; CREATE ROLE {{role}}; \
         GRANT USAGE ON SCHEMA {{schema}} TO {{role}}; {grants}"
    );
    let mut scratch = Scratch::new(role, &setup.replace("{role}", role))?;
    let mut opened = scratch.open("stock");
    opened.delete(0);
    let checks = staged(opened.changes.to_checks(PgDriver.dialect()));
    scratch.sql(&format!("SET ROLE {role}"));
    let standing = changes::compare(&mut *scratch.session, &checks, PgDriver.dialect());
    scratch.sql("RESET ROLE");
    scratch.sql("DROP SCHEMA {schema} CASCADE");
    scratch.sql(&format!("DROP ROLE {role}"));
    assert_eq!(scratch.session.transaction_state(), Transaction::Idle);
    Some(standing)
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_role_that_may_only_delete_rows_is_told_why_they_cannot_be_compared() {
    let grants = "GRANT SELECT, DELETE ON {schema}.stock TO {role}";
    let Some(standing) = compared_as("quary_only_deletes", grants) else {
        return;
    };
    let refused = standing.err().map(|error| error.message).unwrap_or_default();
    assert!(
        refused.starts_with("it takes the right to update the rows, "),
        "{refused}"
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_a_policy_hides_from_updates_is_not_taken_for_a_deleted_one() {
    let grants = "GRANT SELECT, UPDATE, DELETE ON {schema}.stock TO {role}; \
         ALTER TABLE {schema}.stock ENABLE ROW LEVEL SECURITY; \
         CREATE POLICY reads ON {schema}.stock FOR SELECT USING (true); \
         CREATE POLICY deletes ON {schema}.stock FOR DELETE USING (true)";
    let Some(standing) = compared_as("quary_no_update_policy", grants) else {
        return;
    };
    assert_eq!(standing, Ok(Standing::Mixed { as_read: 1, rows: 1 }));
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_a_commit_still_holds_are_not_said_to_be_as_they_were_read() {
    let setup = format!(
        "{STOCK}; CREATE FUNCTION {{schema}}.linger() RETURNS trigger LANGUAGE plpgsql \
           AS $$ BEGIN PERFORM pg_sleep(5); RETURN NULL; END $$; \
         CREATE CONSTRAINT TRIGGER lingers AFTER UPDATE ON {{schema}}.stock \
           DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {{schema}}.linger()"
    );
    let Some(mut scratch) = Scratch::new("still committing", &setup) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let mut opened = scratch.open("stock");
    opened.update(0, "amount", new("6"));
    let checks = staged(opened.changes.to_checks(PgDriver.dialect()));
    let pid = scratch.scalar("SELECT pg_backend_pid()").expect("the server says it");
    let session = &mut *scratch.session;
    std::thread::scope(|scope| {
        let committing = scope.spawn(|| commit(session, &opened.changes));
        let asleep = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {pid} AND wait_event = 'PgSleep'");
        while scalar(&mut *other, &asleep).as_deref() == Some("0") && !committing.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let standing = changes::compare(&mut *other, &checks, PgDriver.dialect());
        assert_eq!(standing, Ok(Standing::Busy));
        assert_eq!(other.transaction_state(), Transaction::Idle);
        assert!(matches!(committing.join(), Ok(Ok(()))));
    });
    let standing = changes::compare(&mut *other, &checks, PgDriver.dialect());
    assert_eq!(standing, Ok(Standing::Changed));
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_edit_of_a_row_someone_else_changed_can_be_kept() {
    let Some(mut scratch) = Scratch::new("kept", STOCK) else {
        return;
    };
    let mut opened = scratch.open("stock");
    opened.update(0, "amount", new("6"));
    scratch.sql("UPDATE {schema}.stock SET amount = 9 WHERE id = 1");
    assert!(missed(&scratch.apply(&opened.changes)));
    let key = opened.rows[0].key().clone();
    let sql = staged(opened.changes.to_row_query(&key, PgDriver.dialect()));
    let row = changes::read_again(&mut *scratch.session, &sql).expect("the row can be read");
    let now = staged(opened.changes.row_read_again(&key, row.expect("the row is there")));
    let theirs: Vec<Value> = opened.changes.clashes(&now).into_iter().map(|c| c.theirs).collect();
    assert_eq!(theirs, [Some("9".into())]);
    staged(opened.changes.step("Keep My Edit", |edits| {
        edits.rebase(&now);
        Ok(())
    }));
    assert_eq!(scratch.apply(&opened.changes), Ok(()));
    let kept = scratch.scalar("SELECT amount FROM {schema}.stock WHERE id = 1");
    assert_eq!(kept.as_deref(), Some("6"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn an_error_of_a_trigger_on_another_table_blames_no_cell() {
    let setup = format!(
        "{STOCK}; CREATE TABLE {{schema}}.audit (name text NOT NULL); \
         CREATE FUNCTION {{schema}}.note() RETURNS trigger LANGUAGE plpgsql \
           AS $$ BEGIN INSERT INTO {{schema}}.audit VALUES (NULL); RETURN NEW; END $$; \
         CREATE TRIGGER notes AFTER UPDATE ON {{schema}}.stock FOR EACH ROW EXECUTE FUNCTION {{schema}}.note()"
    );
    let Some(mut scratch) = Scratch::new("elsewhere", &setup) else {
        return;
    };
    let mut opened = scratch.open("stock");
    let structure = scratch
        .session
        .table_structure(&opened.object)
        .expect("the table is there");
    opened.update(0, "name", new("lamp"));
    let result = scratch.apply(&opened.changes);
    let Err(ApplyError::Refused { error, .. }) = result else {
        panic!("{result:?}")
    };
    assert_eq!(error.column(), Some("name"));
    let row = RowRef::Read(opened.rows[0].key().clone());
    assert!(opened.changes.blamed(&row, &error, &structure).is_empty());
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_of_the_fixture_are_added_duplicated_and_deleted_in_a_transaction_rolled_back() {
    let Some(mut session) = quary_testkit::pg() else {
        return;
    };
    let session = &mut *session;
    let customers = ObjectRef::new(Some("public"), "customers");
    let structure = session.table_structure(&customers).expect("the fixture has customers");
    let plan = CopyPlan::new(&structure, PgDriver.dialect());
    let names = "SELECT string_agg(name, ',' ORDER BY name, id) FROM public.customers";
    let before = scalar(session, names);
    rows(session, "BEGIN");
    let mut opened = open(session, customers);
    let place = |id: &str| {
        let found = opened.values.iter().position(|row| row[0].as_deref() == Some(id));
        found.expect("the fixture has the customer")
    };
    let (alan, grace) = (place("2"), place("3"));
    opened.insert(&[("name", new("Edsger")), ("email", new("edsger@example.com"))]);
    let copied = [AnyRow::Read(opened.rows[alan].clone())];
    let repeated = staged(
        opened
            .changes
            .step("Duplicate Row", |staged| staged.duplicate(&copied, &plan)),
    );
    assert_eq!(repeated, [["email".to_owned()]]);
    let copy = opened.changes.inserted().last().expect("the row was copied");
    staged(opened.changes.step("Edit Cell", |staged| {
        staged.update_inserted(copy, "email", new("alan.too@example.com"))
    }));
    opened.delete(grace);
    let statements = staged(opened.changes.to_statements(PgDriver.dialect()));
    assert_eq!(statements.len(), 3);
    for statement in &statements {
        rows(session, &statement.sql);
    }
    assert_eq!(
        scalar(session, names).as_deref(),
        Some("Ada Lovelace,Alan Turing,Alan Turing,Edsger")
    );
    rows(session, "ROLLBACK");
    assert_eq!(scalar(session, names), before);
}
