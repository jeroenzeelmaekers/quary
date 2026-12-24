use super::{Splits, assert_splits, only};
use crate::split::Flavor;

const CASES: &Splits = &[
    ("select 'a\\'; select 2", &["select 'a\\'", "select 2"]),
    ("select \"a\\\"; select 2", &["select \"a\\\"", "select 2"]),
    ("select `a;b` from t; select 2", &["select `a;b` from t", "select 2"]),
    (
        "select [a;b] from t; select [c]]; select 3",
        &["select [a;b] from t", "select [c]]", "select 3"],
    ),
    ("select ['\"`]; select 2", &["select ['\"`]", "select 2"]),
    ("select 1 /* a /* b */; select 2", &["select 1", "select 2"]),
    ("select 1 # 2; select 3", &["select 1 # 2", "select 3"]),
    ("select 1--1; select 2", &["select 1"]),
    (
        "select $$; select $name; select ?1",
        &["select $$", "select $name", "select ?1"],
    ),
    ("select E'a\\'; select 2", &["select E'a\\'", "select 2"]),
    (
        "delimiter //\nselect 1; select 2",
        &["delimiter //\nselect 1", "select 2"],
    ),
    (
        "CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE y SET a = CASE WHEN new.a > 0 THEN 1 ELSE 0 END; INSERT INTO log VALUES (new.id); END; SELECT 1",
        &[
            "CREATE TRIGGER t AFTER INSERT ON x BEGIN UPDATE y SET a = CASE WHEN new.a > 0 THEN 1 ELSE 0 END; INSERT INTO log VALUES (new.id); END",
            "SELECT 1",
        ],
    ),
    (
        "create temp trigger if not exists t instead of update of a, b on v for each row when old.a <> new.a begin delete from x where id = old.id; select case when 1 then case when 2 then 3 end end; end;\nselect 1;",
        &[
            "create temp trigger if not exists t instead of update of a, b on v for each row when old.a <> new.a begin delete from x where id = old.id; select case when 1 then case when 2 then 3 end end; end",
            "select 1",
        ],
    ),
    (
        "create trigger t after insert on x begin select 'end;'; -- end;\n select [end]; end; select 1",
        &[
            "create trigger t after insert on x begin select 'end;'; -- end;\n select [end]; end",
            "select 1",
        ],
    ),
    (
        "create trigger t after insert on x begin update y set a = case when new.b then 1. end; end; select 2",
        &[
            "create trigger t after insert on x begin update y set a = case when new.b then 1. end; end",
            "select 2",
        ],
    ),
    (
        "BEGIN; INSERT INTO t VALUES (1); END; SELECT 1",
        &["BEGIN", "INSERT INTO t VALUES (1)", "END", "SELECT 1"],
    ),
    (
        "begin transaction; select 1; end transaction",
        &["begin transaction", "select 1", "end transaction"],
    ),
    (
        "create table t (begin int, [trigger] int); select 1",
        &["create table t (begin int, [trigger] int)", "select 1"],
    ),
    (
        "create procedure p() begin select 1; end",
        &["create procedure p() begin select 1", "end"],
    ),
];

#[test]
fn sqlite_constructs() {
    assert_splits(Flavor::Sqlite, CASES);
}

#[test]
fn sqlite_flags_what_the_script_leaves_open() {
    let cases = [
        "select 'abc; select 2",
        "select \"abc; select 2",
        "select `abc; select 2",
        "select [abc; select 2",
        "select 1 /* a ; select 2",
    ];
    for sql in cases {
        let statement = only(sql, Flavor::Sqlite);
        assert_eq!(statement.text(sql), sql);
        assert!(statement.unterminated, "{sql:?}");
    }
    assert!(!only("select [a] -- fine", Flavor::Sqlite).unterminated);
}
