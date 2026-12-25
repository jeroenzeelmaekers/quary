//! The end of a `COPY … FROM stdin` that the server refused before it read a row.
//!
//! The client library sends one `Sync` with the statement and one after the rows, and the server takes the
//! first for a part of the rows. When it refuses before it reads any, it answers both. The library has no
//! place for the second answer: it gives up on the connection, and when that answer comes in together with
//! the refusal, it drops the refusal too.

use std::time::Duration;

use postgres::error::SqlState;
use quary_core::error::DbError;

/// How long after the server took a `COPY` its end is held back, so that a refusal at once is in before the
/// second `Sync` is sent.
pub const EARLY_REFUSAL: Duration = Duration::from_millis(5);

/// The client library's error for an answer to nothing it asked.
const ONE_ANSWER_TOO_MANY: &str = "unexpected message from server";

/// What the end of a `COPY` that failed says. One answer too many tells for certain that the server refused
/// it and kept nothing, though not why, so it is told as a refusal and not as a lost connection.
pub fn refusal(err: DbError) -> DbError {
    if err.sqlstate.is_some() || err.message != ONE_ANSWER_TOO_MANY {
        return err;
    }
    DbError {
        detail: Some(
            "What the server said about it was lost. A trigger that runs once before the statement can \
             refuse it this early."
                .to_owned(),
        ),
        sqlstate: Some(SqlState::INTERNAL_ERROR.code().to_owned()),
        ..DbError::new("the server refused the COPY before it read a row, and saved none of them")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_refused_before_its_first_row_is_an_answer_and_a_lost_connection_is_not() {
        let refused = refusal(DbError::new(ONE_ANSWER_TOO_MANY));
        assert!(refused.message.contains("refused") && refused.sqlstate.is_some());
        let lost = DbError::new("connection closed");
        assert_eq!(refusal(lost.clone()), lost);
        let said = DbError {
            sqlstate: Some("P0001".to_owned()),
            ..DbError::new(ONE_ANSWER_TOO_MANY)
        };
        assert_eq!(refusal(said.clone()), said);
    }
}
