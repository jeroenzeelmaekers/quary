use quary_core::driver::RunOptions;
use quary_core::grid::SortDir;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{Paging, RowCount, query_columns};
use quary_core::query::{Combine, Filter, FilterOp, FilterValue, Sort, TableQuery};
use quary_core::type_class::TypeClass;

use super::bench::Bench;
use crate::browsing::{every_page, first_ids, page, tab_query};
use crate::{BIG_TABLE_ROWS, scalar};

const PAGE: u64 = 1_000;

fn one(column: &str, op: FilterOp, value: &str) -> Filter {
    Filter::new(column, op, FilterValue::one(value))
}

fn many(column: &str, op: FilterOp, values: &[&str]) -> Filter {
    Filter::new(column, op, FilterValue::many(values))
}

/// Every operator with the ids it finds. None depends on whether the database tells upper from lower
/// case in `=` and `LIKE`, which differs from one to the next.
pub(super) fn operator_cases() -> Vec<(Filter, Vec<i64>)> {
    use FilterOp::*;
    vec![
        (one("id", Equal, "2"), vec![2]),
        (one("id", NotEqual, "2"), vec![1, 3, 4, 5]),
        (one("amount", Equal, "-12.5"), vec![1]),
        (one("amount", Less, "0"), vec![1]),
        (one("amount", LessOrEqual, "0"), vec![1, 2]),
        (one("amount", Greater, "7.25"), vec![4]),
        (one("amount", GreaterOrEqual, "7.25"), vec![3, 4]),
        (one("label", Equal, "50%_off!"), vec![2]),
        (one("label", Equal, "O'Brien \\ back"), vec![3]),
        (one("label", Equal, ""), vec![4]),
        (one("label", NotEqual, "Alpha"), vec![2, 3, 4]),
        (one("label", Like, "A%"), vec![1]),
        (one("label", Like, "_lpha"), vec![1]),
        (one("label", NotLike, "A%"), vec![2, 3, 4]),
        (one("label", Contains, "ALPHA"), vec![1]),
        (one("label", Contains, "%"), vec![2]),
        (one("label", Contains, "_"), vec![2]),
        (one("label", Contains, "!"), vec![2]),
        (one("label", Contains, "\\"), vec![3]),
        (one("label", Contains, "'"), vec![3]),
        (one("label", Contains, ""), vec![1, 2, 3, 4]),
        (one("id", Contains, "3"), vec![3]),
        (one("label", StartsWith, "o'b"), vec![3]),
        (one("label", StartsWith, "%"), vec![]),
        (one("label", EndsWith, "OFF!"), vec![2]),
        (many("label", In, &["Alpha", "O'Brien \\ back", "nobody"]), vec![1, 3]),
        (many("id", In, &["1", "-2", "4"]), vec![1, 4]),
        (many("id", NotIn, &["1", "-2", "4"]), vec![2, 3, 5]),
        (Filter::new("id", Between, FilterValue::range("2", "4")), vec![2, 3, 4]),
        (Filter::new("label", IsNull, FilterValue::None), vec![5]),
        (Filter::new("label", IsNotNull, FilterValue::None), vec![1, 2, 3, 4]),
        (Filter::any_column_contains("BRIEN"), vec![3]),
        (Filter::any_column_contains("'; DROP TABLE x; --"), vec![]),
    ]
}

/// Five rows, the fourth with empty text and the last `NULL` but for its id.
fn labelled(bench: &mut Bench<'_>) -> TableQuery {
    let table = bench.create(
        "filtered",
        "id integer NOT NULL PRIMARY KEY, label varchar(40), amount decimal(12, 2)",
    );
    for (id, label, amount) in [
        ("1", Some("Alpha"), Some("-12.50")),
        ("2", Some("50%_off!"), Some("0")),
        ("3", Some("O'Brien \\ back"), Some("7.25")),
        ("4", Some(""), Some("100")),
        ("5", None, None),
    ] {
        bench.insert(
            &table,
            &[
                (TypeClass::Number, Some(id)),
                (TypeClass::Text, label),
                (TypeClass::Number, amount),
            ],
        );
    }
    let columns = query_columns(&bench.structure(&table));
    TableQuery {
        sort: vec![Sort::new("id", SortDir::Ascending)],
        ..TableQuery::new(table, columns)
    }
}

/// The ids `query` finds, which its count has to agree with when it is not a page.
fn ids(bench: &mut Bench<'_>, query: &TableQuery) -> Vec<i64> {
    let dialect = bench.dialect();
    let (sql, count) = match (query.to_sql(dialect), query.count_sql(dialect)) {
        (Ok(sql), Ok(count)) => (sql, count),
        written => panic!("{query:?} could not be written: {written:?}"),
    };
    let rows = match bench.attempt(&sql, &RunOptions::default()) {
        Ok(ran) => ran.rows,
        Err(err) => panic!("{sql}\nfailed: {err}"),
    };
    let found = first_ids(&rows);
    assert_eq!(found.len(), rows.len(), "{sql}\nreturned a row without an id");
    if query.limit.is_none() {
        let counted = scalar(&mut *bench.session, &count);
        assert_eq!(counted, Some(found.len().to_string()), "{count}");
    }
    found
}

pub(super) fn filters(bench: &mut Bench<'_>) {
    let query = labelled(bench);
    for (filter, expected) in operator_cases() {
        let query = TableQuery {
            filters: vec![filter],
            ..query.clone()
        };
        let sql = query.to_sql(bench.dialect()).unwrap_or_default();
        assert_eq!(ids(bench, &query), expected, "{sql}");
    }
}

pub(super) fn sort_and_combine(bench: &mut Bench<'_>) {
    let query = labelled(bench);
    let both = TableQuery {
        filters: vec![
            one("id", FilterOp::Less, "4"),
            one("amount", FilterOp::GreaterOrEqual, "0"),
        ],
        ..query.clone()
    };
    assert_eq!(ids(bench, &both), [2, 3], "both filters");
    let either = TableQuery {
        combine: Combine::Or,
        ..both.clone()
    };
    assert_eq!(ids(bench, &either), [1, 2, 3, 4], "either filter");
    let raw = TableQuery {
        raw_where: Some("id = 1 OR label = 'O''Brien'".to_owned()),
        ..either.clone()
    };
    assert_eq!(ids(bench, &raw), [1], "either filter and the user's own");
    let sorted = TableQuery {
        sort: vec![Sort::new("amount", SortDir::Descending)],
        ..either
    };
    assert_eq!(ids(bench, &sorted), [4, 3, 2, 1], "from the largest amount");
    let pages: [(u64, u64, &[i64]); 4] = [(2, 0, &[4, 3]), (2, 1, &[3, 2]), (2, 3, &[1]), (0, 0, &[])];
    for (limit, offset, expected) in pages {
        let page = TableQuery {
            limit: Some(limit),
            offset,
            ..sorted.clone()
        };
        assert_eq!(ids(bench, &page), expected, "{limit} rows after {offset}");
    }
}

fn opened(bench: &mut Bench<'_>, table: &ObjectRef) -> (TableQuery, bool) {
    let dialect = bench.dialect();
    tab_query(&mut *bench.session, dialect, table, ObjectKind::Table)
}

pub(super) fn paging_by_key(bench: &mut Bench<'_>) {
    let dialect = bench.dialect();
    let big = bench.fixture_table("big_table");
    let (query, total) = opened(bench, &big);
    assert_eq!(query.sort, [Sort::new("id", SortDir::Ascending)]);
    assert!(total && query.tiebreak.is_none(), "a key gives a total order");
    let session = &mut *bench.session;
    let mut paging = Paging::new(PAGE);
    let first = page(session, dialect, &query, &paging, 0);
    paging.arrived(0, first.len() as u64);
    assert_eq!(first_ids(&first), (1..=1_000).collect::<Vec<_>>());
    assert!(paging.has_next());
    let second = page(session, dialect, &query, &paging, 1);
    paging.arrived(1, second.len() as u64);
    assert_eq!(first_ids(&second), (1_001..=2_000).collect::<Vec<_>>());
    let back = page(session, dialect, &query, &paging, 0);
    assert_eq!(first_ids(&back), first_ids(&first));
    let last_page = BIG_TABLE_ROWS as u64 / PAGE - 1;
    let last = page(session, dialect, &query, &paging, last_page);
    paging.arrived(last_page, last.len() as u64);
    assert_eq!(first_ids(&last).last(), Some(&(BIG_TABLE_ROWS as i64)));
    assert!(page(session, dialect, &query, &paging, last_page + 1).is_empty());
    let count = query.count_sql(dialect).map(|sql| scalar(session, &sql));
    assert_eq!(count, Ok(Some(BIG_TABLE_ROWS.to_string())));
    paging.count = RowCount::Exact(BIG_TABLE_ROWS as u64);
    assert!(!paging.has_next());
    assert_eq!(paging.range_label(), "rows 99,001–100,000 of 100,000");
}

pub(super) fn paging_without_a_key(bench: &mut Bench<'_>) {
    let dialect = bench.dialect();
    let log = bench.fixture_table("event_log");
    let (query, total) = opened(bench, &log);
    let order: Vec<&str> = query.sort.iter().map(|sort| sort.column.as_str()).collect();
    if dialect
        .row_locator(ObjectKind::Table)
        .is_some_and(|locator| locator.stays)
    {
        assert!(
            order.is_empty() && query.tiebreak.is_some(),
            "a place that stays with its row is the whole order, not {order:?}"
        );
    } else {
        assert_eq!(order, ["logged_at", "level", "message"]);
    }
    assert!(total, "every row has one place in the order");
    let mut paged = every_page(&mut *bench.session, dialect, &query, 2);
    assert_eq!(paged.len(), 3);
    let mut all = bench.run(&dialect.select_all(&log)).rows;
    paged.sort();
    all.sort();
    assert_eq!(paged, all, "every row is on one page");
}
