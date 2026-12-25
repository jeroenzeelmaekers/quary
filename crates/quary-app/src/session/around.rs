//! What makes the statements of one definition a single change, so that all of them hold or none
//! does.

use quary_core::driver::{Event, Finish, RunOptions, Session, Transaction};
use quary_core::error::DbError;

/// What a run says when its statements were taken back.
pub const UNDONE: &str = "Nothing was saved: every statement of this definition was undone.";

/// The statements that go around others: a transaction of their own, or a savepoint in the one the
/// session has open.
#[derive(Clone, Copy)]
pub struct Around {
    begin: &'static str,
    keep: &'static str,
    undo: &'static [&'static str],
}

const OWN: Around = Around {
    begin: "BEGIN",
    keep: "COMMIT",
    undo: &["ROLLBACK"],
};

const JOINED: Around = Around {
    begin: "SAVEPOINT quary_save",
    keep: "RELEASE SAVEPOINT quary_save",
    undo: &["ROLLBACK TO SAVEPOINT quary_save", "RELEASE SAVEPOINT quary_save"],
};

impl Around {
    /// What goes around statements that `session` runs next. Only the session knows whether a
    /// transaction is open: a `COMMIT` too many would save what its owner did not.
    pub fn on(session: &dyn Session) -> Around {
        match session.transaction_state() {
            Transaction::Idle => OWN,
            Transaction::Open | Transaction::Failed => JOINED,
        }
    }

    pub fn begin(self, session: &mut dyn Session) -> Result<(), DbError> {
        quietly(session, self.begin)
    }

    /// Keeps what ran since [`Around::begin`], or takes all of it back, also when keeping it fails.
    pub fn end(self, session: &mut dyn Session, keep: bool) -> Result<(), DbError> {
        if !keep {
            return self.take_back(session);
        }
        let Err(err) = quietly(session, self.keep) else {
            return Ok(());
        };
        if session.is_closed() && self.keep == OWN.keep {
            let message = format!(
                "{}. The server did not answer the commit, so it is unknown whether the definition was saved",
                err.message
            );
            return Err(DbError { message, ..err });
        }
        if !session.is_closed() && session.transaction_state() != Transaction::Idle {
            self.take_back(session)?;
        }
        Err(err)
    }

    fn take_back(self, session: &mut dyn Session) -> Result<(), DbError> {
        self.undo.iter().try_for_each(|sql| quietly(session, sql))
    }
}

/// Runs a statement the user did not write.
fn quietly(session: &mut dyn Session, sql: &str) -> Result<(), DbError> {
    let mut finish = None;
    session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Finished(how) = event {
            finish = Some(how);
        }
    })?;
    match finish {
        Some(Finish::Cancelled | Finish::RolledBack(_)) => {
            Err(DbError::new(format!("the server did not carry out {sql}")))
        }
        _ => Ok(()),
    }
}
