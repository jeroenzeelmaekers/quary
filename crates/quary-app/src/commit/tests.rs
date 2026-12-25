use quary_core::changes::ApplyError;
use quary_core::error::DbError;

use super::*;

static WORDS: Words = Words {
    locked: "locked",
    locked_unknown: "locked, unknown",
    locked_saved: "locked, saved",
    doubt: "so who knows.",
    comparing: "comparing",
    as_read: "as read",
    changed: "changed",
    mixed: |as_read, rows| format!("{as_read} of {rows}"),
    busy: "busy",
    unknown: "unknown",
};

fn line(flow: &Flow) -> Option<String> {
    flow.line(|| "2 things".to_owned(), |failure| format!("Refused: {}", failure.why))
}

fn begun() -> (Flow, Begun) {
    let mut flow = Flow::new(&WORDS);
    let begun = flow.begin().expect("nothing else runs");
    (flow, begun)
}

fn refused(why: &str) -> Outcome {
    Outcome::Refused {
        failure: Failure::new(why),
        error: why.to_owned(),
    }
}

fn dropped() -> Outcome {
    Outcome::Unknown {
        cause: Cause::Dropped,
        error: "gone".to_owned(),
    }
}

#[test]
fn a_commit_is_waited_for_until_it_is_saved() {
    let (mut flow, begun) = begun();
    assert!(flow.is_waiting() && flow.begin().is_none());
    assert_eq!((flow.committing(), flow.answer()), (Some(begun.job), None));
    assert_eq!(line(&flow).as_deref(), Some("Committing: 2 things…"));
    assert!(flow.locked().is_some());
    assert_eq!(flow.ended(begun.job, Outcome::Saved), Some(Next::Saved));
    assert_eq!((flow.answer(), line(&flow), flow.locked()), (Some(&Ok(())), None, None));
    assert_eq!(flow.ended(begun.job, Outcome::Saved), None, "it ended already");
}

#[test]
fn a_refusal_stays_until_something_is_edited_or_committed() {
    let (mut flow, first) = begun();
    assert_eq!(flow.ended(first.job, refused("no")), Some(Next::Nothing));
    assert_eq!(line(&flow).as_deref(), Some("Refused: no"));
    assert_eq!(flow.answer(), Some(&Err("Not committed: no".to_owned())));
    assert!(flow.edited());
    assert_eq!((flow.answer(), flow.failure(), line(&flow)), (None, None, None));
    flow.not_written(Failure::new("still no"));
    assert_eq!(line(&flow).as_deref(), Some("Refused: still no"));
    let second = flow.begin().expect("a refused commit can be sent again");
    assert_ne!(second.job, first.job);
    assert_eq!(flow.failure(), None);
}

#[test]
fn an_unknown_outcome_locks_the_changes_until_they_are_compared_or_dropped() {
    let (mut flow, begun) = begun();
    assert_eq!(flow.ended(begun.job, dropped()), Some(Next::Nothing));
    flow.refuse("locked");
    flow.not_written(Failure::new("locked"));
    assert_eq!(flow.failure(), None, "it would replace what is said of the commit");
    assert_eq!(flow.answer(), Some(&Err("Commit not confirmed: gone".to_owned())));
    assert!(flow.begin().is_none() && !flow.edited());
    assert_eq!((flow.locked(), flow.state_word()), (Some("locked"), "not confirmed"));
    assert!(line(&flow).is_some_and(|line| line.ends_with("the commit, so who knows.")));
    let asked = flow.begin_compare().expect("it can be asked");
    assert_eq!((flow.committing(), flow.discarded()), (None, None));
    assert_eq!(flow.compared(asked.job + 1, Ok(Standing::AsRead)), None);
    assert_eq!(flow.compared(asked.job, Err("refused".to_owned())), Some(Next::Nothing));
    assert!(line(&flow).is_some_and(|line| line.starts_with("refused ")));
    let asked = flow.begin_compare().expect("it can be asked again");
    assert_eq!(flow.compared(asked.job, Ok(Standing::Changed)), Some(Next::Reload));
    assert!(flow.is_probably_saved());
    assert_eq!(
        (flow.locked(), line(&flow).as_deref()),
        (Some("locked, saved"), Some("changed"))
    );
    assert_eq!(flow.discarded(), Some(true));
    assert_eq!((flow.locked(), flow.discarded()), (None, Some(false)));
}

#[test]
fn a_late_answer_to_a_commit_that_was_let_go_of_does_not_end_the_next() {
    let (mut flow, first) = begun();
    flow.let_go();
    let asked = flow.begin_compare().expect("it can be asked");
    assert_eq!(flow.compared(asked.job, Ok(Standing::AsRead)), Some(Next::Reload));
    let second = flow.begin().expect("nothing was saved");
    for late in [refused("late"), dropped(), Outcome::Saved] {
        assert_eq!(flow.ended(first.job, late), None);
        assert_eq!((flow.committing(), flow.answer()), (Some(second.job), None));
    }
    assert_eq!(flow.ended(second.job, Outcome::Saved), Some(Next::Saved));
}

#[test]
fn a_commit_error_that_leaves_the_outcome_open_is_never_a_refusal() {
    let unknown = |cause, error: CommitError| {
        let said = error.to_string();
        assert_eq!(Outcome::from(Err(error)), Outcome::Unknown { cause, error: said });
    };
    unknown(Cause::Panicked, CommitError::Panicked);
    let gone = ApplyError::Unconfirmed(Box::new(DbError::new("gone")));
    unknown(Cause::Dropped, CommitError::Failed(gone));
    let denied = DbError {
        hint: Some("Ask for it.".to_owned()),
        ..DbError::new("permission denied")
    };
    let Outcome::Refused { failure, .. } = Outcome::from(Err(CommitError::Unread(Box::new(denied)))) else {
        panic!("nothing was sent")
    };
    assert!(failure.why.starts_with("The table") && failure.why.ends_with("permission denied"));
    assert_eq!(failure.details, ["Ask for it."]);
    assert_eq!(Outcome::from(Ok(())), Outcome::Saved);
}

#[test]
fn a_stop_and_a_disconnect_reach_the_job() {
    let (mut flow, begun) = begun();
    flow.stop();
    assert!(begun.stop.is_requested() && flow.is_stopping());
    flow.let_go();
    assert!(flow.phase().is_unconfirmed() && !flow.is_waiting());
    assert!(line(&flow).is_some_and(|line| line.starts_with("You disconnected")));
    assert!(flow.answer().is_some_and(Result::is_err));
}
