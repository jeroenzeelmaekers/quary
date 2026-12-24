//! Rows found again by their identity on a real server: read by `TableQuery`, addressed by
//! `RowIdentity`, updated, and rolled back. Ignored by default and skipped when the fixture server
//! is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use quary_core::driver::{Driver, Event, Finish, RunOptions, Session};
use quary_core::grid::{Row, Value};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::query_columns;
use quary_core::query::{KeyReader, RowIdentity, RowKey, TableQuery};
use quary_pg::PgDriver;
use quary_testkit::{rows, scalar};

const SCHEMA: &str = "quary row identity";

/// One relation as a table tab reads it, with nothing shown but its first column.
struct Opened {
    object: ObjectRef,
    identity: RowIdentity,
    reader: KeyReader,
    rows: Vec<Row>,
}

impl Opened {
    fn key(&self, row: usize) -> RowKey {
        match self.reader.key(&self.rows[row]) {
            Ok(key) => key,
            Err(err) => panic!("row {row} has no key: {err}"),
        }
    }

    /// Runs `UPDATE … SET set` on the row read as `key`, and tells how many rows it changed.
    fn update(&self, session: &mut dyn Session, set: &str, key: &RowKey) -> u64 {
        let dialect = PgDriver.dialect();
        let predicate = match self.identity.predicate(key, dialect) {
            Ok(predicate) => predicate,
            Err(err) => panic!("the row could not be addressed: {err}"),
        };
        changed(
            session,
            &format!("UPDATE {} SET {set} WHERE {predicate}", dialect.qualified(&self.object)),
        )
    }
}

fn changed(session: &mut dyn Session, sql: &str) -> u64 {
    let mut changed = None;
    let outcome = session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Finished(Finish::Changed(count, _)) = event {
            changed = Some(count);
        }
    });
    match (outcome, changed) {
        (Ok(()), Some(count)) => count,
        (Ok(()), None) => panic!("{sql} reported no count"),
        (Err(err), _) => panic!("{sql} failed: {err}"),
    }
}

fn open(session: &mut dyn Session, object: ObjectRef, kind: ObjectKind) -> Opened {
    let dialect = PgDriver.dialect();
    let structure = match session.table_structure(&object) {
        Ok(structure) => structure,
        Err(err) => panic!("the structure of {} could not be read: {err}", object.name),
    };
    let identity = match RowIdentity::resolve(&structure, kind, dialect) {
        Ok(identity) => identity,
        Err(reason) => panic!("{}: {reason}", object.name),
    };
    let mut shown = query_columns(&structure);
    shown.truncate(1);
    let query = TableQuery {
        identity: Some(identity.clone()),
        ..TableQuery::new(object.clone(), shown)
    };
    let sql = match query.to_sql(dialect) {
        Ok(sql) => sql,
        Err(err) => panic!("the query could not be written: {err}"),
    };
    let mut names: Vec<String> = Vec::new();
    let mut read: Vec<Row> = Vec::new();
    let outcome = session.run(&sql, &RunOptions::default(), &mut |event| match event {
        Event::Begin(columns) => names = columns.into_iter().map(|column| column.name).collect(),
        Event::Rows(batch) => read.extend(batch),
        _ => {}
    });
    if let Err(err) = outcome {
        panic!("{sql} failed: {err}");
    }
    let reader = match identity.locate(|name| names.iter().position(|n| n == name)) {
        Ok(reader) => reader,
        Err(reason) => panic!("{sql}: {reason}"),
    };
    Opened {
        object,
        identity,
        reader,
        rows: read,
    }
}

/// Begins a transaction holding a schema of its own, which the test ends by rolling back.
fn begin(session: &mut dyn Session, setup: &str) {
    let schema = PgDriver.dialect().quote_ident(SCHEMA);
    rows(session, "BEGIN");
    rows(session, &format!("CREATE SCHEMA {schema}"));
    rows(session, &setup.replace("{schema}", &schema));
}

fn scratch(name: &str) -> ObjectRef {
    ObjectRef::new(Some(SCHEMA), name)
}

fn text(value: &str) -> Value {
    Some(value.into())
}

#[test]
#[ignore = "needs a Postgres server"]
fn one_of_two_identical_rows_of_the_keyless_table_is_updated_through_its_ctid() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    rows(session, "BEGIN");
    let log = open(session, ObjectRef::new(Some("public"), "event_log"), ObjectKind::Table);
    assert_eq!(log.identity.names(), ["tableoid", "ctid", "xmin"]);
    assert_eq!(log.rows.len(), 3);
    let (first, second) = (log.key(0), log.key(1));
    assert_ne!(first, second);
    assert_eq!(log.update(session, "message = 'edited'", &first), 1);
    let edited = "SELECT count(*) FROM public.event_log WHERE message = 'edited'";
    assert_eq!(scalar(session, edited).as_deref(), Some("1"));
    assert_eq!(
        log.update(session, "message = 'again'", &first),
        0,
        "the row moved when it was updated"
    );
    assert_eq!(log.update(session, "message = 'edited'", &second), 1);
    rows(session, "ROLLBACK");
    assert_eq!(scalar(session, edited).as_deref(), Some("0"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_that_took_the_place_of_the_one_read_is_left_alone() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    begin(
        session,
        "CREATE TABLE {schema}.notes (body text); INSERT INTO {schema}.notes VALUES ('read')",
    );
    let read = open(session, scratch("notes"), ObjectKind::Table);
    let qualified = PgDriver.dialect().qualified(&read.object);
    rows(session, "SAVEPOINT another_transaction_id");
    rows(session, &format!("TRUNCATE {qualified}"));
    rows(session, &format!("INSERT INTO {qualified} VALUES ('other')"));
    let now = open(session, scratch("notes"), ObjectKind::Table);
    assert_eq!(
        now.rows[0][..3],
        [text("other"), read.rows[0][1].clone(), read.rows[0][2].clone()]
    );
    assert_eq!(read.update(session, "body = 'wrong'", &read.key(0)), 0);
    assert_eq!(now.update(session, "body = 'right'", &now.key(0)), 1);
    rows(session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_row_of_a_partition_is_updated_through_the_parent_without_a_key() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    begin(
        session,
        "CREATE TABLE {schema}.visits (region text, note text) PARTITION BY LIST (region); \
         CREATE TABLE {schema}.north PARTITION OF {schema}.visits FOR VALUES IN ('north'); \
         CREATE TABLE {schema}.south PARTITION OF {schema}.visits FOR VALUES IN ('south'); \
         INSERT INTO {schema}.visits VALUES ('north', 'a'), ('south', 'a')",
    );
    let visits = open(session, scratch("visits"), ObjectKind::PartitionedTable);
    assert_eq!(
        visits.rows[0][2], visits.rows[1][2],
        "both rows are the first of their table"
    );
    for row in 0..2 {
        assert_eq!(visits.update(session, "note = 'b'", &visits.key(row)), 1);
    }
    rows(session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn keys_of_every_type_find_their_row_again_from_the_printed_value() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    begin(
        session,
        "CREATE TYPE {schema}.mood AS ENUM ('sad', 'happy'); \
         CREATE DOMAIN {schema}.amount AS numeric; \
         CREATE TABLE {schema}.keyed (shown text, small real, wide double precision, price money, \
           big bigint, amount {schema}.amount, code char(4), at timestamptz, span interval, flag bool, \
           doc jsonb, raw bytea, id uuid, feeling {schema}.mood, tags text[], host inet, \"we\"\"ird -- col\" text, \
           PRIMARY KEY (small, wide, price, big, amount, code, at, span, flag, doc, raw, id, feeling, tags, \
             host, \"we\"\"ird -- col\")); \
         INSERT INTO {schema}.keyed SELECT 'x', 0.1, 0.1::float8 + 0.2::float8, 1234.5, 9007199254740993, \
           'NaN', 'ab', '2026-01-02 03:04:05.678901+00', '1 day 2 hours', true, '{\"a\": \"it''s\"}', \
           '\\x00ff27', '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c', 'happy', ARRAY['b c', NULL, '\"'], '::1', \
           'O''Brien ' || chr(92) || n FROM generate_series(1, 2) n",
    );
    let keyed = open(session, scratch("keyed"), ObjectKind::Table);
    assert_eq!(keyed.identity.names().len(), 16);
    assert_eq!(keyed.rows.len(), 2);
    for row in 0..2 {
        assert_eq!(keyed.update(session, "shown = 'y'", &keyed.key(row)), 1);
    }
    rows(session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_unique_key_that_allows_null_is_passed_over_for_one_that_does_not() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    begin(
        session,
        "CREATE TABLE {schema}.people (name text, email text UNIQUE, code text NOT NULL UNIQUE); \
         INSERT INTO {schema}.people VALUES ('a', NULL, '1'), ('a', NULL, '2')",
    );
    let people = open(session, scratch("people"), ObjectKind::Table);
    assert_eq!(people.identity.names(), ["code"]);
    assert_eq!(people.update(session, "name = 'b'", &people.key(1)), 1);
    rows(session, "ROLLBACK");
}
