use crate::format::piece::{pieces, reads_the_same};
use crate::format::says_the_same;
use crate::split::{Flavor, Syntax, split};

fn reads(before: &str, after: &str, minified: bool) -> bool {
    let syntax = Syntax::from(Flavor::Postgres);
    reads_the_same(&pieces(before, syntax), after, syntax, minified)
}

#[test]
fn spacing_and_the_case_of_words_do_not_change_what_a_statement_reads_as() {
    assert!(reads("select a,b from t", "SELECT a,\n  b\nFROM t", false));
    assert!(reads("select 'a'\n'b'", "select 'a'\n\n  'b'", false));
    assert!(reads("select 1 -- c\n+ 2", "select 1 /* c */ + 2", true));
}

#[test]
fn a_change_the_server_would_see_is_refused() {
    let changes = [
        ("select a", "select b"),
        ("select \"a\"", "select \"A\""),
        ("select 'a'", "select 'A'"),
        ("select a, b", "select a"),
        ("select x 'ff'", "select x'ff'"),
        ("select x'ff'", "select x 'ff'"),
        ("select - -1", "select --1"),
        ("select a - > b", "select a -> b"),
        ("select 'a'\n'b'", "select 'a' 'b'"),
        ("select 'a' 'b'", "select 'a'\n'b'"),
        ("select 'a' -- c\n'b'", "select 'a' /* c */\n'b'"),
        ("select E'a'\n'x\\'y  z'", "select E'a'\n'x\\'y z'"),
    ];
    for (before, after) in changes {
        assert!(!reads(before, after, false), "{before:?} became {after:?}");
        assert!(!reads(before, after, true), "{before:?} became {after:?}, minified");
    }
}

#[test]
fn a_comment_that_is_lost_or_changed_is_refused() {
    for minified in [false, true] {
        assert!(!reads("select /* c */ 1", "select 1", minified));
        assert!(!reads("select /* c */ 1", "select /* d */ 1", minified));
        assert!(!reads("select 1 -- c\n+ 2", "select 1 /* d */ + 2", minified));
    }
    assert!(!reads("select 1 -- c\n+ 2", "select 1 /* c */ + 2", false));
}

fn says(before: &str, texts: &[Option<&str>], after: &str) -> bool {
    let syntax = Syntax::from(Flavor::Postgres);
    let texts: Vec<Option<String>> = texts.iter().map(|text| text.map(str::to_owned)).collect();
    says_the_same(before, &split(before, syntax), &texts, after, syntax)
}

#[test]
fn a_script_keeps_its_statements_and_its_copied_rows() {
    let sql = "select 1; select 2";
    assert!(says(sql, &[None, None], "select 1;\nselect 2"));
    assert!(says(sql, &[None, Some("SELECT 2")], "select 1; SELECT 2"));
    assert!(!says(sql, &[None, None], "select 1; SELECT 2"));
    assert!(!says(sql, &[None, None], "select 1 select 2"));
    assert!(!says(sql, &[None, None], "select 1; select 2; select 3"));
    let copy = "copy t from stdin;\n1\n\\.\n";
    assert!(says(copy, &[None], copy));
    assert!(!says(copy, &[None], "copy t from stdin;\n2\n\\.\n"));
}
