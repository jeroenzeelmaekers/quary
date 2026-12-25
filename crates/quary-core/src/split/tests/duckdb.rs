use super::{Splits, assert_splits, only};
use crate::split::Flavor;

const CASES: &Splits = &[
    ("select 'a\\'; select 2", &["select 'a\\'", "select 2"]),
    (
        "select E'a\\'; select 2'; select 3",
        &["select E'a\\'; select 2'", "select 3"],
    ),
    (
        "select \"a;b\" from t; select 2",
        &["select \"a;b\" from t", "select 2"],
    ),
    (
        "select $$a;b$$; select $x$;$$;$x$",
        &["select $$a;b$$", "select $x$;$$;$x$"],
    ),
    (
        "select $1; select $name; select ?",
        &["select $1", "select $name", "select ?"],
    ),
    ("select 1 /* a /* ; */ ; */; select 2", &["select 1", "select 2"]),
    ("select 1 -- a\r; select 2", &["select 1", "select 2"]),
    ("select [1, 2]; select {'a': 1}", &["select [1, 2]", "select {'a': 1}"]),
    ("select a[1:2]; select 2", &["select a[1:2]", "select 2"]),
    ("from t; from t select a", &["from t", "from t select a"]),
    (
        "begin; insert into t values (1); end; select 1",
        &["begin", "insert into t values (1)", "end", "select 1"],
    ),
    (
        "create macro twice(a) as a * 2; select twice(2)",
        &["create macro twice(a) as a * 2", "select twice(2)"],
    ),
    (
        "create trigger t after insert on x for each statement insert into log values (1); select 1",
        &[
            "create trigger t after insert on x for each statement insert into log values (1)",
            "select 1",
        ],
    ),
    ("copy t from 'a.csv'; select 1", &["copy t from 'a.csv'", "select 1"]),
];

#[test]
fn duckdb_constructs() {
    assert_splits(Flavor::DuckDb, CASES);
}

#[test]
fn duckdb_has_queries_of_its_own() {
    for (sql, expected) in [
        ("from t", true),
        ("with x as (select 1) from x", true),
        ("summarize t", true),
        ("pivot t on a using sum(b)", true),
        ("unpivot t on a, b", true),
        ("describe t", true),
        ("show tables", true),
        ("table t", true),
        ("call pragma_version()", true),
        ("execute p", true),
        ("pragma table_info('t')", true),
        ("select 1 into y", true),
        ("insert into t values (1) returning a", true),
        (
            "merge into t using s on true when matched then delete returning *",
            true,
        ),
        ("pragma memory_limit = '1GB'", false),
        ("insert into t from s", false),
        ("set threads = 1", false),
        ("attach 'a.duckdb'", false),
    ] {
        assert_eq!(only(sql, Flavor::DuckDb).returns_rows, expected, "{sql:?}");
    }
    assert!(!only("from t", Flavor::DuckDb).modifies_data);
    assert!(only("insert into t from s", Flavor::DuckDb).modifies_data);
}
