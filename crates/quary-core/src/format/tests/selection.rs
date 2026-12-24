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
    for how in [FORMAT, Rewrite::UppercaseKeywords, Rewrite::Minify] {
        assert_eq!(selected("select 1 /* a b  c from */ from t", "b  c from", how), None);
        assert_eq!(selected("select 1; /* a b  c from */ select 2", "b  c from", how), None);
        assert_eq!(selected("select 1 -- a b\nfrom  t", "b\nfrom  t", how), None);
        assert_eq!(selected("select a from myfrom  t", "from  t", how), None);
    }
}

#[test]
fn minifying_from_the_line_end_after_a_comment_changes_nothing() {
    let sql = "select 1 -- t\n;\n";
    assert_eq!(selected(sql, "\n;\n", Rewrite::Minify), None);
    assert_eq!(selected("select 1 -- t\n+  2", "\n+  2", Rewrite::Minify), None);
    assert_eq!(
        selected("select 1 -- t\n+  2", "+  2", Rewrite::Minify).as_deref(),
        Some("+ 2")
    );
}

#[test]
fn a_selection_that_ends_inside_a_word_leaves_that_word() {
    assert_eq!(
        selected("select a  from customers", "select a  from cust", FORMAT).as_deref(),
        Some("SELECT a\nFROM cust")
    );
}

#[test]
fn a_name_that_starts_a_selection_stays_a_name() {
    let cases = [
        (
            "select * from comment c where c.id=1",
            "comment c where c.id=1",
            "comment c WHERE c.id=1",
        ),
        (
            "select * from shop.order o where o.id=1",
            "order o where o.id=1",
            "order o WHERE o.id=1",
        ),
        ("select :from from t", "from from t", "from FROM t"),
        ("select a end from t", "end from t", "end FROM t"),
    ];
    for (sql, part, expected) in cases {
        let start = sql.find(part).unwrap();
        let new = rewrite(
            sql,
            Flavor::MySql,
            start..start + part.len(),
            Rewrite::UppercaseKeywords,
        );
        assert_eq!(new.as_deref(), Some(expected), "{sql:?}");
    }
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
    let moved = |at| &after[caret_after(before, after, Flavor::Postgres, at)..];
    assert_eq!(moved(0), after);
    assert_eq!(moved(7), "a,\n  b\nFROM t");
    assert_eq!(moved(9), "\n  b\nFROM t");
    assert_eq!(moved(11), "FROM t");
    assert_eq!(moved(before.len()), "");
    assert_eq!(caret_after("", "", Flavor::Postgres, 4), 0);
}

#[test]
fn the_caret_stays_at_its_character_past_comments_that_change() {
    let before = "select a, -- first\n b, -- second\n c -- third\nfrom t where x = 1";
    let after = rewrite(before, Flavor::Postgres, 0..before.len(), Rewrite::Minify).unwrap();
    let moved = |part: &str| {
        let at = before.find(part).unwrap();
        &after[caret_after(before, &after, Flavor::Postgres, at)..]
    };
    assert_eq!(moved("where"), "where x = 1");
    assert_eq!(moved("re x"), "re x = 1");
    assert_eq!(moved("from"), "from t where x = 1");
    assert_eq!(moved("-- second"), "/* second */ c /* third */ from t where x = 1");
}
