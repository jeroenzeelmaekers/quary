use super::FLAVORS;
use super::property::Generator;
use crate::split::{Flavor, TokenKind, tokens};

fn kinds(sql: &str, flavor: Flavor) -> Vec<(TokenKind, &str)> {
    tokens(sql, flavor).map(|token| (token.kind, token.text(sql))).collect()
}

#[test]
fn a_statement_reads_as_words_names_values_and_symbols() {
    use TokenKind::*;
    assert_eq!(
        kinds(
            "select \"a b\", 1.5 /* c */ from t where x = 'it''s' -- d",
            Flavor::Postgres
        ),
        [
            (Word, "select"),
            (QuotedIdentifier, "\"a b\""),
            (Symbol, ","),
            (Number, "1"),
            (Symbol, "."),
            (Number, "5"),
            (Comment, "/* c */"),
            (Word, "from"),
            (Word, "t"),
            (Word, "where"),
            (Word, "x"),
            (Symbol, "="),
            (String, "'it''s'"),
            (Comment, "-- d"),
        ]
    );
}

#[test]
fn a_string_that_goes_on_after_a_line_end_keeps_its_escapes() {
    use TokenKind::*;
    let sql = "select E'a' -- b\n'x\\'y' as p, 'z' as q -- it's";
    let first = [(Word, "select"), (String, "E'a'"), (Comment, "-- b")];
    let postgres = kinds(sql, Flavor::Postgres);
    assert_eq!(postgres[..3], first);
    assert_eq!(
        postgres[3..],
        [
            (String, "'x\\'y'"),
            (Word, "as"),
            (Word, "p"),
            (Symbol, ","),
            (String, "'z'"),
            (Word, "as"),
            (Word, "q"),
            (Comment, "-- it's"),
        ]
    );
}

#[test]
fn a_lone_carriage_return_ends_a_line_comment_in_postgres_only() {
    use TokenKind::*;
    let sql = "1 -- a\r+ 2";
    let postgres = [(Number, "1"), (Comment, "-- a"), (Symbol, "+"), (Number, "2")];
    assert_eq!(kinds(sql, Flavor::Postgres), postgres);
    assert_eq!(kinds(sql, Flavor::Sqlite), [(Number, "1"), (Comment, "-- a\r+ 2")]);
}

#[test]
fn placeholders_are_told_from_casts_assignments_and_quoted_text() {
    use TokenKind::*;
    let sql = "select $1::int, :name, $2, ':no', $$ $3 :no $$, E'\\':no' -- :no";
    assert_eq!(
        kinds(sql, Flavor::Postgres),
        [
            (Word, "select"),
            (Parameter, "$1"),
            (Symbol, "::"),
            (Word, "int"),
            (Symbol, ","),
            (Symbol, ":"),
            (Word, "name"),
            (Symbol, ","),
            (Parameter, "$2"),
            (Symbol, ","),
            (String, "':no'"),
            (Symbol, ","),
            (String, "$$ $3 :no $$"),
            (Symbol, ","),
            (String, "E'\\':no'"),
            (Comment, "-- :no"),
        ]
    );
    assert_eq!(
        kinds("set @a := :b", Flavor::MySql),
        [
            (Word, "set"),
            (Symbol, "@"),
            (Word, "a"),
            (Symbol, ":="),
            (Symbol, ":"),
            (Word, "b"),
        ]
    );
}

#[test]
fn quoting_and_comments_follow_the_flavor() {
    let kind = |sql, flavor| tokens(sql, flavor).next().map(|token| token.kind);
    assert_eq!(kind("`a`", Flavor::MySql), Some(TokenKind::QuotedIdentifier));
    assert_eq!(kind("`a`", Flavor::Postgres), Some(TokenKind::Symbol));
    assert_eq!(kind("[a]", Flavor::Sqlite), Some(TokenKind::QuotedIdentifier));
    assert_eq!(kind("[a]", Flavor::Postgres), Some(TokenKind::Symbol));
    assert_eq!(kind("# a", Flavor::MySql), Some(TokenKind::Comment));
    assert_eq!(kind("# a", Flavor::Postgres), Some(TokenKind::Symbol));
    assert_eq!(kind("/*!1 a */", Flavor::MySql), Some(TokenKind::ExecutableComment));
    assert_eq!(kind("/*!1 a */", Flavor::Postgres), Some(TokenKind::Comment));
    assert_eq!(kind("  \n", Flavor::Postgres), None);
}

#[test]
fn an_open_string_or_comment_is_told_from_a_closed_one() {
    let closed = |sql| tokens(sql, Flavor::Postgres).last().map(|token| token.closed);
    assert_eq!(closed("select 'a'"), Some(true));
    assert_eq!(closed("select 'a"), Some(false));
    assert_eq!(closed("select $a$ b"), Some(false));
    assert_eq!(closed("select 1 /* a"), Some(false));
    assert_eq!(closed("select 1 -- a"), Some(true));
}

#[test]
fn tokens_of_any_text_are_ordered_and_leave_out_only_whitespace() {
    let mut generator = Generator(0x5851_f42d_4c95_7f2d);
    for _ in 0..2_000 {
        let sql = generator.script();
        for flavor in FLAVORS {
            let mut end = 0;
            for token in tokens(&sql, flavor) {
                let gap = sql.get(end..token.range.start);
                assert!(
                    gap.is_some_and(|gap| gap.bytes().all(|byte| byte.is_ascii_whitespace())),
                    "{flavor:?}: {sql:?} {token:?}"
                );
                assert!(!token.text(&sql).is_empty(), "{flavor:?}: {sql:?} {token:?}");
                end = token.range.end;
            }
            assert!(
                sql[end..].bytes().all(|byte| byte.is_ascii_whitespace()),
                "{flavor:?}: {sql:?}"
            );
        }
    }
}
