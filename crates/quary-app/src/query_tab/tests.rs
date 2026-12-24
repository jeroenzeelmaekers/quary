use super::*;
use quary_core::driver::Finish;
use quary_core::error::DbError;
use quary_core::format::KeywordCase;
use quary_core::grid::{Column, Row};
use quary_core::type_class::TypeClass;

const TAB: TabId = TabId(4);

fn row(v: &str) -> Row {
    Box::from([Some(Box::from(v))])
}

fn event(event: Event) -> RunUpdate {
    RunUpdate::Event(event)
}

fn statement(index: usize) -> RunUpdate {
    event(Event::Statement(index))
}

fn begin() -> RunUpdate {
    event(Event::Begin(vec![Column::new(0, "a", "text", TypeClass::Text)]))
}

fn rows(v: &str) -> RunUpdate {
    event(Event::Rows(vec![row(v)]))
}

fn finished(finish: Finish) -> RunUpdate {
    event(Event::Finished(finish))
}

fn failed(err: DbError) -> RunUpdate {
    event(Event::Failed(err))
}

fn ended() -> RunUpdate {
    RunUpdate::Ended(Ok(()))
}

fn at(message: &str, position: u32) -> DbError {
    DbError {
        position: Some(position),
        ..DbError::new(message)
    }
}

fn holding(sql: &str) -> QueryTab {
    QueryTab {
        sql: TextEdit::new(sql),
        ..QueryTab::default()
    }
}

fn start(t: &mut QueryTab, scope: RunScope) -> RunJob {
    t.start(TAB, scope, Flavor::Postgres).expect("there is SQL to run")
}

/// A tab running `SELECT 1`, and the job its reports carry.
fn running() -> (QueryTab, u64) {
    let mut t = holding("SELECT 1");
    let job = start(&mut t, RunScope::All).job;
    (t, job)
}

fn len(t: &QueryTab) -> usize {
    t.grid().map_or(0, Grid::len)
}

fn outcomes(t: &QueryTab) -> Vec<Outcome> {
    t.output.statements.iter().map(|s| s.outcome.clone()).collect()
}

#[test]
fn events_from_a_replaced_run_are_dropped() {
    let (mut t, stale) = running();
    let job = start(&mut t, RunScope::All).job;
    t.apply(stale, begin());
    assert!(t.output.sets.is_empty());
    t.apply(job, begin());
    t.apply(job, rows("x"));
    assert_eq!(len(&t), 1);
}

#[test]
fn starting_again_replaces_the_run_before_it_and_stops_it() {
    let mut t = holding("SELECT 1");
    let replaced = start(&mut t, RunScope::All);
    assert_eq!((replaced.tab, replaced.sql.as_str()), (TAB, "SELECT 1"));
    assert_eq!(replaced.row_cap, Some(100_000));
    assert_eq!(replaced.statements, std::iter::once(0..8).collect::<Vec<_>>());
    assert_eq!(replaced.on_error, OnError::Stop);
    let next = start(&mut t, RunScope::All);
    assert_ne!(next.job, replaced.job);
    assert!(replaced.stop.is_requested());
    assert!(!next.stop.is_requested());
    t.apply(replaced.job, rows("late"));
    assert_eq!(len(&t), 0);
    assert!(t.is_running());
    assert_eq!(t.status_line(), "Running…");
}

#[test]
fn empty_sql_is_not_run() {
    let mut t = holding("  \n -- nothing\n");
    assert!(t.start(TAB, RunScope::All, Flavor::Postgres).is_none());
    assert!(t.start(TAB, RunScope::Current, Flavor::Postgres).is_none());
    assert!(!t.is_running());
    assert_eq!(t.status_line(), "");
}

#[test]
fn each_scope_sends_its_part_of_the_script() {
    let script = "SELECT 1;\nSELECT 2;\nSELECT 3;";
    let mut t = holding(script);
    t.sql.set_caret(12);
    assert_eq!(start(&mut t, RunScope::Current).sql, "SELECT 2");
    assert_eq!(t.running_range(), Some(10..18));
    let all = start(&mut t, RunScope::All);
    assert_eq!(all.sql, "SELECT 1;\nSELECT 2;\nSELECT 3");
    assert_eq!(all.statements, [0..8, 10..18, 20..28]);
    assert!(t.start(TAB, RunScope::Selection, Flavor::Postgres).is_none());
    assert!(!t.has_selection());
    t.sql.set_selection(17, 28);
    assert!(t.has_selection());
    assert_eq!(start(&mut t, RunScope::Current).sql, "2;\nSELECT 3");
    let selection = start(&mut t, RunScope::Selection);
    assert_eq!(selection.sql, "2;\nSELECT 3");
    assert_eq!(selection.statements, [0..1, 3..11]);
}

#[test]
fn the_mark_follows_the_statement_in_flight() {
    let mut t = holding("SELECT 1;\nSELECT 2;");
    let job = start(&mut t, RunScope::All).job;
    assert_eq!(t.running_range(), Some(0..18));
    t.apply(job, statement(1));
    assert_eq!(t.running_range(), Some(10..18));
    t.sql = TextEdit::new("SELECT 1;\nSELECT 3;");
    assert_eq!(t.running_range(), None);
}

#[test]
fn cancelling_a_load_keeps_its_rows_and_ignores_the_rest() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("a"));
    t.cancel();
    assert!(!t.is_running());
    t.apply(job, rows("b"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert_eq!(len(&t), 1);
    assert_eq!(t.status_line(), "Cancelled · 1 rows loaded");
    assert_eq!(outcomes(&t), [Outcome::Cancelled]);
}

#[test]
fn each_statement_that_returns_rows_gets_a_result_set_of_its_own() {
    let mut t = holding("SELECT 'a';\nSELECT 'b';");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("first"));
    t.apply(job, finished(Finish::Done(Duration::from_millis(2))));
    t.apply(job, statement(1));
    t.apply(job, begin());
    t.apply(job, rows("second"));
    t.apply(job, rows("third"));
    t.apply(job, finished(Finish::Done(Duration::from_millis(3))));
    assert!(t.is_running());
    t.apply(job, ended());
    assert!(!t.is_running());
    let titles: Vec<&str> = t.output.sets.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Result 1", "Result 2"]);
    assert_eq!(t.grid().and_then(|g| g.value(0, 0)), Some("first"));
    let second = t.output.sets[1].id;
    t.output.show(Shown::Result(second));
    assert_eq!(t.status_line(), "2 rows · 1 columns · 3 ms");
    let took = |ms| Duration::from_millis(ms);
    assert_eq!(
        outcomes(&t),
        [
            Outcome::Rows {
                rows: 1,
                capped: false,
                took: took(2)
            },
            Outcome::Rows {
                rows: 2,
                capped: false,
                took: took(3)
            },
        ]
    );
}

#[test]
fn writes_count_rows_affected_and_ddl_reads_ok() {
    let mut t = holding("UPDATE t SET a = 1;\nCREATE TABLE u (a int);");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, finished(Finish::Changed(3, Duration::from_millis(1))));
    t.apply(job, statement(1));
    t.apply(job, finished(Finish::Changed(0, Duration::from_millis(2))));
    t.apply(job, ended());
    assert_eq!(
        outcomes(&t),
        [
            Outcome::Affected(3, Duration::from_millis(1)),
            Outcome::Ok(Duration::from_millis(2))
        ]
    );
    assert_eq!(t.output.shown(), Shown::Messages);
    assert_eq!(t.status_line(), "2 statements ran");
}

#[test]
fn a_commit_the_server_rolled_back_reads_as_a_rollback() {
    let mut t = holding("BEGIN;\nSELECT nope;\nCOMMIT;");
    t.toggle_continue_on_error();
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, event(Event::Transaction(Transaction::Open)));
    t.apply(job, finished(Finish::Changed(0, Duration::ZERO)));
    t.apply(job, statement(1));
    t.apply(job, event(Event::Transaction(Transaction::Failed)));
    t.apply(job, failed(DbError::new("column \"nope\" does not exist")));
    assert_eq!(t.transaction_label(), Some("Transaction failed: roll back to go on"));
    t.apply(job, statement(2));
    t.apply(job, event(Event::Transaction(Transaction::Idle)));
    t.apply(job, finished(Finish::RolledBack(Duration::from_millis(1))));
    t.apply(job, ended());
    assert_eq!(outcomes(&t)[2], Outcome::RolledBack(Duration::from_millis(1)));
    assert_eq!(t.transaction_label(), None);
}

#[test]
fn an_open_transaction_is_shown_until_it_ends_or_its_connection_goes() {
    let mut t = holding("BEGIN");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, event(Event::Transaction(Transaction::Open)));
    t.apply(job, ended());
    assert_eq!(t.transaction_label(), Some("Transaction open"));
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, RunUpdate::Ended(Err(DbError::new("connection closed"))));
    assert_eq!(t.transaction_label(), None);
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, event(Event::Transaction(Transaction::Open)));
    t.cancel();
    assert_eq!(t.transaction_label(), None);
}

#[test]
fn notices_belong_to_the_statement_that_raised_them() {
    let mut t = holding("DROP TABLE IF EXISTS t;\nSELECT 1;");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(
        job,
        event(Event::Notice("NOTICE: table \"t\" does not exist, skipping".into())),
    );
    t.apply(job, finished(Finish::Changed(0, Duration::ZERO)));
    t.apply(job, statement(1));
    t.apply(job, begin());
    t.apply(job, event(Event::Notice("WARNING: late".into())));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert_eq!(
        t.output.statements[0].notices,
        ["NOTICE: table \"t\" does not exist, skipping"]
    );
    assert_eq!(t.output.statements[1].notices, ["WARNING: late"]);
}

#[test]
fn a_result_set_the_row_cap_stopped_says_it_shows_only_the_first_rows() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("a"));
    t.apply(job, finished(Finish::Capped(Duration::from_millis(5))));
    t.apply(job, ended());
    assert!(t.is_capped());
    assert_eq!(t.status_line(), "First 1 rows · 1 columns · 5 ms");
}

#[test]
fn a_failure_after_the_columns_arrived_fails_its_result_set() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, failed(DbError::new("division by zero")));
    t.apply(job, ended());
    assert!(!t.is_running());
    assert_eq!(t.output.shown(), Shown::Messages);
    assert_eq!(t.status_line(), "division by zero");
    assert_eq!(t.output.sets[0].grid.status, Status::Failed("division by zero".into()));
}

#[test]
fn a_failure_stops_the_rest_of_the_script_by_default() {
    let mut t = holding("SELECT 1;\nSELECT nope;\nSELECT 3;");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, statement(1));
    t.apply(job, failed(at("column \"nope\" does not exist", 8)));
    t.apply(job, ended());
    assert!(matches!(
        outcomes(&t)[..],
        [Outcome::Rows { .. }, Outcome::Failed(_), Outcome::Skipped]
    ));
    assert_eq!(t.status_line(), "column \"nope\" does not exist");
    assert_eq!(t.error_mark(), Some((10..21, Some(17))));
    assert!(t.jump_to_error());
    assert_eq!(t.sql.range(), (17, 17));
    assert!(t.sql.focused);
}

#[test]
fn the_choice_to_continue_goes_with_the_run() {
    let mut t = holding("SELECT 1");
    t.toggle_continue_on_error();
    assert_eq!(start(&mut t, RunScope::All).on_error, OnError::Continue);
    t.toggle_continue_on_error();
    assert_eq!(start(&mut t, RunScope::All).on_error, OnError::Stop);
}

#[test]
fn an_error_in_a_selection_in_the_middle_of_a_script_marks_its_place_in_the_editor() {
    let script = "SELECT 1;\r\nSELECT 'ü';\r\nSELECT 'é', nöpe FROM t;\r\nSELECT 4;";
    let mut t = holding(script);
    let from = script.find("SELECT 'ü'").expect("the script has it");
    let to = script.find("SELECT 4").expect("the script has it");
    t.sql.set_selection(from, to);
    let job = start(&mut t, RunScope::Selection);
    assert_eq!(job.statements.len(), 2);
    t.apply(job.job, statement(0));
    t.apply(job.job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job.job, statement(1));
    t.apply(job.job, failed(at("column \"nöpe\" does not exist", 13)));
    t.apply(job.job, ended());
    let (range, at) = t.error_mark().expect("the error is marked");
    assert_eq!(&script[range], "SELECT 'é', nöpe FROM t");
    let at = at.expect("the server gave a position");
    assert_eq!(&script[at..at + "nöpe".len()], "nöpe");
}

#[test]
fn an_error_mark_goes_once_the_editor_no_longer_holds_the_statement() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, failed(at("syntax error", 1)));
    t.apply(job, ended());
    assert_eq!(t.error_mark(), Some((0..8, Some(0))));
    t.sql = TextEdit::new("SELECT 2");
    assert_eq!(t.error_mark(), None);
    assert!(!t.jump_to_error());
}

#[test]
fn a_lost_connection_fails_the_statement_in_flight_and_skips_the_rest() {
    let mut t = holding("SELECT 1;\nSELECT 2;");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, RunUpdate::Ended(Err(DbError::new("connection closed"))));
    assert!(matches!(outcomes(&t)[..], [Outcome::Failed(_), Outcome::Skipped]));
    assert_eq!(t.status_line(), "connection closed");
}

#[test]
fn a_pinned_result_set_outlives_the_next_run() {
    let mut t = holding("SELECT 1");
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("kept"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    t.toggle_pin();
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("new"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert_eq!(t.output.sets.len(), 2);
    assert!(t.output.sets[0].pinned);
    assert_eq!(t.output.sets[0].grid.value(0, 0), Some("kept"));
    assert_eq!(t.grid().and_then(|g| g.value(0, 0)), Some("new"));
    let job = start(&mut t, RunScope::All).job;
    t.apply(job, ended());
    assert_eq!(t.output.sets.len(), 1);
}

#[test]
fn a_statement_sent_again_after_a_reconnect_starts_over() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("lost"));
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("again"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert_eq!(t.output.sets.len(), 1);
    assert_eq!(t.grid().and_then(|g| g.value(0, 0)), Some("again"));
}

#[test]
fn a_sort_chosen_while_loading_is_applied_when_the_load_finishes() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("b"));
    if let Some(set) = t.output.shown_set_mut() {
        set.table.set_sort("c0", rune_kit::SortDir::Ascending);
    }
    t.sort("c0", SortDir::Ascending);
    t.apply(job, rows("a"));
    assert_eq!(t.grid().and_then(|g| g.value(1, 0)), Some("a"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert_eq!(t.grid().and_then(|g| g.value(0, 0)), Some("a"));
}

#[test]
fn a_worker_that_could_not_start_ends_the_run_as_failed() {
    let (mut t, _) = running();
    t.worker_failed("no threads");
    assert!(!t.is_running());
    assert_eq!(t.status_line(), "could not start a worker thread: no threads");
}

#[test]
fn sql_the_history_left_a_password_out_of_is_refused_where_it_was() {
    let script = format!("SELECT 1;\nALTER ROLE app PASSWORD '{LEFT_OUT}';\nSELECT 2");
    let mut t = holding(&script);
    t.transaction = Transaction::Open;
    assert!(t.start(TAB, RunScope::All, Flavor::Postgres).is_none());
    assert!(!t.is_running());
    assert!(t.status_line().starts_with("Not run"), "{}", t.status_line());
    assert_eq!(t.output.shown(), Shown::Messages);
    assert!(t.output.has_messages() && t.output.has_failure());
    assert_eq!(t.transaction, Transaction::Open);
    assert!(t.output.take_ran().is_empty());
    assert_eq!(t.output.refused.as_ref().map(|refused| refused.index), Some(1));

    let mark = script.find(LEFT_OUT).expect("the mark is in the script");
    let (range, at) = t.error_mark().expect("the statement is marked");
    assert!(script[range].starts_with("ALTER ROLE"));
    assert_eq!(at, Some(mark));
    assert!(t.jump_to_error());
    assert_eq!(t.sql.range(), (mark, mark));

    t.sql = TextEdit::new("ALTER ROLE app PASSWORD 'typed again'");
    assert_eq!(t.error_mark(), None);
    assert!(t.start(TAB, RunScope::All, Flavor::Postgres).is_some());
    assert!(t.output.refused.is_none());
}

#[test]
fn a_refused_run_leaves_the_one_in_flight_and_its_rows_alone() {
    let (mut t, job) = running();
    t.apply(job, statement(0));
    t.apply(job, begin());
    t.apply(job, rows("a"));
    t.sql = TextEdit::new(format!("ALTER ROLE app PASSWORD '{LEFT_OUT}'"));
    assert!(t.start(TAB, RunScope::All, Flavor::Postgres).is_none());
    assert!(t.is_running());
    assert_eq!(t.output.sets.len(), 1);

    t.apply(job, rows("b"));
    t.apply(job, finished(Finish::Done(Duration::ZERO)));
    t.apply(job, ended());
    assert!(!t.is_running());
    assert_eq!(t.output.sets[0].grid.len(), 2);
    assert!(matches!(outcomes(&t)[..], [Outcome::Rows { rows: 2, .. }]));
    assert!(t.output.refused.is_some());
}

#[test]
fn edits_make_the_tab_dirty_until_they_are_saved_or_undone() {
    let mut t = QueryTab::restored("SELECT 1".into(), "SELECT 1".into());
    assert!(!t.is_dirty());
    assert!(QueryTab::restored("SELECT 1".into(), String::new()).is_dirty());
    t.sql = TextEdit::new("SELECT 2");
    assert!(t.is_dirty());
    t.sql = TextEdit::new("SELECT 1");
    assert!(!t.is_dirty());
    t.sql = TextEdit::new("SELECT 3");
    t.mark_saved();
    assert!(!t.is_dirty());
    assert!(!QueryTab::default().is_dirty());
}

#[test]
fn durations_read_in_milliseconds_below_a_second() {
    assert_eq!(duration(Duration::from_millis(44)), "44 ms");
    assert_eq!(duration(Duration::from_millis(1250)), "1.25 s");
}

#[test]
fn formatting_the_editor_is_one_undo_step_and_keeps_the_caret() {
    let sql = "select a,b from t";
    let mut t = holding(sql);
    t.sql.set_caret(11);
    let steps = t.sql.history_len().0;
    t.rewrite(Flavor::Postgres, Rewrite::Format(KeywordCase::Upper));
    assert_eq!(t.sql.text, "SELECT\n  a,\n  b\nFROM t");
    let (caret, end) = t.sql.range();
    assert_eq!((&t.sql.text[caret..], caret), ("FROM t", end));
    assert_eq!(t.sql.history_len().0, steps + 1);
    t.rewrite(Flavor::Postgres, Rewrite::Format(KeywordCase::Upper));
    assert_eq!(t.sql.history_len().0, steps + 1);
    t.sql.undo();
    assert_eq!((t.sql.text.as_str(), t.sql.range()), (sql, (11, 11)));
}

#[test]
fn formatting_a_selection_leaves_the_rest_and_selects_the_result() {
    let mut t = holding("select a,b from t; select c,d from u");
    t.sql.set_selection(36, 19);
    t.rewrite(Flavor::Postgres, Rewrite::Format(KeywordCase::Lower));
    assert_eq!(t.sql.text, "select a,b from t; select\n  c,\n  d\nfrom u");
    assert_eq!(t.sql.selected(), "select\n  c,\n  d\nfrom u");
}
