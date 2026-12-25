//! A table tab's paging on the relations only Postgres has; tables with and without a key are paged by
//! the conformance suite. Ignored by default and skipped when the fixture
//! server is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::collections::HashSet;

use quary_core::driver::{Driver, Session};
use quary_core::grid::SortDir;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{Paging, with_stable_order};
use quary_core::query::{Sort, TableQuery};
use quary_pg::PgDriver;
use quary_testkit::browsing::{every_page, first_ids, page, tab_query};
use quary_testkit::rows;

const PAGE: u64 = 1_000;

/// A schema of its own for one test, dropped again when it ends.
struct Scratch<'a> {
    session: &'a mut dyn Session,
    schema: String,
}

impl<'a> Scratch<'a> {
    fn new(session: &'a mut dyn Session, schema: &str, setup: &str) -> Scratch<'a> {
        let quoted = PgDriver.dialect().quote_ident(schema);
        rows(session, &format!("DROP SCHEMA IF EXISTS {quoted} CASCADE"));
        rows(session, &format!("CREATE SCHEMA {quoted}"));
        rows(session, &setup.replace("{schema}", &quoted));
        Scratch {
            session,
            schema: schema.to_owned(),
        }
    }

    fn object(&self, name: &str) -> ObjectRef {
        ObjectRef::new(Some(&self.schema), name)
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        let quoted = PgDriver.dialect().quote_ident(&self.schema);
        rows(self.session, &format!("DROP SCHEMA IF EXISTS {quoted} CASCADE"));
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_that_tie_on_every_sortable_column_still_page_once_each() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let scratch = Scratch::new(
        &mut *session,
        "quary table paging ties",
        "CREATE TABLE {schema}.tie_big (a int, tags int[], spot point); \
         INSERT INTO {schema}.tie_big SELECT g % 3, ARRAY[g], point(g, g) FROM generate_series(1, 30000) g; \
         ANALYZE {schema}.tie_big",
    );
    let object = scratch.object("tie_big");
    let (query, total) = tab_query(scratch.session, PgDriver.dialect(), &object, ObjectKind::Table);
    let order: Vec<&str> = query.sort.iter().map(|s| s.column.as_str()).collect();
    assert_eq!(order, ["a", "tags"], "arrays of a sortable type sort, points do not");
    assert_eq!(query.tiebreak, Some(ObjectKind::Table));
    assert!(total);
    let without_arrays = TableQuery {
        sort: vec![Sort::new("a", SortDir::Ascending)],
        ..query.clone()
    };
    for query in [&query, &without_arrays] {
        let paged = every_page(scratch.session, PgDriver.dialect(), query, PAGE);
        assert_eq!(paged.len(), 30_000);
        let distinct: HashSet<Option<Box<str>>> = paged.iter().map(|row| row[1].clone()).collect();
        assert_eq!(distinct.len(), 30_000, "every row on exactly one page");
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_view_with_a_column_nothing_sorts_has_no_total_order() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let scratch = Scratch::new(
        &mut *session,
        "quary table paging views",
        "CREATE VIEW {schema}.spots AS SELECT g % 3 AS a, point(g, g) AS spot FROM generate_series(1, 10) g; \
         CREATE VIEW {schema}.sortable AS SELECT g % 3 AS a, ARRAY[g] AS tags FROM generate_series(1, 10) g; \
         CREATE MATERIALIZED VIEW {schema}.kept AS SELECT * FROM {schema}.spots",
    );
    let [spots, sortable, kept] = ["spots", "sortable", "kept"].map(|name| scratch.object(name));
    let (spots, total) = tab_query(scratch.session, PgDriver.dialect(), &spots, ObjectKind::View);
    assert_eq!(spots.sort, [Sort::new("a", SortDir::Ascending)]);
    assert_eq!((spots.tiebreak, total), (None, false));
    let (_, sortable) = tab_query(scratch.session, PgDriver.dialect(), &sortable, ObjectKind::View);
    assert!(sortable, "rows that tie on every column look the same");
    let (kept, total) = tab_query(scratch.session, PgDriver.dialect(), &kept, ObjectKind::MaterializedView);
    assert_eq!((kept.tiebreak, total), (Some(ObjectKind::MaterializedView), true));
    assert_eq!(every_page(scratch.session, PgDriver.dialect(), &kept, 3).len(), 10);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_partitioned_table_with_a_foreign_partition_has_no_total_order() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let scratch = Scratch::new(
        &mut *session,
        "quary table paging foreign",
        "CREATE EXTENSION IF NOT EXISTS postgres_fdw SCHEMA {schema}; \
         CREATE SERVER quary_paging_remote FOREIGN DATA WRAPPER postgres_fdw OPTIONS (host 'localhost'); \
         CREATE TABLE {schema}.visits (region text, spot point) PARTITION BY LIST (region); \
         CREATE TABLE {schema}.visits_north PARTITION OF {schema}.visits FOR VALUES IN ('north'); \
         CREATE FOREIGN TABLE {schema}.visits_south PARTITION OF {schema}.visits FOR VALUES IN ('south') \
           SERVER quary_paging_remote; \
         CREATE TABLE {schema}.local (region text, spot point) PARTITION BY LIST (region); \
         CREATE TABLE {schema}.local_north PARTITION OF {schema}.local FOR VALUES IN ('north')",
    );
    let visits = scratch.object("visits");
    let local = scratch.object("local");
    let (mixed, total) = tab_query(
        scratch.session,
        PgDriver.dialect(),
        &visits,
        ObjectKind::PartitionedTable,
    );
    assert_eq!((mixed.tiebreak, total), (None, false));
    let (local, total) = tab_query(
        scratch.session,
        PgDriver.dialect(),
        &local,
        ObjectKind::PartitionedTable,
    );
    assert_eq!((local.tiebreak, total), (Some(ObjectKind::PartitionedTable), true));
    rows(scratch.session, "DROP SERVER quary_paging_remote CASCADE");
}

/// `query` sorted by the user's `chosen` columns first.
fn sorted_by(query: &TableQuery, chosen: &[Sort]) -> TableQuery {
    TableQuery {
        sort: with_stable_order(chosen, &query.sort),
        ..query.clone()
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_third_page_of_the_big_table_sorted_by_a_column_without_an_index_starts_where_it_should() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let big = ObjectRef::new(Some("public"), "big_table");
    let (query, _) = tab_query(&mut *session, PgDriver.dialect(), &big, ObjectKind::Table);
    for (dir, id, amount) in [(SortDir::Ascending, 20, "2.00"), (SortDir::Descending, 979, "97.90")] {
        let query = sorted_by(&query, &[Sort::new("amount", dir)]);
        let rows = page(&mut *session, PgDriver.dialect(), &query, &Paging::new(PAGE), 2);
        assert_eq!(rows.len(), 1_000);
        assert_eq!(first_ids(&rows).first(), Some(&id), "{dir:?}");
        assert_eq!(rows[0][2].as_deref(), Some(amount), "{dir:?}");
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_sort_by_a_column_of_nulls_and_equal_values_shows_every_row_once() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let scratch = Scratch::new(
        &mut *session,
        "quary table sorting",
        "CREATE TABLE {schema}.keyed (id int PRIMARY KEY, grade int, note text); \
         INSERT INTO {schema}.keyed SELECT g, nullif(g % 4, 0), nullif('n' || g % 3, 'n0') \
           FROM generate_series(1, 5000) g; \
         CREATE TABLE {schema}.keyless AS SELECT id AS seen, grade, note FROM {schema}.keyed",
    );
    for name in ["keyed", "keyless"] {
        let object = scratch.object(name);
        let (query, total) = tab_query(scratch.session, PgDriver.dialect(), &object, ObjectKind::Table);
        assert!(total);
        for dir in [SortDir::Ascending, SortDir::Descending] {
            let query = sorted_by(
                &query,
                &[Sort::new("grade", dir), Sort::new("note", SortDir::Descending)],
            );
            let paged = every_page(scratch.session, PgDriver.dialect(), &query, 300);
            assert_eq!(paged.len(), 5_000);
            let distinct: HashSet<Option<Box<str>>> = paged.iter().map(|row| row[0].clone()).collect();
            assert_eq!(distinct.len(), 5_000, "{name} {dir:?}: every row on exactly one page");
            let nulls = paged.iter().take_while(|row| row[1].is_none()).count();
            let expected = if dir == SortDir::Descending { 1_250 } else { 0 };
            assert_eq!(
                nulls, expected,
                "{name} {dir:?}: Postgres takes NULL as the highest value"
            );
        }
    }
}
