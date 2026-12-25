//! SQL text helpers shared by the drivers and the app.

use crate::split::{Syntax, TokenKind, split, tokens};

/// Whether `sql` is one query a cursor can be declared for: a `SELECT`, `WITH`, `VALUES` or
/// `TABLE` that returns rows and changes no data, not even through a `WITH` query.
pub fn is_cursor_query(sql: &str, syntax: impl Into<Syntax>) -> bool {
    let statements = split(sql, syntax);
    let [statement] = statements.as_slice() else {
        return false;
    };
    let keyword = statement.first_keyword(sql).map(str::to_ascii_lowercase);
    statement.returns_rows
        && !statement.modifies_data
        && !statement.unterminated
        && matches!(keyword.as_deref(), Some("select" | "with" | "values" | "table"))
}

/// How a statement ends the transaction it runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionEnd {
    /// `COMMIT`, `END` or `PREPARE TRANSACTION`: until the server answers, nobody knows whether
    /// its changes are saved.
    Saves,
    /// `ROLLBACK` or `ABORT`, but not `ROLLBACK TO` a savepoint, which goes on.
    RollsBack,
}

/// How the statement `sql` ends the transaction around it, when it does.
pub fn transaction_end(sql: &str, syntax: impl Into<Syntax>) -> Option<TransactionEnd> {
    let mut words = tokens(sql, syntax)
        .filter(|token| token.kind != TokenKind::Comment)
        .map(|token| token.text(sql).to_ascii_uppercase());
    let first = words.next()?;
    let second = words.next();
    let after_noise = match second.as_deref() {
        Some("WORK" | "TRANSACTION") => words.next(),
        _ => second.clone(),
    };
    match (first.as_str(), second.as_deref(), after_noise.as_deref()) {
        ("COMMIT" | "ROLLBACK", Some("PREPARED"), _) | ("ROLLBACK", _, Some("TO")) => None,
        ("COMMIT" | "END", ..) | ("PREPARE", Some("TRANSACTION"), _) => Some(TransactionEnd::Saves),
        ("ROLLBACK" | "ABORT", ..) => Some(TransactionEnd::RollsBack),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::split::Flavor;

    #[test]
    fn a_statement_that_ends_its_transaction_is_told_by_its_words() {
        let end = |sql| transaction_end(sql, Flavor::Postgres);
        for sql in [
            "COMMIT",
            "commit work;",
            "-- done\nEnd transaction",
            "COMMIT AND CHAIN",
            "PREPARE TRANSACTION 'orders'",
        ] {
            assert_eq!(end(sql), Some(TransactionEnd::Saves), "{sql}");
        }
        for sql in ["ROLLBACK", "abort", "ROLLBACK TRANSACTION", "rollback /* all */ work"] {
            assert_eq!(end(sql), Some(TransactionEnd::RollsBack), "{sql}");
        }
        for sql in [
            "ROLLBACK TO SAVEPOINT a",
            "ROLLBACK WORK TO a",
            "COMMIT PREPARED 'orders'",
            "ROLLBACK PREPARED 'orders'",
            "PREPARE q AS SELECT 1",
            "SELECT 'COMMIT'",
            "BEGIN",
            "",
        ] {
            assert_eq!(end(sql), None, "{sql}");
        }
    }

    #[test]
    fn only_single_queries_that_change_nothing_go_through_a_cursor() {
        let pg = |sql| is_cursor_query(sql, Flavor::Postgres);
        assert!(pg("select 1"));
        assert!(pg("  WITH t AS (SELECT 1) SELECT * FROM t;"));
        assert!(pg("VALUES (1), (2)"));
        assert!(pg("table orders"));
        assert!(pg("(select 1) union (select 2)"));
        assert!(pg("select 1; -- done"));
        assert!(pg("select $$;$$"));
        assert!(!pg("update orders set total = 0"));
        assert!(!pg("select 1; select 2"));
        assert!(!pg("selection"));
        assert!(!pg(""));
        assert!(!pg("show search_path"));
        assert!(!pg("explain select 1"));
        assert!(!pg("insert into t values (1) returning id"));
        assert!(!pg("select * into backup from t"));
        assert!(!pg("select 'open"));
    }

    #[test]
    fn a_with_query_that_changes_data_is_not_read_through_a_cursor() {
        let sql = "WITH x AS (INSERT INTO t VALUES (1) RETURNING *) SELECT * FROM x";
        assert!(!is_cursor_query(sql, Flavor::Postgres));
    }
}
