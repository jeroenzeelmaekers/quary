use std::cell::Cell;
use std::time::Duration;

use super::*;
use crate::driver::{Cancel, Event, Finish, RunOptions, ServerInfo, Session, Transaction};
use crate::error::DbError;
use crate::object::DbObject;

/// The SQLSTATE of a wait for held rows that took too long.
pub(super) const TIMED_OUT: &str = "55P03";

/// Answers each statement by its text: `fail…` fails, `held…` fails for a
/// reference, `none…` touches no row, `two…` touches two,
/// `query…` counts none, `stop…` is cancelled and closes, `lose…` succeeds and closes,
/// and `drop…` fails and closes. Anything else touches one row.
#[derive(Default)]
pub(super) struct Scripted {
    pub(super) ran: Vec<String>,
    pub(super) transaction: Transaction,
    pub(super) closed: bool,
    pub(super) commit: Commit,
    pub(super) hides_transaction: bool,
    /// The structure the table has by now; without one reading it fails.
    pub(super) structure: Option<TableStructure>,
    /// What each `SELECT COUNT(*)` counts, in turn.
    pub(super) counts: Vec<u64>,
    /// The SQLSTATE every such query fails with.
    pub(super) refuses_to_count: Option<&'static str>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Commit {
    #[default]
    Accepted,
    Refused,
    RolledBack,
    Dropped,
    /// The server says why it cannot, with this code, and closes the connection.
    Closed(&'static str),
    Stopped,
    StoppedOpen,
}

impl Scripted {
    fn commit(&mut self) -> Result<Finish, DbError> {
        if self.commit != Commit::StoppedOpen {
            self.transaction = Transaction::Idle;
        }
        match self.commit {
            Commit::Accepted => Ok(Finish::Changed(0, Duration::ZERO)),
            Commit::Stopped | Commit::StoppedOpen => Ok(Finish::Cancelled),
            Commit::RolledBack => Ok(Finish::RolledBack(Duration::ZERO)),
            Commit::Refused => Err(DbError {
                sqlstate: Some("23503".to_owned()),
                ..DbError::new("deferred")
            }),
            Commit::Closed(code) => {
                self.closed = true;
                Err(DbError {
                    sqlstate: Some(code.to_owned()),
                    ..DbError::new("closed")
                })
            }
            Commit::Dropped => {
                self.closed = true;
                Err(DbError::new("connection closed"))
            }
        }
    }

    fn answer(&mut self, sql: &str) -> Result<Finish, DbError> {
        match sql {
            "BEGIN" if self.hides_transaction => {}
            "BEGIN" => self.transaction = Transaction::Open,
            "ROLLBACK" => self.transaction = Transaction::Idle,
            "COMMIT" => return self.commit(),
            _ if sql.starts_with("fail") => {
                self.transaction = Transaction::Failed;
                return Err(DbError::new(sql));
            }
            _ if sql.starts_with("held") => {
                self.transaction = Transaction::Failed;
                return Err(DbError {
                    sqlstate: Some("23503".to_owned()),
                    ..DbError::new(sql)
                });
            }
            _ if sql.starts_with("drop") => {
                self.transaction = Transaction::Idle;
                self.closed = true;
                return Err(DbError::new(sql));
            }
            _ if sql.starts_with("none") => return Ok(Finish::Changed(0, Duration::ZERO)),
            _ if sql.starts_with("two") => return Ok(Finish::Changed(2, Duration::ZERO)),
            _ if sql.starts_with("query") => return Ok(Finish::Done(Duration::ZERO)),
            _ if sql.starts_with("stop") => {
                self.transaction = Transaction::Idle;
                self.closed = true;
                return Ok(Finish::Cancelled);
            }
            _ if sql.starts_with("lose") => {
                self.transaction = Transaction::Idle;
                self.closed = true;
            }
            _ => {}
        }
        Ok(Finish::Changed(1, Duration::ZERO))
    }
}

impl Session for Scripted {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn run(&mut self, sql: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.ran.push(sql.to_owned());
        if let Some(code) = self.refuses_to_count.filter(|_| sql.starts_with("SELECT COUNT(*)")) {
            self.transaction = Transaction::Failed;
            return Err(DbError {
                sqlstate: Some(code.to_owned()),
                ..DbError::new("refused")
            });
        }
        if sql.starts_with("SELECT COUNT(*)") {
            if !self.counts.is_empty() {
                let count = self.counts.remove(0).to_string();
                sink(Event::Rows(vec![Box::from([Some(count.into_boxed_str())])]));
            }
            sink(Event::Finished(Finish::Done(Duration::ZERO)));
            return Ok(());
        }
        let finish = self.answer(sql)?;
        sink(Event::Finished(finish));
        Ok(())
    }

    fn table_structure(&mut self, _: &ObjectRef) -> Result<TableStructure, DbError> {
        self.structure.clone().ok_or_else(|| DbError::new("no such table"))
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        struct Nothing;
        impl Cancel for Nothing {
            fn cancel(&self) {}
        }
        Box::new(Nothing)
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

pub(super) fn updating(sql: &[&str]) -> Vec<Statement> {
    sql.iter()
        .map(|sql| Statement {
            sql: (*sql).to_owned(),
            change: Change::Update(key("1")),
            rows: Some(1),
        })
        .collect()
}

fn applied(session: &mut Scripted, sql: &[&str]) -> Result<(), ApplyError> {
    apply(session, &updating(sql), &|| false, &mut |_| {})
}

#[test]
fn the_statements_run_in_one_transaction() {
    let mut session = Scripted::default();
    let mut events = Vec::new();
    let result = apply(&mut session, &updating(&["a", "b"]), &|| false, &mut |event| {
        events.push(event);
    });
    assert_eq!(result, Ok(()));
    assert_eq!(session.ran, ["BEGIN", "a", "b", "COMMIT"]);
    let one = Event::Finished(Finish::Changed(1, Duration::ZERO));
    assert_eq!(events, [Event::Statement(0), one.clone(), Event::Statement(1), one]);
}

#[test]
fn nothing_to_run_starts_no_transaction() {
    let mut session = Scripted::default();
    assert_eq!(applied(&mut session, &[]), Ok(()));
    assert!(session.ran.is_empty());
}

#[test]
fn a_transaction_the_user_opened_is_left_alone() {
    for transaction in [Transaction::Open, Transaction::Failed] {
        let mut session = Scripted {
            transaction,
            ..Scripted::default()
        };
        assert_eq!(applied(&mut session, &["a"]), Err(ApplyError::TransactionOpen));
        assert!(session.ran.is_empty());
        assert_eq!(session.transaction, transaction);
    }
}

#[test]
fn a_statement_the_server_refuses_rolls_everything_back() {
    let mut session = Scripted::default();
    let error = applied(&mut session, &["a", "fail", "b"]).expect_err("the second fails");
    assert_eq!(error.statement(), Some(1));
    assert_eq!(error.to_string(), "fail");
    assert_eq!(session.ran, ["BEGIN", "a", "fail", "ROLLBACK"]);
}

#[test]
fn a_statement_that_does_not_touch_one_row_rolls_everything_back() {
    for (sql, rows) in [("none", 0), ("two", 2)] {
        let mut session = Scripted::default();
        assert_eq!(
            applied(&mut session, &["a", sql, "b"]),
            Err(ApplyError::WrongRowCount {
                index: 1,
                change: Change::Update(key("1")),
                rows,
                expected: 1
            })
        );
        assert_eq!(session.ran, ["BEGIN", "a", sql, "ROLLBACK"]);
    }
}

#[test]
fn a_statement_without_a_count_rolls_everything_back() {
    let mut session = Scripted::default();
    let error = applied(&mut session, &["query"]).expect_err("the count is missing");
    assert_eq!(error.statement(), Some(0));
    assert_eq!(session.ran, ["BEGIN", "query", "ROLLBACK"]);
}

#[test]
fn a_cancelled_statement_ends_the_commit_with_its_connection() {
    let mut session = Scripted::default();
    assert_eq!(applied(&mut session, &["stop", "b"]), Err(ApplyError::Cancelled));
    assert_eq!(session.ran, ["BEGIN", "stop"]);
}

#[test]
fn no_statement_runs_outside_the_transaction_once_it_is_lost() {
    let mut session = Scripted::default();
    assert_eq!(
        applied(&mut session, &["a", "lose", "b"]),
        Err(ApplyError::TransactionLost { index: 1 })
    );
    assert_eq!(session.ran, ["BEGIN", "a", "lose"]);
    let mut session = Scripted::default();
    assert!(applied(&mut session, &["drop", "b"]).is_err());
    assert_eq!(session.ran, ["BEGIN", "drop"]);
}

#[test]
fn a_stop_between_statements_rolls_back() {
    let asked = Cell::new(0);
    let stopped = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    let mut session = Scripted::default();
    let result = apply(&mut session, &updating(&["a", "b"]), &stopped, &mut |_| {});
    assert_eq!(result, Err(ApplyError::Cancelled));
    assert_eq!(session.ran, ["BEGIN", "a", "b", "ROLLBACK"]);
}

#[test]
fn a_commit_the_server_refuses_is_told_from_one_it_never_answered() {
    let committing = |commit| {
        let mut session = Scripted {
            commit,
            ..Scripted::default()
        };
        applied(&mut session, &["a"]).expect_err("the commit fails")
    };
    assert!(matches!(committing(Commit::Refused), ApplyError::NotCommitted(_)));
    assert!(matches!(committing(Commit::RolledBack), ApplyError::NotCommitted(_)));
    assert!(matches!(committing(Commit::Dropped), ApplyError::Unconfirmed(_)));
    assert!(
        matches!(committing(Commit::Closed("53100")), ApplyError::Unconfirmed(_)),
        "a server that crashes over the commit may have written it"
    );
    assert!(matches!(
        committing(Commit::Closed("25P03")),
        ApplyError::NotCommitted(_)
    ));
}

#[test]
fn a_commit_that_is_stopped_leaves_no_transaction_open() {
    for (commit, ran) in [
        (Commit::Stopped, &["BEGIN", "a", "COMMIT"][..]),
        (Commit::StoppedOpen, &["BEGIN", "a", "COMMIT", "ROLLBACK"][..]),
    ] {
        let mut session = Scripted {
            commit,
            ..Scripted::default()
        };
        assert_eq!(applied(&mut session, &["a"]), Err(ApplyError::Cancelled));
        assert_eq!(session.ran, ran);
        assert_eq!(session.transaction, Transaction::Idle);
    }
}

#[test]
fn a_missing_row_is_explained_by_what_the_statement_did() {
    let missing = |change| {
        ApplyError::WrongRowCount {
            index: 0,
            change,
            rows: 0,
            expected: 1,
        }
        .to_string()
    };
    let mut changes = changes();
    let id = insert(&mut changes, &[]);
    assert!(missing(Change::Update(key("1"))).contains("changed or deleted since it was read"));
    assert!(!missing(Change::Delete(key("1"))).contains("edit"));
    assert_eq!(missing(Change::Insert(id)), "the server did not insert the row");
}

#[test]
fn a_statement_that_expects_no_count_accepts_any() {
    let mut session = Scripted::default();
    let mut statements = updating(&["none", "two", "query"]);
    for statement in &mut statements {
        statement.rows = None;
    }
    assert_eq!(apply(&mut session, &statements, &|| false, &mut |_| {}), Ok(()));
    statements[0].rows = Some(0);
    assert_eq!(apply(&mut session, &statements, &|| false, &mut |_| {}), Ok(()));
}

#[test]
fn a_transaction_that_did_not_open_is_rolled_back_all_the_same() {
    let mut session = Scripted {
        hides_transaction: true,
        ..Scripted::default()
    };
    let result = applied(&mut session, &["a"]);
    assert!(matches!(result, Err(ApplyError::NotStarted(_))), "{result:?}");
    assert_eq!(session.ran, ["BEGIN", "ROLLBACK"]);
}

#[test]
fn a_stop_that_arrives_as_a_statement_ends_is_a_cancel() {
    let asked = Cell::new(0);
    let stopped = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    let mut session = Scripted::default();
    let result = apply(&mut session, &updating(&["lose", "b"]), &stopped, &mut |_| {});
    assert_eq!(result, Err(ApplyError::Cancelled));
    assert_eq!(session.ran, ["BEGIN", "lose"]);
}

#[test]
fn a_refused_delete_says_to_commit_waiting_moves_without_it() {
    let (delete, update) = (Change::Delete(key("1")), Change::Update(key("2")));
    for (sql, first, second, waits) in [
        ("held", &delete, &update, true),
        ("held", &delete, &delete, false),
        ("held", &update, &update, false),
        ("fail", &delete, &update, false),
    ] {
        let mut statements = updating(&[sql, "b"]);
        statements[0].change = first.clone();
        statements[1].change = second.clone();
        let result = apply(&mut Scripted::default(), &statements, &|| false, &mut |_| {});
        let message = result.expect_err("the first is refused").to_string();
        assert_eq!(message.contains("take the deletion back"), waits, "{message}");
    }
}

fn open_transaction(commit: Commit) -> Scripted {
    Scripted {
        transaction: Transaction::Open,
        commit,
        ..Scripted::default()
    }
}

#[test]
fn an_open_transaction_is_committed_once() {
    let mut session = open_transaction(Commit::Accepted);
    assert_eq!(commit_open(&mut session), Ok(()));
    assert_eq!(session.ran, ["COMMIT"]);
    assert!(matches!(commit_open(&mut session), Err(ApplyError::NotCommitted(_))));
    assert_eq!(session.ran, ["COMMIT"]);
}

#[test]
fn committing_an_open_transaction_tells_a_refusal_from_a_lost_answer() {
    for commit in [Commit::Refused, Commit::RolledBack] {
        let result = commit_open(&mut open_transaction(commit));
        assert!(matches!(result, Err(ApplyError::NotCommitted(_))), "{result:?}");
    }
    let result = commit_open(&mut open_transaction(Commit::Dropped));
    assert!(matches!(result, Err(ApplyError::Unconfirmed(_))), "{result:?}");
}

#[test]
fn a_transaction_that_cannot_be_committed_is_not_sent_a_commit() {
    for (transaction, closed) in [
        (Transaction::Failed, false),
        (Transaction::Idle, false),
        (Transaction::Idle, true),
    ] {
        let mut session = Scripted {
            transaction,
            closed,
            ..Scripted::default()
        };
        assert!(matches!(commit_open(&mut session), Err(ApplyError::NotCommitted(_))));
        assert!(session.ran.is_empty());
        assert_eq!(session.transaction, transaction);
    }
}
