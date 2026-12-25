//! How far a run got with the tab's transaction, for when its connection ends under it.

use quary_core::driver::{Event, Finish, Transaction};
use quary_core::sql::TransactionEnd;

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

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
}
