//! How far a run got with the tab's transaction, for when its connection ends under it.

use std::ops::Range;

use quary_core::driver::{Event, Finish, Transaction};
use quary_core::split::Syntax;
use quary_core::sql::{TransactionEnd, transaction_end};

/// What a tab kept on its session, gone with the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// Settings and temporary tables.
    Settings,
    /// Those and an open transaction, which the server rolled back.
    Transaction,
    /// Those and a transaction whose `COMMIT` got no answer: the server may have saved it.
    Commit,
}

impl Lost {
    pub fn of(transaction: Transaction) -> Lost {
        match transaction {
            Transaction::Idle => Lost::Settings,
            Transaction::Open | Transaction::Failed => Lost::Transaction,
        }
    }
}

/// The statement a run is at and the transaction around it, followed through the run's events.
pub struct Course {
    /// The transaction as the statement found it.
    before: Transaction,
    now: Transaction,
    ending: Option<TransactionEnd>,
    /// The statement ran to its end, which the server said.
    is_finished: bool,
}

impl Course {
    pub fn new(transaction: Transaction) -> Course {
        Course {
            before: transaction,
            now: transaction,
            ending: None,
            is_finished: false,
        }
    }

    pub fn transaction(&self) -> Transaction {
        self.now
    }

    /// Takes `event` in; `ending` says how the statement at an index ends a transaction.
    pub fn follow(&mut self, event: &Event, ending: impl FnOnce(usize) -> Option<TransactionEnd>) {
        match event {
            Event::Statement(index) => {
                self.before = self.now;
                self.ending = ending(*index);
                self.is_finished = false;
            }
            Event::Transaction(now) => self.now = *now,
            Event::Finished(finish) => self.is_finished = *finish != Finish::Cancelled,
            _ => {}
        }
    }

    /// What is gone when the connection ended here. A driver that gives a connection up says that
    /// no transaction is open, so the one the statement found counts too, unless it ended it.
    pub fn lost(&self) -> Lost {
        match self.ending {
            Some(_) if self.is_finished => Lost::of(self.now),
            Some(TransactionEnd::Saves) if self.before == Transaction::Open => Lost::Commit,
            _ if self.before != Transaction::Idle => Lost::Transaction,
            _ => Lost::of(self.now),
        }
    }
}

/// The statements of a run, as its session reads them.
pub struct Reading<'a> {
    sql: &'a str,
    statements: Vec<Range<usize>>,
    syntax: Syntax,
    is_changed: bool,
}

impl Reading<'_> {
    pub fn new(sql: &str, statements: Vec<Range<usize>>, syntax: Syntax) -> Reading<'_> {
        Reading {
            sql,
            statements,
            syntax,
            is_changed: false,
        }
    }

    pub fn follow(&mut self, event: &Event) {
        if let Event::Recut { syntax, statements } = event {
            self.syntax = *syntax;
            self.statements.clone_from(statements);
            self.is_changed = true;
        }
    }

    /// How the statement at `index` ends a transaction.
    pub fn ending(&self, index: usize) -> Option<TransactionEnd> {
        let statement = self.statements.get(index)?.clone();
        transaction_end(self.sql.get(statement)?, self.syntax)
    }

    /// Whether the session read otherwise than the run was cut, which a setting of its own can cause.
    pub fn is_changed(&self) -> bool {
        self.is_changed
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use quary_core::split::Flavor;

    use super::*;

    const DONE: Finish = Finish::Changed(0, Duration::ZERO);

    /// A run of one statement in `before`, after which the driver said `now` and `finish`.
    fn after(before: Transaction, ending: Option<TransactionEnd>, now: Transaction, finish: Option<Finish>) -> Lost {
        let mut course = Course::new(before);
        course.follow(&Event::Statement(0), |_| ending);
        course.follow(&Event::Transaction(now), |_| None);
        if let Some(finish) = finish {
            course.follow(&Event::Finished(finish), |_| None);
        }
        course.lost()
    }

    #[test]
    fn only_a_commit_without_an_answer_leaves_a_transaction_in_doubt() {
        use Transaction::{Failed, Idle, Open};
        let (commit, rollback) = (Some(TransactionEnd::Saves), Some(TransactionEnd::RollsBack));
        for (before, ending, now, finish, lost) in [
            (Open, commit, Idle, None, Lost::Commit),
            (Open, commit, Idle, Some(Finish::Cancelled), Lost::Commit),
            (Open, commit, Idle, Some(DONE), Lost::Settings),
            (Open, commit, Open, Some(DONE), Lost::Transaction),
            (Failed, commit, Idle, None, Lost::Transaction),
            (Idle, commit, Idle, None, Lost::Settings),
            (Open, rollback, Idle, None, Lost::Transaction),
            (Open, rollback, Idle, Some(DONE), Lost::Settings),
            (Open, None, Idle, Some(DONE), Lost::Transaction),
            (Idle, None, Open, Some(DONE), Lost::Transaction),
            (Idle, None, Idle, None, Lost::Settings),
        ] {
            let case = format!("{before:?}, {ending:?}, {now:?}, {finish:?}");
            assert_eq!(after(before, ending, now, finish), lost, "{case}");
        }
    }

    #[test]
    fn a_commit_that_was_answered_earlier_in_the_script_leaves_no_doubt() {
        let mut course = Course::new(Transaction::Open);
        let ending = |index| (index == 0).then_some(TransactionEnd::Saves);
        course.follow(&Event::Statement(0), ending);
        course.follow(&Event::Transaction(Transaction::Idle), ending);
        course.follow(&Event::Finished(DONE), ending);
        course.follow(&Event::Statement(1), ending);
        assert_eq!(course.lost(), Lost::Settings);
    }

    #[test]
    fn a_statement_ends_a_transaction_where_the_session_finds_it() {
        let sql = r"SELECT 'a\'; COMMIT; '; COMMIT";
        let plain = Syntax::from(Flavor::Postgres);
        let mut reading = Reading::new(sql, vec![0..11, 13..19], plain);
        assert_eq!(reading.ending(1), Some(TransactionEnd::Saves));
        assert!(!reading.is_changed());
        reading.follow(&Event::Recut {
            syntax: Syntax {
                backslash_escapes: true,
                ..plain
            },
            statements: vec![0..22, 24..30],
        });
        assert_eq!(reading.ending(0), None);
        assert_eq!(reading.ending(1), Some(TransactionEnd::Saves));
        assert!(reading.is_changed());
    }
}
