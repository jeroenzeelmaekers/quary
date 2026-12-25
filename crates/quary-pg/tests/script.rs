//! Scripts run one statement at a time against a real server: their result sets, row counts,
//! notices, failures and where the server points in them. Ignored by default and skipped when the
//! fixture server is absent: `docker compose up -d --wait &&
//! cargo test -p quary-pg -- --ignored`.

use std::ops::Range;

use quary_core::driver::{Event, Finish, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::script::{Cut, OnError, Script, run_script, script_error_offset};
use quary_core::split::{Flavor, RunScope, split};

/// What one statement of a script sent back.
#[derive(Debug, Default)]
struct Ran {
    rows: usize,
    finish: Option<Finish>,
    notices: Vec<String>,
    failure: Option<DbError>,
    transaction: Option<Transaction>,
}

fn statements(sql: &str) -> Vec<Range<usize>> {
    split(sql, Flavor::Postgres).into_iter().map(|s| s.range).collect()
}

fn run(session: &mut dyn Session, sql: &str, on_error: OnError, options: &RunOptions) -> Vec<Ran> {
    let mut ran: Vec<Ran> = Vec::new();
    let Some(cut) = Cut::new(sql, Flavor::Postgres, RunScope::All, 0..0) else {
        panic!("there is no statement in {sql:?}");
    };
    let ranges: Vec<_> = cut.statements().iter().map(|s| s.range.clone()).collect();
    let script = Script {
        sql: cut.sql(),
        statements: &ranges,
        cut: Some(&cut),
    };
    let result = run_script(session, &script, options, on_error, &|| false, &mut |event| {
        if let Event::Statement(_) = event {
            ran.push(Ran::default());
            return;
        }
        let Some(last) = ran.last_mut() else { return };
        match event {
            Event::Rows(rows) => last.rows += rows.len(),
            Event::Finished(finish) => last.finish = Some(finish),
            Event::Notice(notice) => last.notices.push(notice),
            Event::Failed(err) => last.failure = Some(err),
            Event::Transaction(transaction) => last.transaction = Some(transaction),
            Event::Begin(_) | Event::Statement(_) | Event::Recut { .. } => {}
        }
    });
    if let Err(err) = result {
        panic!("the connection was lost: {err}");
    }
    ran
}

const MIXED: &str = "CREATE TEMPORARY TABLE quary_script (id int PRIMARY KEY, label text);\n\
INSERT INTO quary_script VALUES (1, 'één'), (2, 'twee'), (3, 'drie');\n\
SELECT id, label FROM quary_script ORDER BY id;\n\
UPDATE quary_script SET label = upper(label) WHERE id >= 2;\n\
DO $$ BEGIN RAISE NOTICE 'checked %', 3; RAISE WARNING 'careful'; END $$;\n\
SELECT label FROM quary_script WHERE id = 1;\n\
SELECT 'ü', nope FROM quary_script;\n\
SELECT count(*) FROM quary_script;";

fn mixed_script_runs_statement_by_statement(session: &mut dyn Session) {
    let ran = run(session, MIXED, OnError::Stop, &RunOptions::default());
    assert_eq!(ran.len(), 7, "the script stops at the failure: {ran:?}");
    assert!(matches!(ran[0].finish, Some(Finish::Changed(0, _))));
    assert!(matches!(ran[1].finish, Some(Finish::Changed(3, _))));
    assert_eq!(ran[2].rows, 3);
    assert!(matches!(ran[2].finish, Some(Finish::Done(_))));
    assert!(matches!(ran[3].finish, Some(Finish::Changed(2, _))));
    assert_eq!(ran[4].notices, ["NOTICE: checked 3", "WARNING: careful"]);
    assert_eq!(ran[5].rows, 1);
    let Some(failure) = ran[6].failure.as_ref() else {
        panic!("the last statement fails: {ran:?}");
    };
    assert_eq!(failure.sqlstate.as_deref(), Some("42703"));
    let failing = statements(MIXED)[6].clone();
    let Some(at) = script_error_offset(MIXED, failing, failure) else {
        panic!("the server gives a position: {failure:?}");
    };
    assert!(MIXED[at..].starts_with("nope FROM"), "{}", &MIXED[at..]);

    let ran = run(session, MIXED, OnError::Continue, &RunOptions::default());
    assert_eq!(ran.len(), 8);
    assert!(ran[0].failure.is_some(), "the table already exists");
    assert!(ran[6].failure.is_some());
    assert_eq!(ran[7].rows, 1);
    assert!(ran[7].failure.is_none());
}

fn a_query_inside_a_script_transaction_leaves_it_to_the_script(session: &mut dyn Session) {
    let script = "BEGIN;\n\
CREATE TEMPORARY TABLE quary_rollback (id int);\n\
INSERT INTO quary_rollback SELECT generate_series(1, 5);\n\
SELECT * FROM quary_rollback;\n\
ROLLBACK;\n\
SELECT count(*) FROM pg_class WHERE relname = 'quary_rollback';";
    let options = RunOptions {
        row_cap: Some(2),
        ..RunOptions::default()
    };
    let ran = run(session, script, OnError::Stop, &options);
    assert!(ran.iter().all(|r| r.failure.is_none()), "{ran:?}");
    assert_eq!(ran[3].rows, 2);
    assert!(matches!(ran[3].finish, Some(Finish::Capped(_))));
    assert_eq!(ran[5].rows, 1);
    let mut gone = None;
    let check = "SELECT count(*) FROM pg_class WHERE relname = 'quary_rollback'";
    let result = session.run(check, &RunOptions::default(), &mut |event| {
        if let Event::Rows(rows) = event {
            gone = rows.first().and_then(|row| row[0].clone());
        }
    });
    assert_eq!(result, Ok(()));
    assert_eq!(gone.as_deref(), Some("0"), "the rollback undid the table");
}

fn a_commit_of_a_failed_transaction_reports_the_rollback(session: &mut dyn Session) {
    let script = "BEGIN;\n\
CREATE TEMPORARY TABLE quary_failed (id int);\n\
SELECT nope;\n\
COMMIT;\n\
SELECT count(*) FROM pg_class WHERE relname = 'quary_failed';\n\
BEGIN;\n\
SELECT 1;";
    let ran = run(session, script, OnError::Continue, &RunOptions::default());
    let states: Vec<_> = ran.iter().map(|r| r.transaction).collect();
    let open = Some(Transaction::Open);
    let idle = Some(Transaction::Idle);
    assert_eq!(
        states,
        [open, open, Some(Transaction::Failed), idle, idle, open, open],
        "{ran:?}"
    );
    assert!(ran[2].failure.is_some());
    assert!(matches!(ran[3].finish, Some(Finish::RolledBack(_))), "{ran:?}");
    assert_eq!(ran[4].rows, 1);
    let ran = run(session, "COMMIT", OnError::Stop, &RunOptions::default());
    assert!(matches!(ran[0].finish, Some(Finish::Changed(0, _))), "{ran:?}");
    assert_eq!(ran[0].transaction, idle);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_mixed_script_reports_each_statement_and_where_it_failed() {
    let Some(mut session) = quary_testkit::pg() else { return };
    mixed_script_runs_statement_by_statement(&mut *session);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_script_is_cut_as_its_session_reads_quotes() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = &mut *session;
    if quary_testkit::pg_string_settings(session).len() == 1 {
        return;
    }
    let options = RunOptions::default();
    for begin in ["", "BEGIN;\n"] {
        let sql = format!(
            r"{begin}SET standard_conforming_strings = off;
SELECT 'a\'; SELECT 1; ' AS one;
SET standard_conforming_strings = on;
SELECT 'C:\'; SELECT 2;"
        );
        let ran = run(session, &sql, OnError::Stop, &options);
        assert!(ran.iter().all(|ran| ran.failure.is_none()), "{ran:?}");
        let rows: usize = ran.iter().map(|ran| ran.rows).sum();
        assert_eq!(rows, 3, "one text, then two queries: {ran:?}");
        run(session, "ROLLBACK", OnError::Stop, &options);
    }

    let stale = r"SELECT 'a\'; SELECT 1; '";
    run(
        session,
        "SET standard_conforming_strings = off",
        OnError::Stop,
        &options,
    );
    let ran = run(session, stale, OnError::Continue, &options);
    let [refused] = ran.as_slice() else {
        panic!("only the first statement is told of: {ran:?}");
    };
    let why = refused
        .failure
        .as_ref()
        .map(|err| err.message.as_str())
        .unwrap_or_default();
    assert!(why.starts_with("Nothing ran"), "{why}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_query_in_a_transaction_the_script_began_does_not_commit_it() {
    let Some(mut session) = quary_testkit::pg() else { return };
    a_query_inside_a_script_transaction_leaves_it_to_the_script(&mut *session);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_commit_the_server_turned_into_a_rollback_says_so() {
    let Some(mut session) = quary_testkit::pg() else { return };
    a_commit_of_a_failed_transaction_reports_the_rollback(&mut *session);
}
