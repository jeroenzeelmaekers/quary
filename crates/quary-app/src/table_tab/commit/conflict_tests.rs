use quary_core::grid::Row;
use quary_core::object::ObjectKind;
use quary_pg::PgDialect;

use super::tests::{apply_of, edited, failed};
use super::*;
use crate::table_tab::edit::Walk;
use crate::table_tab::edit::tests::{TAB, answer, at, columns, described, edit, row, run_of};

/// Commits the edits of `t`, whose first statement misses its row, and returns the job that reads
/// that row again.
fn miss(t: &mut TableTab) -> u64 {
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let apply = apply_of(&jobs);
    let error = ApplyError::WrongRowCount {
        index: 0,
        change: apply.commit.statements[0].change.clone(),
        rows: 0,
        expected: 1,
    };
    match t.applied(TAB, apply.job, failed(error)).as_slice() {
        [TabJob::Look(look)] => {
            assert!(look.sql.contains("\"name\""), "{}", look.sql);
            look.job
        }
        _ => panic!("the row is read again"),
    }
}

/// Two edited rows whose commit missed the first, with the job that reads that one again.
fn missed() -> (TableTab, u64) {
    let mut t = edited();
    let job = miss(&mut t);
    (t, job)
}

fn line(t: &TableTab) -> String {
    t.commit_line().expect("the tab says what happened")
}

fn answered(result: Result<Option<Row>, DbError>) -> TableTab {
    let (mut t, job) = missed();
    t.looked(job, result);
    t
}

#[test]
fn a_row_someone_else_changed_shows_all_three_values() {
    let (mut t, job) = missed();
    assert!(line(&t).starts_with("Nothing was committed. id 1: "), "{}", line(&t));
    assert!(!t.can_keep_mine() && t.can_use_theirs());
    t.looked(job + 1, Ok(None));
    assert!(t.clash_lines().is_empty(), "that answer is about another row");
    t.looked(job, Ok(Some(row("1", Some("alan")))));
    assert!(t.can_keep_mine() && t.theirs_title() == "Use Theirs");
    assert_eq!(t.clash_lines(), ["name: was ada, theirs alan, mine grace"]);
    assert!(line(&t).contains("Someone else changed this row"), "{}", line(&t));
    let news = t.take_news().expect("it is said aloud");
    assert!(news.ends_with("theirs alan, mine grace"), "{news}");
    assert_eq!((t.edited_rows(), t.failed_cell()), (2, Some(at(0, 1))));
}

#[test]
fn keeping_an_edit_sends_nothing_and_commits_over_what_the_row_holds_now() {
    let mut t = answered(Ok(Some(row("1", Some("alan")))));
    run_of(&t.keep_mine(TAB));
    assert_eq!((t.edited_rows(), t.commit_line()), (2, None));
    assert!(
        t.take_news()
            .is_some_and(|news| news.starts_with("Kept your edit of id 1"))
    );
    let jobs = t.start_commit(TAB).expect("the edits are still there");
    let sql = &apply_of(&jobs).commit.statements[0].sql;
    assert!(
        sql.contains("'grace'") && sql.contains("'alan'") && !sql.contains("'ada'"),
        "{sql}"
    );
}

#[test]
fn using_theirs_drops_the_edits_of_that_row_only() {
    let mut t = answered(Ok(Some(row("1", Some("alan")))));
    run_of(&t.use_theirs(TAB).expect("nothing holds the edits"));
    assert_eq!((t.edited_rows(), t.commit_line()), (1, None));
    assert_eq!(t.take_news().as_deref(), Some("Reverted id 1"));
    assert!(t.changed(0, 1).is_none() && t.changed(1, 2).is_some());
}

/// The statement of a commit now that writes `grace`.
fn written(t: &mut TableTab) -> String {
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let statements = &apply_of(&jobs).commit.statements;
    let of_name = statements.iter().find(|s| s.sql.contains("'grace'"));
    of_name.expect("the name is written").sql.clone()
}

#[test]
fn undoing_either_answer_asks_for_the_value_first_read_again() {
    let mut kept = answered(Ok(Some(row("1", Some("alan")))));
    kept.keep_mine(TAB);
    let mut dropped = answered(Ok(Some(row("1", Some("alan")))));
    dropped.use_theirs(TAB).expect("nothing holds the edits");
    for mut t in [kept, dropped] {
        t.walk(Walk::Undo);
        assert_eq!(t.edited_rows(), 2);
        let sql = written(&mut t);
        assert!(sql.contains("'ada'") && !sql.contains("'alan'"), "{sql}");
    }
}

#[test]
fn a_row_that_is_gone_the_same_or_unreadable_can_only_be_reverted() {
    for (result, told) in [
        (Ok(None), "The row is no longer there"),
        (Ok(Some(row("1", Some("ada")))), "does not let it change"),
        (
            Err(DbError::new("permission denied.")),
            "read again: permission denied.",
        ),
    ] {
        let mut t = answered(result);
        assert!(line(&t).contains(told), "{}", line(&t));
        assert!(!line(&t).contains(".."), "{}", line(&t));
        assert!(!t.can_keep_mine() && t.keep_mine(TAB).is_empty());
        assert_eq!(t.theirs_title(), "Revert Row");
        assert!(t.use_theirs(TAB).is_ok_and(|jobs| !jobs.is_empty()));
        assert_eq!(t.edited_rows(), 1);
    }
}

#[test]
fn what_was_said_of_a_row_goes_with_the_next_commit_and_with_the_session() {
    let mut t = answered(Ok(Some(row("1", Some("alan")))));
    let jobs = t.start_commit(TAB).expect("the edits are still there");
    assert!(!t.can_keep_mine() && t.clash_lines().is_empty());
    let refused = CommitError::Unread(Box::new(DbError::new("refused")));
    t.applied(TAB, apply_of(&jobs).job, Err(refused));
    assert!(!t.can_use_theirs(), "that commit missed no row");
    let (mut t, job) = missed();
    t.let_commit_go();
    t.looked(job, Ok(None));
    assert!(line(&t).contains("Quary disconnected"), "{}", line(&t));
}

#[test]
fn another_row_in_the_place_of_one_without_a_key_is_not_taken_for_it() {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, false);
    let hidden = ["16384", "(0,1)", "700", "16384"].map(|value| Some(Box::from(value)));
    let read: Row = row("1", Some("ada")).into_vec().into_iter().chain(hidden).collect();
    let names = columns(&["tableoid", "ctid", "xmin", "quary_filenode"]);
    answer(&mut t, run_of(&jobs).0, names, vec![read]);
    edit(&mut t, at(0, 1), "grace");
    let job = miss(&mut t);
    t.looked(job, Ok(Some(row("8", Some("alan")))));
    assert!(!t.can_keep_mine() && t.keep_mine(TAB).is_empty());
    assert!(line(&t).contains("without a key"), "{}", line(&t));
    assert_eq!(t.theirs_title(), "Revert Row");
}
