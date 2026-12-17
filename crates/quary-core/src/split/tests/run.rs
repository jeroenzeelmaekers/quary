use crate::split::{Flavor, RunScope, run_range};

/// The text a run of `scope` sends from `marked`, where one `|` is the caret and two enclose the
/// selection.
fn ran(marked: &str, flavor: Flavor, scope: RunScope) -> Option<String> {
    let marks: Vec<usize> = marked.match_indices('|').map(|(at, _)| at).collect();
    let selection = match marks[..] {
        [caret] => caret..caret,
        [from, to] => from..to - 1,
        _ => marked.len()..marked.len(),
    };
    let sql = marked.replace('|', "");
    run_range(&sql, flavor, scope, selection).map(|range| sql[range].to_owned())
}

fn current(marked: &str) -> Option<String> {
    ran(marked, Flavor::Postgres, RunScope::Current)
}

#[test]
fn the_current_statement_is_the_one_under_the_caret() {
    let script = "SELECT 1;\nSELECT 2;\nSELECT 3;";
    for (at, expected) in [(0, "SELECT 1"), (12, "SELECT 2"), (script.len(), "SELECT 3")] {
        let marked = format!("{}|{}", &script[..at], &script[at..]);
        assert_eq!(current(&marked).as_deref(), Some(expected), "{marked:?}");
    }
}

#[test]
fn the_caret_finds_its_statement_through_tricky_sql() {
    let cases: &[(&str, Option<&str>)] = &[
        (
            "select $$a; b$$;\nselect $tag$ ; $$ ; $tag$ |as body;\nselect 3",
            Some("select $tag$ ; $$ ; $tag$ as body"),
        ),
        (
            "create function f() returns int as $$ select 1; sel|ect 2; $$ language sql;\nselect 3",
            Some("create function f() returns int as $$ select 1; select 2; $$ language sql"),
        ),
        ("select 'a;b|'; select 2", Some("select 'a;b'")),
        ("select 'it''s; |fine'; select 2", Some("select 'it''s; fine'")),
        (
            "select \"semi;colon|\" from t; select 2",
            Some("select \"semi;colon\" from t"),
        ),
        ("select 1; -- a; comment|\nselect 2", Some("select 1")),
        ("select 1;\n-- the next; one|\nselect 2", Some("select 2")),
        ("select 1 /* ; */ + |2; select 3", Some("select 1 /* ; */ + 2")),
        ("select 1;  |  select 2", Some("select 1")),
        ("select 1;\n|\nselect 2", Some("select 2")),
        ("select 1;\n\nselect 2;\n\n|", Some("select 2")),
        ("select 1;\nselect 2|", Some("select 2")),
        ("|\n\nselect 1; select 2", Some("select 1")),
        ("select 1; select 'open|", Some("select 'open")),
        ("|", None),
        ("-- only| a comment", None),
    ];
    for (marked, expected) in cases {
        assert_eq!(current(marked).as_deref(), *expected, "{marked:?}");
    }
}

#[test]
fn a_selection_runs_in_place_of_the_statement_under_the_caret() {
    assert_eq!(
        current("select 1; |select 2; select| 3").as_deref(),
        Some("select 2; select")
    );
    assert_eq!(
        current("select 1;|  -- why\n  select 2;  |select 3").as_deref(),
        Some("select 2")
    );
    assert_eq!(current("select 1;|  -- nothing\n  |select 2"), None);
}

#[test]
fn run_all_takes_every_statement_wherever_the_caret_is() {
    assert_eq!(
        ran(
            "-- setup\nselect 1;\nsel|ect 2;\n-- done",
            Flavor::Postgres,
            RunScope::All
        )
        .as_deref(),
        Some("select 1;\nselect 2")
    );
    assert_eq!(ran("|  ", Flavor::Postgres, RunScope::All), None);
}

#[test]
fn run_selection_needs_a_selection() {
    assert_eq!(ran("select 1; sel|ect 2", Flavor::Postgres, RunScope::Selection), None);
    assert_eq!(
        ran("select 1; |select| 2", Flavor::Postgres, RunScope::Selection).as_deref(),
        Some("select")
    );
}

#[test]
fn the_flavor_decides_what_quotes_a_terminator() {
    let marked = "select $$a;| b$$; select 2";
    assert_eq!(current(marked).as_deref(), Some("select $$a; b$$"));
    assert_eq!(
        ran(marked, Flavor::Generic, RunScope::Current).as_deref(),
        Some("select $$a")
    );
}

#[test]
fn a_selection_out_of_bounds_runs_nothing() {
    assert_eq!(
        run_range("select 1", Flavor::Postgres, RunScope::Selection, 4..99),
        None
    );
}
