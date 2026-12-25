//! Where the transaction of a session stands, which the client library does not pass on, and which
//! backend holds it.

use postgres::error::SqlState;
use quary_core::driver::{Finish, Transaction};
use quary_core::error::DbError;
use quary_core::split::{Flavor, split};
use quary_core::sql::TransactionEnd;

use super::{PgSession, describe, escapes, is_cancelled, rows};
use crate::cancel::Holder;
use crate::connect::CONNECT_TIMEOUT;
use crate::server::Family;

/// Where a cancel request that comes after its statement ended may land without failing the
/// transaction: a statement that waits for it after a savepoint.
const SAVEPOINT: &str = "SAVEPOINT quary_stop";
const CATCH_CANCEL: &str = "SELECT pg_sleep(1)";
const CAUGHT_CANCEL: &str = "ROLLBACK TO SAVEPOINT quary_stop";
const RELEASE_SAVEPOINT: &str = "RELEASE SAVEPOINT quary_stop";

/// Asks whether a transaction is open without taking its snapshot, since a script may still set the
/// isolation level, import a snapshot or lock tables before its first query. The two statements of
/// [`MARK_TRANSACTION`] share a transaction of their own when none is open, which takes the mark
/// with it and spares the server a warning, so the mark is still there only in an open one. The second
/// answers how the session reads quotes, for `Session::syntax`.
const MARK_TRANSACTION: &str = "SET LOCAL quary.open = 'on'; SHOW standard_conforming_strings";
const SHOW_MARK: &str = "SHOW quary.open";

/// Whether a transaction is open, and which: the backend that holds it and when it began, written
/// the same whatever the script set `DateStyle` or `TimeZone` to. A query, so it takes the
/// transaction's snapshot: only for one that has it. Last, how the session reads quotes.
const ASK_TRANSACTION: &str = "SELECT transaction_timestamp() <> statement_timestamp(), pg_backend_pid(), \
    to_char(transaction_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US'), \
    current_setting('standard_conforming_strings')";

/// The first words of statements for which the server takes a snapshot before anything else, so a
/// query right before or after one changes nothing. `LOCK`, `SET` and what controls a transaction
/// are not among them. After one that is left out, the state costs another round trip, and during
/// one that comes first in its transaction, nobody knows yet which backend holds it: a disconnect
/// can then only cancel the statement.
const TAKE_SNAPSHOT: [&str; 21] = [
    "SELECT", "WITH", "VALUES", "TABLE", "INSERT", "UPDATE", "DELETE", "MERGE", "EXPLAIN", "CALL", "DO", "CREATE",
    "ALTER", "DROP", "TRUNCATE", "COPY", "REFRESH", "REINDEX", "CLUSTER", "ANALYZE", "EXECUTE",
];

/// Tells whether the server ends statements by itself, with the same code as for a cancel request.
const SHOW_STATEMENT_TIMEOUT: &str = "SHOW statement_timeout";

/// CockroachDB answers `NoTxn` outside a transaction, and refuses in a failed one.
const COCKROACH_STATUS: &str = "SHOW transaction_status";
const NO_TRANSACTION: &str = "NoTxn";

impl PgSession {
    /// Where a cancelled run left the transaction it ran in, once its cancel requests can no longer
    /// reach a later statement: one stopped the run and the others have gone out, or they have
    /// landed in a savepoint. `None` when the connection was lost.
    pub(super) fn transaction_after_cancel(
        &mut self,
        finish: &Result<Finish, DbError>,
        has_snapshot: bool,
    ) -> Option<Transaction> {
        let requests = self.runs.wait_for_requests(CONNECT_TIMEOUT);
        if !finish.as_ref().err().is_some_and(is_cancelled) {
            let client = self.client.as_mut()?;
            match client.batch_execute(SAVEPOINT) {
                Ok(()) => {
                    for _ in 0..requests {
                        let _ = client.batch_execute(CATCH_CANCEL);
                        let _ = client.batch_execute(CAUGHT_CANCEL);
                    }
                    let _ = client.batch_execute(RELEASE_SAVEPOINT);
                }
                Err(err) if err.code() == Some(&SqlState::NO_ACTIVE_SQL_TRANSACTION) => {
                    self.client = None;
                    return Some(Transaction::Idle);
                }
                Err(_) => {}
            }
        }
        let left = self.transaction(has_snapshot);
        if left == Some(Transaction::Idle) && self.server.family == Family::Cockroach {
            self.client = None;
        }
        left
    }

    /// Where the transaction stands now, `None` when the server could not be asked. A question that
    /// fails, as when it times out, fails the transaction too, which only a second one shows.
    pub(super) fn transaction(&mut self, has_snapshot: bool) -> Option<Transaction> {
        self.ask_transaction(has_snapshot)
            .or_else(|| self.ask_transaction(has_snapshot))
    }

    /// A failed transaction refuses to answer, however it is asked.
    fn ask_transaction(&mut self, has_snapshot: bool) -> Option<Transaction> {
        let open = if has_snapshot {
            self.in_transaction()
        } else {
            self.is_marked()
        };
        match open {
            Ok(true) => Some(Transaction::Open),
            Ok(false) => Some(Transaction::Idle),
            Err(err) if err.sqlstate.as_deref() == Some(SqlState::IN_FAILED_SQL_TRANSACTION.code()) => {
                Some(Transaction::Failed)
            }
            Err(_) => None,
        }
    }

    /// Whether a transaction is open, by a mark that only lives inside one.
    fn is_marked(&mut self) -> Result<bool, DbError> {
        if !self.server.names_backends() {
            return self.in_transaction();
        }
        let answer = self.query(MARK_TRANSACTION)?;
        self.escapes = answer.first().and_then(|row| escapes(row.get(0)));
        let open = match self.client()?.simple_query(SHOW_MARK) {
            Ok(messages) => rows(messages).first().and_then(|row| row.get(0)) == Some("on"),
            Err(err) if err.code() == Some(&SqlState::UNDEFINED_OBJECT) => false,
            Err(err) => return Err(describe(err)),
        };
        if !open {
            self.runs.state().holder = None;
        }
        Ok(open)
    }

    /// Learns which backend holds the open transaction before the first statement that may keep it
    /// busy, so it can be ended meanwhile.
    pub(super) fn know_holder(&mut self, takes_snapshot: bool) -> Result<(), DbError> {
        let is_known = self.runs.state().holder.is_some();
        if takes_snapshot && !is_known && self.server.names_backends() && self.transaction == Transaction::Open {
            self.in_transaction()?;
        }
        Ok(())
    }

    /// Whether the connection of a run that was cancelled outside a transaction can be used again,
    /// with the settings it has: its one request has landed, on the run or on a statement that waits
    /// for it, and no transaction is left. A statement timeout looks the same as a request, so with
    /// one nobody can tell. Nor can they on CockroachDB and Redshift, whose requests are not known to
    /// land in order. A shared session has no settings to keep, and a pooler may give the question
    /// another backend.
    pub(super) fn outlasts_cancel(&mut self, finish: &Result<Finish, DbError>) -> bool {
        if self.is_shared || !self.server.names_backends() || self.runs.wait_for_requests(CONNECT_TIMEOUT) != 1 {
            return false;
        }
        let answered = finish.as_ref().err().is_some_and(is_cancelled);
        let landed = match self.query(SHOW_STATEMENT_TIMEOUT) {
            Ok(rows) if rows.first().and_then(|row| row.get(0)) != Some("0") => false,
            Ok(_) => answered || self.query(CATCH_CANCEL).err().as_ref().is_some_and(is_cancelled),
            Err(err) => is_cancelled(&err),
        };
        landed && self.transaction(true) == Some(Transaction::Idle)
    }

    /// Whether a transaction the script began is open, which a query's cursor joins instead of
    /// committing it: outside one, each statement starts a transaction of its own.
    pub(super) fn in_transaction(&mut self) -> Result<bool, DbError> {
        match self.server.family {
            Family::Cockroach => {
                let rows = self.query(COCKROACH_STATUS)?;
                return Ok(rows.first().and_then(|row| row.get(0)) != Some(NO_TRANSACTION));
            }
            Family::Redshift => return Ok(self.transaction != Transaction::Idle),
            Family::Postgres | Family::Spread => {}
        }
        let rows = self.query(ASK_TRANSACTION)?;
        let field = |i| rows.first().and_then(|row| row.get(i));
        self.escapes = escapes(field(3));
        let open = field(0) == Some("t");
        let holder = field(1).and_then(|pid| pid.parse::<i32>().ok()).zip(field(2));
        self.runs.state().holder = holder.filter(|_| open).map(|(pid, began)| Holder {
            pid,
            began: began.to_owned(),
        });
        Ok(open)
    }
}

/// Whether the server answers a statement that would save the transaction by rolling it back,
/// without an error: it does when the transaction failed.
pub(super) fn rolls_back(transaction: Transaction, end: Option<TransactionEnd>) -> bool {
    transaction == Transaction::Failed && end == Some(TransactionEnd::Saves)
}

/// Whether `sql` is one statement that takes the transaction's snapshot by itself.
pub(super) fn takes_snapshot(sql: &str) -> bool {
    let statements = split(sql, Flavor::Postgres);
    let [statement] = statements.as_slice() else {
        return false;
    };
    let keyword = statement.first_keyword(sql);
    keyword.is_some_and(|word| TAKE_SNAPSHOT.iter().any(|taker| word.eq_ignore_ascii_case(taker)))
}

/// Where Redshift's transaction stands after `sql`, by the statement alone: it has nothing to ask it
/// with. An error fails the open transaction, and `TRUNCATE` commits it.
pub(super) fn follow(before: Transaction, sql: &str, end: Option<TransactionEnd>, failed: bool) -> Transaction {
    if failed {
        return match before {
            Transaction::Idle => Transaction::Idle,
            Transaction::Open | Transaction::Failed => Transaction::Failed,
        };
    }
    let statements = split(sql, Flavor::Postgres);
    let keyword = statements.first().and_then(|statement| statement.first_keyword(sql));
    let is = |word: &str| keyword.is_some_and(|keyword| keyword.eq_ignore_ascii_case(word));
    if end.is_some() || is("TRUNCATE") {
        Transaction::Idle
    } else if is("BEGIN") || is("START") {
        Transaction::Open
    } else {
        before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::sql::transaction_end;

    #[test]
    fn only_saving_a_failed_transaction_rolls_it_back_instead() {
        let answer = |transaction, sql| rolls_back(transaction, transaction_end(sql, Flavor::Postgres));
        for sql in [
            "COMMIT",
            "-- done\nEnd work",
            "COMMIT AND CHAIN",
            "prepare transaction 'orders'",
        ] {
            assert!(answer(Transaction::Failed, sql), "{sql}");
            assert!(!answer(Transaction::Open, sql), "{sql}");
        }
        for sql in [
            "ROLLBACK",
            "PREPARE q AS SELECT 1",
            "COMMENT ON TABLE t IS 'commit'",
            "",
        ] {
            assert!(!answer(Transaction::Failed, sql), "{sql}");
        }
    }

    #[test]
    fn nothing_that_may_come_before_a_transactions_first_query_is_taken_for_one() {
        for sql in [
            "BEGIN",
            "START TRANSACTION",
            "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "SET TRANSACTION SNAPSHOT '00000003-0000001B-1'",
            "SHOW transaction_isolation",
            "LOCK TABLE orders",
            "SAVEPOINT a",
            "COMMIT AND CHAIN",
            "BEGIN; SELECT 1",
            "SELECT 1; COMMIT AND CHAIN",
            "",
        ] {
            assert!(!takes_snapshot(sql), "{sql}");
        }
        for sql in [
            "select 1",
            "-- all\nUPDATE t SET a = 1",
            "WITH x AS (SELECT 1) TABLE x",
            "COPY orders FROM '/tmp/orders.csv'",
            "REFRESH MATERIALIZED VIEW totals",
            "REINDEX TABLE orders",
            "CLUSTER orders",
            "ANALYZE orders",
            "EXECUTE monthly(1)",
        ] {
            assert!(takes_snapshot(sql), "{sql}");
        }
    }

    #[test]
    fn redshift_s_transaction_is_followed_by_its_statements() {
        use Transaction::{Failed, Idle, Open};
        for (before, sql, failed, after) in [
            (Idle, "SELECT 1", false, Idle),
            (Idle, "SELECT nope", true, Idle),
            (Idle, "begin read write", false, Open),
            (Idle, "START TRANSACTION", false, Open),
            (Open, "INSERT INTO t VALUES (1)", false, Open),
            (Open, "INSERT INTO t VALUES ('x')", true, Failed),
            (Open, "TRUNCATE t", false, Idle),
            (Open, "END", false, Idle),
            (Failed, "SELECT 1", true, Failed),
            (Failed, "ROLLBACK", false, Idle),
        ] {
            let end = transaction_end(sql, Flavor::Postgres);
            assert_eq!(follow(before, sql, end, failed), after, "{before:?}, then {sql}");
        }
    }
}
