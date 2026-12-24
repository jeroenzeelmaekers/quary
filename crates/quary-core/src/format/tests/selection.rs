use super::FORMAT;
use crate::format::{Rewrite, caret_after, rewrite};
use crate::split::Flavor;

fn selected(sql: &str, part: &str, how: Rewrite) -> Option<String> {
    let start = sql.find(part).unwrap();
    rewrite(sql, Flavor::Postgres, start..start + part.len(), how)
}

#[test]
fn only_the_selected_statements_change() {
    let sql = "select a,b from t;\nselect c,d from u;\nselect 1";
    assert_eq!(
        selected(sql, "select c,d from u;", FORMAT).as_deref(),
        Some("SELECT\n  c,\n  d\nFROM u;")
    );
}

#[test]
fn a_selected_subquery_keeps_the_indent_of_its_line() {
    let sql = "select *\nfrom (\n    select a from t\n)";
    assert_eq!(
        selected(sql, "select a from t", FORMAT).as_deref(),
        Some("SELECT a\n    FROM t")
    );
}

#[test]
fn a_selection_inside_a_string_or_a_comment_changes_nothing() {
    let sql = "select 'a,b  from t' /* c,d  from u */ from t";
    assert_eq!(selected(sql, "a,b  from t", FORMAT), None);
    assert_eq!(selected(sql, "c,d  from u", FORMAT), None);
}

#[test]
fn an_empty_or_misplaced_selection_changes_nothing() {
    let sql = "select 'é',b";
    assert_eq!(rewrite(sql, Flavor::Postgres, 3..3, FORMAT), None);
    assert_eq!(rewrite(sql, Flavor::Postgres, 9..12, FORMAT), None);
    assert_eq!(rewrite(sql, Flavor::Postgres, 0..99, FORMAT), None);
    assert_eq!(rewrite("", Flavor::Postgres, 0..0, FORMAT), None);
}

#[test]
fn the_caret_stays_at_its_character() {
    let before = "select a,b from t";
    let after = "SELECT\n  a,\n  b\nFROM t";
    let moved = |at| &after[caret_after(before, after, at)..];
    assert_eq!(moved(0), after);
    assert_eq!(moved(7), "a,\n  b\nFROM t");
    assert_eq!(moved(9), "\n  b\nFROM t");
    assert_eq!(moved(11), "FROM t");
    assert_eq!(moved(before.len()), "");
    assert_eq!(caret_after("", "", 4), 0);
}
