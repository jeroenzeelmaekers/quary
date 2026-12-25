use crate::split::{Flavor, StatementFinder, TYPING_BUDGET};

fn around(marked: &str, flavor: Flavor) -> Option<String> {
    let caret = marked.find('|').expect("the caret is marked");
    let sql = marked.replacen('|', "", 1);
    let range = StatementFinder::default().around(&sql, flavor, caret, TYPING_BUDGET)?;
    Some(sql[range].to_owned())
}

#[test]
fn the_text_around_the_caret_ends_at_the_terminators_beside_it() {
    let cases: &[(&str, Option<&str>)] = &[
        ("|", Some("")),
        ("sel|", Some("sel")),
        ("select 1;|", Some("")),
        ("select 1;  |  ", Some("    ")),
        ("select 1|; select 2", Some("select 1;")),
        ("select 1; sel|ect 2; select 3", Some(" select 2;")),
        ("select 1; select 2 |", Some(" select 2 ")),
        ("select 1; -- note |\n", Some(" -- note \n")),
        ("select ';'; select 'é' |from t; x", Some(" select 'é' from t;")),
        ("select $$ a; b $$, | c; x", Some("select $$ a; b $$,  c;")),
        ("copy t from stdin;\n1;\t|2\n\\.\nselect 1", None),
        ("copy t from stdin;\n1;\t2\n\\.\nselect |1", Some("select 1")),
        ("copy t from stdin;\n1;\t2|", None),
    ];
    for (marked, expected) in cases {
        assert_eq!(around(marked, Flavor::Postgres).as_deref(), *expected, "{marked:?}");
    }
}

#[test]
fn a_kept_place_never_changes_what_is_found() {
    let block = "insert into t values ('a;é', 2);\ncopy t from stdin;\n1;2\n\\.\nselect $$;$$ from orders;\n";
    let mut sql = block.repeat(512 * 1024 / block.len());
    let mut finder = StatementFinder::default();
    let edits: [(usize, &str); 9] = [
        (sql.len(), "select 1"),
        (300_000, ";"),
        (300_001, " 'open"),
        (300_002, "$$"),
        (0, "select 2;"),
        (70_000, "copy t from stdin;\n"),
        (70_000, "\n"),
        (400_000, "'"),
        (140_000, "/*"),
    ];
    for (at, text) in edits {
        let at = (at..=sql.len())
            .find(|&at| sql.is_char_boundary(at))
            .expect("the end is one");
        sql.insert_str(at, text);
        for caret in [at + text.len(), sql.len(), 65_536, 310_000] {
            let caret = (caret..=sql.len())
                .find(|&caret| sql.is_char_boundary(caret))
                .expect("the end is one");
            let kept = finder.around(&sql, Flavor::Postgres, caret, usize::MAX);
            let fresh = StatementFinder::default().around(&sql, Flavor::Postgres, caret, usize::MAX);
            assert_eq!(kept, fresh, "{text:?} at {at}, caret {caret}");
        }
    }
}

#[test]
fn a_caret_far_into_a_script_is_reached_over_several_calls() {
    let sql = "select 1 from orders;\n".repeat(3 * TYPING_BUDGET / 22);
    let mut finder = StatementFinder::default();
    let calls = (1..=6).find(|_| {
        let is_found = finder
            .around(&sql, Flavor::Postgres, sql.len(), TYPING_BUDGET)
            .is_some();
        assert_eq!(finder.ran_short(), !is_found);
        is_found
    });
    assert!(calls.is_some_and(|calls| calls > 1), "{calls:?}");
}

#[test]
fn a_statement_too_long_to_read_for_each_key_is_left_alone() {
    let sql = format!("select {} 1", "'some text', ".repeat(50_000));
    let mut finder = StatementFinder::default();
    assert_eq!(finder.around(&sql, Flavor::Postgres, sql.len(), usize::MAX), None);
    assert!(!finder.ran_short(), "reading more does not help");
    assert!(finder.around(&sql, Flavor::Postgres, 7, usize::MAX).is_some());
}
