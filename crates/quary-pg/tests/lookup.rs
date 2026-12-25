//! The rows a foreign key can point at, searched on a real server. Ignored by default and skipped when
//! the fixture server is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

#![allow(clippy::expect_used)]

use quary_core::driver::{Driver, Session};
use quary_core::grid::Row;
use quary_core::object::ObjectRef;
use quary_core::query::Lookup;
use quary_pg::PgDriver;
use quary_testkit::rows;

const SCHEMA: &str = "quary_lookup";
const TABLES: &str = "CREATE SCHEMA quary_lookup; \
    CREATE TABLE quary_lookup.people (id int4 PRIMARY KEY, since date, name text); \
    INSERT INTO quary_lookup.people VALUES (1, NULL, 'Joanna'), (3, NULL, 'Annabel'), (7, NULL, 'Ann'), \
    (12, NULL, '50%_off!'), (13, NULL, $$O'Brien \\ back$$), (120, NULL, NULL), \
    (200, NULL, repeat('long ', 1000)); \
    CREATE TABLE quary_lookup.tokens (id uuid PRIMARY KEY, owner varchar(20)); \
    INSERT INTO quary_lookup.tokens VALUES ('6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c', 'ada'), \
    ('00000000-0000-0000-0000-000000000002', '6f1c'); \
    CREATE TABLE quary_lookup.countries (code text PRIMARY KEY, name text); \
    INSERT INTO quary_lookup.countries VALUES ('be', 'Belgium'), ('nl', 'Netherlands'), ('de', 'Germany'); \
    CREATE TABLE quary_lookup.days (id int8 PRIMARY KEY, day date); \
    INSERT INTO quary_lookup.days VALUES (-12, NULL), (-1, NULL), (1, NULL)";

fn drop_schema(session: &mut dyn Session) {
    rows(session, "DROP SCHEMA IF EXISTS quary_lookup CASCADE");
}

fn lookup(session: &mut dyn Session, table: &str, key: &str) -> Lookup {
    let table = ObjectRef::new(Some(SCHEMA), table);
    let structure = session.table_structure(&table).expect("the table is described");
    Lookup::new(table, &structure, key).expect("the table has the key")
}

/// The first 20 rows that fit `typed`, each its key and its text.
fn found(session: &mut dyn Session, lookup: &Lookup, typed: &str) -> Vec<(String, Option<String>)> {
    let sql = lookup
        .sql(typed, 20, PgDriver.dialect())
        .expect("the search can be written");
    let owned = |row: &Row, at: usize| row.get(at).cloned().flatten().map(String::from);
    rows(session, &sql)
        .iter()
        .map(|row| (owned(row, 0).unwrap_or_default(), owned(row, 1)))
        .collect()
}

fn keys(session: &mut dyn Session, lookup: &Lookup, typed: &str) -> Vec<String> {
    found(session, lookup, typed).into_iter().map(|(key, _)| key).collect()
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_are_found_by_key_and_text_with_the_best_first_under_both_string_settings() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    drop_schema(session);
    rows(session, "SET standard_conforming_strings = on");
    rows(session, TABLES);
    let people = lookup(session, "people", "id");
    let tokens = lookup(session, "tokens", "id");
    let countries = lookup(session, "countries", "code");
    let days = lookup(session, "days", "id");
    for conforming in quary_testkit::pg_string_settings(session) {
        rows(session, &format!("SET standard_conforming_strings = {conforming}"));
        let cases: [(&Lookup, &str, &[&str]); 14] = [
            (&people, "", &["1", "3", "7", "12", "13", "120", "200"]),
            (&people, "ann", &["7", "3", "1"]),
            (&people, "12", &["12", "120"]),
            (&people, "%_", &["12"]),
            (&people, "_", &["12"]),
            (&people, "!", &["12"]),
            (&people, "o'b", &["13"]),
            (&people, "\\ b", &["13"]),
            (&people, "nobody", &[]),
            (
                &tokens,
                "6F1C",
                &[
                    "00000000-0000-0000-0000-000000000002",
                    "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c",
                ],
            ),
            (&countries, "NL", &["nl"]),
            (&countries, "e", &["be", "de", "nl"]),
            (&days, "-1", &["-1", "-12"]),
            (&days, "monday", &[]),
        ];
        for (lookup, typed, expected) in cases {
            assert_eq!(keys(session, lookup, typed), expected, "{conforming}: {typed}");
        }
    }
    let long = found(session, &people, "200");
    let text = long.first().and_then(|(_, text)| text.as_deref());
    assert_eq!(text.map(str::len), Some(200), "only the start of a text is read");
    drop_schema(session);
}
