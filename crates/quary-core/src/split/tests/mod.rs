mod copy;
mod cursor;
mod duckdb;
mod dumps;
mod every_row;
mod generic;
mod hostile;
mod mysql;
mod postgres;
mod property;
mod rows;
mod run;
mod speed;
mod sqlite;
mod stream;
mod syntax;
mod tokens;

use super::{Flavor, Statement, split};

const FLAVORS: [Flavor; 5] = [
    Flavor::Generic,
    Flavor::Postgres,
    Flavor::MySql,
    Flavor::Sqlite,
    Flavor::DuckDb,
];

type Splits = [(&'static str, &'static [&'static str])];

fn texts(sql: &str, flavor: Flavor) -> Vec<&str> {
    split(sql, flavor).iter().map(|statement| statement.text(sql)).collect()
}

fn assert_splits(flavor: Flavor, cases: &Splits) {
    for (sql, expected) in cases {
        assert_eq!(&texts(sql, flavor), expected, "{flavor:?}: {sql:?}");
    }
}

fn only(sql: &str, flavor: Flavor) -> Statement {
    let mut statements = split(sql, flavor);
    assert_eq!(statements.len(), 1, "{flavor:?}: {sql:?} is one statement");
    statements.remove(0)
}

const EVERY_FLAVOR: &Splits = &[
    ("", &[]),
    ("   \n\t  ", &[]),
    (";", &[]),
    (";;; ;\n;", &[]),
    ("-- only a comment", &[]),
    ("/* only */ -- comments\n/* here */", &[]),
    ("-- a\n;\n/* b */;", &[]),
    ("select 1", &["select 1"]),
    ("select 1;", &["select 1"]),
    ("  select 1 ;  select 2  ", &["select 1", "select 2"]),
    ("select 1;;select 2;", &["select 1", "select 2"]),
    ("select 1;\r\nselect 2;\r\n", &["select 1", "select 2"]),
    (
        "select 1 -- c;\r\n, 2;\r\nselect 3",
        &["select 1 -- c;\r\n, 2", "select 3"],
    ),
    ("select 'a;b'; select 2", &["select 'a;b'", "select 2"]),
    ("select 'it''s; fine'; select 2", &["select 'it''s; fine'", "select 2"]),
    (
        "select ''; select ''''; select 3",
        &["select ''", "select ''''", "select 3"],
    ),
    ("select \"a;b\"; select 2", &["select \"a;b\"", "select 2"]),
    ("select \"a\"\";b\"; select 2", &["select \"a\"\";b\"", "select 2"]),
    ("select 1 -- a; b\n; select 2", &["select 1", "select 2"]),
    ("select 1; -- trailing; note", &["select 1"]),
    ("-- leading; note\nselect 1; select 2", &["select 1", "select 2"]),
    ("select /* a; b */ 1; select 2", &["select /* a; b */ 1", "select 2"]),
    ("/* a; b */ select 1 /* c; d */; select 2", &["select 1", "select 2"]),
    ("select 1 /* multi\nline; */;\nselect 2", &["select 1", "select 2"]),
    (
        "select '--'; select '/*'; select 3",
        &["select '--'", "select '/*'", "select 3"],
    ),
    (
        "select 1 - -1; select 2 / 3 * 4",
        &["select 1 - -1", "select 2 / 3 * 4"],
    ),
    (
        "select 'é;ü'; select '日本; 語' as \"名;前\"",
        &["select 'é;ü'", "select '日本; 語' as \"名;前\""],
    ),
    ("select 😀; select ñandú", &["select 😀", "select ñandú"]),
    (
        "insert into t values (1; select 2",
        &["insert into t values (1", "select 2"],
    ),
    (
        "begin; update t set a = 1; commit",
        &["begin", "update t set a = 1", "commit"],
    ),
    (
        "create table t (\"begin\" int, \"end\" int); select 1",
        &["create table t (\"begin\" int, \"end\" int)", "select 1"],
    ),
    (
        "create view v as select case when a then 1 end from t; select 1",
        &["create view v as select case when a then 1 end from t", "select 1"],
    ),
    (
        "create table event (id int, begin datetime); select 1; select 2",
        &["create table event (id int, begin datetime)", "select 1", "select 2"],
    ),
    (
        "create table function (begin int, end int); select 1",
        &["create table function (begin int, end int)", "select 1"],
    ),
    (
        "create table trigger (event int, procedure int); begin; select 1",
        &["create table trigger (event int, procedure int)", "begin", "select 1"],
    ),
    (
        "create table procedure as select begin, end from event; select 1",
        &["create table procedure as select begin, end from event", "select 1"],
    ),
    (
        "create temporary table begin (trigger int); select 1",
        &["create temporary table begin (trigger int)", "select 1"],
    ),
    (
        "create table end (function int); select 1",
        &["create table end (function int)", "select 1"],
    ),
    (
        "create index begin on event (begin, end); select 1",
        &["create index begin on event (begin, end)", "select 1"],
    ),
    (
        "create view event as select begin from trigger; select 1",
        &["create view event as select begin from trigger", "select 1"],
    ),
    (
        "create or replace view function as select begin, end from procedure; select 1",
        &[
            "create or replace view function as select begin, end from procedure",
            "select 1",
        ],
    ),
    (
        "alter table event add column begin int; select 1",
        &["alter table event add column begin int", "select 1"],
    ),
    (
        "select case when a then 1 else 2 end; select 2",
        &["select case when a then 1 else 2 end", "select 2"],
    ),
];

#[test]
fn every_flavor_splits_on_terminators_outside_strings_and_comments() {
    for flavor in FLAVORS {
        assert_splits(flavor, EVERY_FLAVOR);
    }
}

#[test]
fn the_first_keyword_skips_leading_comments_and_parentheses() {
    let cases: &[(&str, Option<&str>)] = &[
        ("select 1", Some("select")),
        ("  SeLeCt 1", Some("SeLeCt")),
        ("-- c\n/* d */ with t as (select 1) select * from t", Some("with")),
        ("((select 1) union (select 2))", Some("select")),
        ("( /* c */ ( -- d\n values (1)))", Some("values")),
        ("update t set a = 1", Some("update")),
        ("'text' is not a keyword", None),
        ("1 + 1", None),
        ("(1)", None),
        ("* from t", None),
        ("\"select\" 1", None),
    ];
    for flavor in FLAVORS {
        for (sql, expected) in cases {
            let statement = only(sql, flavor);
            assert_eq!(statement.first_keyword(sql), *expected, "{flavor:?}: {sql:?}");
        }
    }
}

#[test]
fn the_keyword_belongs_to_its_own_statement() {
    let sql = "select 1; -- note\n (insert into t values (1)); 'x'; drop table t";
    let keywords: Vec<_> = split(sql, Flavor::Generic)
        .iter()
        .map(|statement| statement.first_keyword(sql))
        .collect();
    assert_eq!(keywords, [Some("select"), Some("insert"), None, Some("drop")]);
}
