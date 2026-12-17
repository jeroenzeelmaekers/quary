use super::FLAVORS;
use crate::split::{Flavor, index_at, split, statement_at};

fn under_cursor(marked: &str, flavor: Flavor) -> Option<String> {
    let offset = marked.find('|').unwrap_or(marked.len());
    let sql = marked.replacen('|', "", 1);
    statement_at(&sql, flavor, offset).map(|statement| statement.text(&sql).to_owned())
}

#[test]
fn the_cursor_picks_the_statement_it_is_in_or_nearest_on_its_line() {
    let cases: &[(&str, Option<&str>)] = &[
        ("|select 1; select 2", Some("select 1")),
        ("sel|ect 1; select 2", Some("select 1")),
        ("select 1|; select 2", Some("select 1")),
        ("select 1;| select 2", Some("select 1")),
        ("select 1; |select 2", Some("select 2")),
        ("select 1; select 2|", Some("select 2")),
        ("select 1;|select 2", Some("select 2")),
        ("select 1;  |  select 2", Some("select 1")),
        ("select 1   |   ; select 2", Some("select 1")),
        ("select 1; -- no|te\nselect 2", Some("select 1")),
        ("select 1;\n|\nselect 2", Some("select 2")),
        ("select 1;\n-- about the ne|xt\nselect 2", Some("select 2")),
        ("select 1;\r\n|  select 2", Some("select 2")),
        ("  |\n\n  select 1; select 2", Some("select 1")),
        ("/* hea|der */ select 1; select 2", Some("select 1")),
        ("select 1; select 2;|", Some("select 2")),
        ("select 1; select 2;\n\n\n|", Some("select 2")),
        ("select 1; select 2; -- done|", Some("select 2")),
        ("select 'a;|b'; select 2", Some("select 'a;|b'")),
        (
            "select 1 /* in|side */ + 2; select 3",
            Some("select 1 /* inside */ + 2"),
        ),
        ("select 1; select 'open|", Some("select 'open")),
        ("select 1;;;|;; select 2", Some("select 1")),
        ("|", None),
        ("  -- nothing| here\n ;; ", None),
    ];
    for flavor in FLAVORS {
        for (marked, expected) in cases {
            let expected = expected.map(|text| text.replacen('|', "", 1));
            assert_eq!(under_cursor(marked, flavor), expected, "{flavor:?}: {marked:?}");
        }
    }
}

#[test]
fn the_cursor_respects_the_flavor() {
    let marked = "create trigger t after insert on x begin select 1; sel|ect 2; end; select 3";
    assert_eq!(
        under_cursor(marked, Flavor::Sqlite).as_deref(),
        Some("create trigger t after insert on x begin select 1; select 2; end")
    );
    assert_eq!(under_cursor(marked, Flavor::Postgres).as_deref(), Some("select 2"));
    let marked = "delimiter //\nselect 1; sel|ect 2//\nselect 3//";
    assert_eq!(
        under_cursor(marked, Flavor::MySql).as_deref(),
        Some("select 1; select 2")
    );
}

#[test]
fn an_offset_past_the_end_or_inside_a_character_is_answered() {
    let sql = "select 'é'; select '日本'";
    let statements = split(sql, Flavor::Generic);
    assert_eq!(index_at(&statements, sql, usize::MAX), Some(1));
    for offset in 0..sql.len() + 4 {
        let index = index_at(&statements, sql, offset);
        assert_eq!(index, Some(usize::from(offset > 12)), "offset {offset}");
        assert_eq!(
            statement_at(sql, Flavor::Generic, offset).as_ref(),
            statements.get(usize::from(offset > 12))
        );
    }
    assert_eq!(index_at(&[], sql, 3), None);
}
