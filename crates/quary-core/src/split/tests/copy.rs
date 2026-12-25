use super::texts;
use crate::split::{Flavor, RunScope, Statement, index_at, run_range, split};

fn copied<'a>(statement: &Statement, sql: &'a str) -> Option<&'a str> {
    statement.copy_data.clone().and_then(|data| sql.get(data))
}

#[test]
fn the_rows_after_a_copy_belong_to_it_and_are_not_sql() {
    let sql = "COPY public.t (id, note) FROM stdin;\n1\tit's; fine\n2\t$$ \\\\. /* \\N\n\\.\n\nSELECT 1;\n";
    let statements = split(sql, Flavor::Postgres);
    assert_eq!(
        texts(sql, Flavor::Postgres),
        ["COPY public.t (id, note) FROM stdin", "SELECT 1"]
    );
    assert_eq!(copied(&statements[0], sql), Some("1\tit's; fine\n2\t$$ \\\\. /* \\N\n"));
    assert_eq!(statements[1].copy_data, None);
    assert!(statements.iter().all(|statement| !statement.unterminated));
}

#[test]
fn copied_rows_end_at_a_line_of_their_own_or_with_the_script() {
    let cases = [
        ("copy t from stdin;\r\n1\r\n\\.\r\nselect 1", "1\r\n", 2),
        ("copy t from stdin; \t\n1\n\\.\nselect 1", "1\n", 2),
        ("copy t from stdin; -- rows; follow\n1\n\\.\nselect 1", "1\n", 2),
        ("copy t from stdin; /* rows; */ /**/ -- a\n1\n\\.\nselect 1", "1\n", 2),
        ("copy t from stdin;\n\\.\nselect 1", "", 2),
        (
            "copy t from stdin;\n1\\.\n \\.\n\\.x\n\\.\nselect 1",
            "1\\.\n \\.\n\\.x\n",
            2,
        ),
        (
            "copy t from stdin with (format csv);\n1,\"a;\"\n\\.\nselect 1",
            "1,\"a;\"\n",
            2,
        ),
        ("COPY t FROM STDIN;\n1\n2", "1\n2", 1),
        ("copy t from stdin;\n1\n\\.", "1\n", 1),
        ("copy t from stdin;", "", 1),
        ("copy t from stdin", "", 1),
        ("copy t from stdout;\n1\n\\.\nselect 1", "1\n", 2),
        ("copy t from stdin; select 1;\nselect 2", "", 3),
    ];
    for (sql, rows, count) in cases {
        let statements = split(sql, Flavor::Postgres);
        assert_eq!(statements.len(), count, "{sql:?}");
        assert_eq!(copied(&statements[0], sql), Some(rows), "{sql:?}");
    }
}

#[test]
fn only_a_postgres_copy_from_stdin_takes_rows() {
    for sql in [
        "copy t from '/tmp/rows';\nselect 1;",
        "copy t to stdout;\nselect 1;",
        "copy stdin from 'x';\nselect 1;",
        "copy (select a from stdin) to stdout;\nselect 1;",
        "select a from stdin;\nselect 1;",
    ] {
        let statements = split(sql, Flavor::Postgres);
        assert_eq!(statements.len(), 2, "{sql:?}");
        assert_eq!(statements[0].copy_data, None, "{sql:?}");
    }
    for flavor in [Flavor::Generic, Flavor::MySql, Flavor::Sqlite] {
        let statements = split("copy t from stdin;\nselect 1;", flavor);
        assert_eq!(statements.len(), 2, "{flavor:?}");
        assert_eq!(statements[0].copy_data, None, "{flavor:?}");
    }
}

#[test]
fn a_cursor_among_the_rows_belongs_to_their_copy() {
    let sql = "copy t from stdin;\n1\n2\n\\.\nselect 1";
    let statements = split(sql, Flavor::Postgres);
    assert_eq!(index_at(&statements, sql, 21), Some(0));
    assert_eq!(index_at(&statements, sql, sql.len()), Some(1));
}

#[test]
fn running_a_copy_takes_its_rows_along() {
    let sql = "select 1;\ncopy t from stdin;\n1\n\\.\n";
    let rows = "copy t from stdin;\n1\n";
    let run = |scope, at| run_range(sql, Flavor::Postgres, scope, at..at).and_then(|range| sql.get(range));
    assert_eq!(run(RunScope::Current, 12), Some(rows));
    assert_eq!(run(RunScope::All, 0), Some("select 1;\ncopy t from stdin;\n1\n"));
    assert_eq!(copied(&split(rows, Flavor::Postgres)[0], rows), Some("1\n"));
}
