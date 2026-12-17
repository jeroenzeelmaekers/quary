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
