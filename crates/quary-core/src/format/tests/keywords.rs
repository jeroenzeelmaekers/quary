use super::{assert_format, assert_rewrites, whole};
use crate::format::{KeywordCase, Rewrite};
use crate::split::Flavor;

fn assert_capitals(flavor: Flavor, sql: &str, expected: &str) {
    assert_rewrites(flavor, Rewrite::UppercaseKeywords, sql, expected);
}

#[test]
fn uppercasing_keywords_keeps_every_space() {
    assert_capitals(
        Flavor::Postgres,
        "select  a,b\n\tfrom t -- from here\n where a=1 ;  select 'from'",
        "SELECT  a,b\n\tFROM t -- from here\n WHERE a=1 ;  SELECT 'from'",
    );
}

#[test]
fn a_word_that_names_something_keeps_its_case() {
    let cases = [
        (
            Flavor::Postgres,
            "select a as from, date, name, type, key from t order by date desc",
            "SELECT a AS from, date, name, type, key FROM t ORDER BY date DESC",
        ),
        (
            Flavor::Sqlite,
            "select a desc, b end, t.from, :from from t limit 1",
            "SELECT a desc, b end, t.from, :from FROM t LIMIT 1",
        ),
        (
            Flavor::MySql,
            "select @order, left(a, 1), replace(b, 'x', 'y') from t left join u using (id)",
            "SELECT @order, left(a, 1), replace(b, 'x', 'y') FROM t LEFT JOIN u USING (id)",
        ),
    ];
    for (flavor, sql, expected) in cases {
        assert_capitals(flavor, sql, expected);
    }
}

#[test]
fn the_keyword_case_is_a_choice() {
    let sql = "Select a From t";
    let formatted = |case| whole(sql, Flavor::Postgres, Rewrite::Format(case));
    assert_eq!(formatted(KeywordCase::Upper).as_deref(), Some("SELECT a\nFROM t"));
    assert_eq!(formatted(KeywordCase::Lower).as_deref(), Some("select a\nfrom t"));
    assert_eq!(formatted(KeywordCase::Keep).as_deref(), Some("Select a\nFrom t"));
}

#[test]
fn a_routine_body_keeps_its_lines_and_the_delimiter_its_own() {
    let sql = "delimiter //\ncreate procedure p() begin\n  select a,b from t; update t set a=1;\nend//\ndelimiter ;\n\
               select a,b from t;";
    assert_format(
        Flavor::MySql,
        sql,
        "delimiter //\nCREATE PROCEDURE p() BEGIN\n  SELECT a,b FROM t; UPDATE t SET a=1;\nEND//\ndelimiter ;\n\
         SELECT\n  a,\n  b\nFROM t;",
    );
    assert_rewrites(
        Flavor::MySql,
        Rewrite::Minify,
        sql,
        "delimiter //\ncreate procedure p() begin select a, b from t; update t set a = 1; end//\ndelimiter ;\n\
         select a, b from t;",
    );
}
