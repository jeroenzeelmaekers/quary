use super::{Splits, assert_splits, only};
use crate::split::Flavor;

const CASES: &Splits = &[
    ("select 'a\\'; select 2", &["select 'a\\'", "select 2"]),
    ("select E'a\\'; select 2", &["select E'a\\'", "select 2"]),
    ("select `a;b` from t; select 2", &["select `a;b` from t", "select 2"]),
    ("select [a;b]", &["select [a", "b]"]),
    ("select $$a;b$$", &["select $$a", "b$$"]),
    ("select 1 # 2; select 3", &["select 1 # 2", "select 3"]),
    ("select 1--1; select 2", &["select 1"]),
    ("select 1 /* a /* b */; select 2", &["select 1", "select 2"]),
    (
        "delimiter //\nselect 1; select 2",
        &["delimiter //\nselect 1", "select 2"],
    ),
    (
        "create procedure p() begin select 1; select case when a then 1 end; end; select 2",
        &[
            "create procedure p() begin select 1; select case when a then 1 end; end",
            "select 2",
        ],
    ),
    (
        "create function f() returns int begin atomic return 1; end; select 2",
        &["create function f() returns int begin atomic return 1; end", "select 2"],
    ),
    (
        "create trigger t after insert on x begin update y set a = 1; end; select 2",
        &[
            "create trigger t after insert on x begin update y set a = 1; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin if a then select 1; end if; while b loop select 2; end loop; while c do select 3; end while; end; select 4",
        &[
            "create procedure p() begin if a then select 1; end if; while b loop select 2; end loop; while c do select 3; end while; end",
            "select 4",
        ],
    ),
    (
        "create procedure p() begin case a when 1 then select 1; end case; repeat select 2; until b end repeat; for c in d loop select 3; end loop; end; select 4",
        &[
            "create procedure p() begin case a when 1 then select 1; end case; repeat select 2; until b end repeat; for c in d loop select 3; end loop; end",
            "select 4",
        ],
    ),
    (
        "create procedure p() begin select case when a then 1. end; select b as begin from t; end; select 2",
        &[
            "create procedure p() begin select case when a then 1. end; select b as begin from t; end",
            "select 2",
        ],
    ),
    (
        "create procedure p as begin select 1 end; select 2",
        &["create procedure p as begin select 1 end", "select 2"],
    ),
    ("begin; select 1; end", &["begin", "select 1", "end"]),
];

#[test]
fn generic_constructs() {
    assert_splits(Flavor::Generic, CASES);
}

#[test]
fn generic_flags_what_the_script_leaves_open() {
    for sql in [
        "select 'abc; x",
        "select \"abc; x",
        "select `abc; x",
        "select 1 /* abc; x",
    ] {
        let statement = only(sql, Flavor::Generic);
        assert_eq!(statement.text(sql), sql);
        assert!(statement.unterminated, "{sql:?}");
    }
}

#[test]
fn generic_is_the_default_flavor() {
    assert_eq!(Flavor::default(), Flavor::Generic);
}

#[test]
fn a_routine_body_never_closed_is_flagged_in_every_flavor() {
    let cases = [
        (Flavor::Generic, "create procedure p() begin select 1; select 2;"),
        (Flavor::MySql, "create procedure p() begin select 1; select 2;"),
        (
            Flavor::MySql,
            "create procedure p() begin if a then select 1; end if; select 2; -- end\n",
        ),
        (
            Flavor::MySql,
            "create trigger t before insert on x for each row begin set new.a = case when 1 then 2 end; select 2;",
        ),
        (
            Flavor::Sqlite,
            "create trigger t after insert on x begin select 1; select 2;\n",
        ),
        (
            Flavor::Postgres,
            "create function f() returns int begin atomic select 1; select 2;",
        ),
    ];
    for (flavor, sql) in cases {
        let statement = only(sql, flavor);
        assert!(sql.starts_with(statement.text(sql)), "{flavor:?}: {sql:?}");
        assert!(statement.text(sql).ends_with("select 2;"), "{flavor:?}: {sql:?}");
        assert!(statement.unterminated, "{flavor:?}: {sql:?}");
    }
    let closed = [
        (Flavor::Generic, "create procedure p() begin select 1; end"),
        (Flavor::MySql, "create procedure p() begin select 1; end"),
        (
            Flavor::Sqlite,
            "create trigger t after insert on x begin select 1; end -- done",
        ),
        (
            Flavor::Postgres,
            "create function f() returns int begin atomic select 1; end",
        ),
    ];
    for (flavor, sql) in closed {
        assert!(!only(sql, flavor).unterminated, "{flavor:?}: {sql:?}");
    }
}
