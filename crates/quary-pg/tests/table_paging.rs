//! A table tab's paging against the fixture server: the stable order the structure gives, each
//! page as `TableQuery` writes it, and the count. Ignored by default and skipped when the fixture
//! server is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::collections::HashSet;

use quary_core::driver::{Driver, Session};
use quary_core::grid::{Row, SortDir};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{Paging, RowCount, StableOrder, query_columns, stable_order};
use quary_core::query::{Sort, TableQuery};
use quary_pg::PgDriver;
use quary_testkit::{BIG_TABLE_ROWS, rows, scalar};

const PAGE: u64 = 1_000;

fn table(name: &str) -> ObjectRef {
    ObjectRef::new(Some("public"), name)
}

/// The query of a table tab on `object`, a relation of `kind`, ordered as its pages are, and
/// whether that order is total.
fn tab_query(session: &mut dyn Session, object: &ObjectRef, kind: ObjectKind) -> (TableQuery, bool) {
    let structure = match session.table_structure(object) {
        Ok(structure) => structure,
        Err(err) => panic!("the structure of {} could not be read: {err}", object.name),
    };
    let StableOrder { sort, tiebreak, total } = stable_order(&structure, kind, PgDriver.dialect());
    let query = TableQuery {
        sort,
        tiebreak,
        ..TableQuery::new(object.clone(), query_columns(&structure))
    };
    (query, total)
}

fn page(session: &mut dyn Session, query: &TableQuery, paging: &Paging, page: u64) -> Vec<Row> {
    let sql = TableQuery {
        limit: Some(paging.size),
        offset: paging.offset_of(page),
        ..query.clone()
    }
    .to_sql(PgDriver.dialect());
    match sql {
        Ok(sql) => rows(session, &sql),
        Err(err) => panic!("the page could not be written: {err}"),
    }
}

/// Every page of `query` at `size` rows, until one comes back short.
fn every_page(session: &mut dyn Session, query: &TableQuery, size: u64) -> Vec<Row> {
    let paging = Paging::new(size);
    let mut all = Vec::new();
    for n in 0.. {
        let rows = page(session, query, &paging, n);
        let short = (rows.len() as u64) < size;
        all.extend(rows);
        if short {
            break;
        }
    }
    all
}

fn first_ids(rows: &[Row]) -> Vec<i64> {
    rows.iter()
        .filter_map(|row| row.first()?.as_deref()?.parse().ok())
        .collect()
}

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
fn the_big_table_pages_forward_and_back_by_its_primary_key() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    let (query, total) = tab_query(session, &table("big_table"), ObjectKind::Table);
    assert_eq!(query.sort, [Sort::new("id", SortDir::Ascending)]);
    assert!(total && query.tiebreak.is_none());
    let mut paging = Paging::new(PAGE);
    let first = page(session, &query, &paging, 0);
    paging.arrived(0, first.len() as u64);
    assert_eq!(first_ids(&first), (1..=1_000).collect::<Vec<_>>());
    assert!(paging.has_next());
    let second = page(session, &query, &paging, 1);
    paging.arrived(1, second.len() as u64);
    assert_eq!(first_ids(&second), (1_001..=2_000).collect::<Vec<_>>());
    let back = page(session, &query, &paging, 0);
    assert_eq!(first_ids(&back), first_ids(&first));
    let last_page = BIG_TABLE_ROWS as u64 / PAGE - 1;
    let last = page(session, &query, &paging, last_page);
    paging.arrived(last_page, last.len() as u64);
    assert_eq!(first_ids(&last).last(), Some(&(BIG_TABLE_ROWS as i64)));
    assert!(page(session, &query, &paging, last_page + 1).is_empty());
    let count = query.count_sql(PgDriver.dialect()).map(|sql| scalar(session, &sql));
    assert_eq!(count, Ok(Some(BIG_TABLE_ROWS.to_string())));
    paging.count = RowCount::Exact(BIG_TABLE_ROWS as u64);
    assert!(!paging.has_next());
    assert_eq!(paging.range_label(), "rows 99,001–100,000 of 100,000");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_without_a_primary_key_pages_by_every_column_and_misses_no_row() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    let (query, total) = tab_query(session, &table("event_log"), ObjectKind::Table);
    let order: Vec<&str> = query.sort.iter().map(|s| s.column.as_str()).collect();
    assert_eq!(order, ["logged_at", "level", "message"]);
    assert!(total);
    let mut paged = every_page(session, &query, 2);
    assert_eq!(paged.len(), 3);
    let mut all = rows(
        session,
        &format!(
            "SELECT logged_at, level, message FROM {}",
            PgDriver.dialect().qualified(&table("event_log"))
        ),
    );
    paged.sort();
    all.sort();
    assert_eq!(paged, all);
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
    let (query, total) = tab_query(scratch.session, &object, ObjectKind::Table);
    let order: Vec<&str> = query.sort.iter().map(|s| s.column.as_str()).collect();
    assert_eq!(order, ["a", "tags"], "arrays of a sortable type sort, points do not");
    assert_eq!(query.tiebreak, Some(ObjectKind::Table));
    assert!(total);
    let without_arrays = TableQuery {
        sort: vec![Sort::new("a", SortDir::Ascending)],
        ..query.clone()
    };
    for query in [&query, &without_arrays] {
        let paged = every_page(scratch.session, query, PAGE);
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
    let (spots, total) = tab_query(scratch.session, &spots, ObjectKind::View);
    assert_eq!(spots.sort, [Sort::new("a", SortDir::Ascending)]);
    assert_eq!((spots.tiebreak, total), (None, false));
    let (_, sortable) = tab_query(scratch.session, &sortable, ObjectKind::View);
    assert!(sortable, "rows that tie on every column look the same");
    let (kept, total) = tab_query(scratch.session, &kept, ObjectKind::MaterializedView);
    assert_eq!((kept.tiebreak, total), (Some(ObjectKind::MaterializedView), true));
    assert_eq!(every_page(scratch.session, &kept, 3).len(), 10);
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
    let (mixed, total) = tab_query(scratch.session, &visits, ObjectKind::PartitionedTable);
    assert_eq!((mixed.tiebreak, total), (None, false));
    let (local, total) = tab_query(scratch.session, &local, ObjectKind::PartitionedTable);
    assert_eq!((local.tiebreak, total), (Some(ObjectKind::PartitionedTable), true));
    rows(scratch.session, "DROP SERVER quary_paging_remote CASCADE");
}
