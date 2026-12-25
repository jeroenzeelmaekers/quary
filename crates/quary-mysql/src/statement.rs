//! What the text of a statement says about it, before the server has read it.

use quary_core::split::{Syntax, TokenKind, split, tokens};
use quary_core::sql::{TransactionEnd, is_cursor_query, transaction_end};

/// What Quary goes by before it sends a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Statement {
    /// One query that changes nothing, so its rows can be left unread.
    pub is_query: bool,
    pub is_call: bool,
    /// Whether the session's settings must be asked for after it, which is after every statement that is not
    /// known to leave them alone. One in a `/*! … */` has no keyword to tell.
    pub may_set: bool,
    pub end: Option<TransactionEnd>,
}

/// The first words of statements that leave the session's settings as they are. A procedure sets back what it
/// changed of `sql_mode` when it returns.
const LEAVE_SETTINGS: [&str; 26] = [
    "SELECT",
    "WITH",
    "TABLE",
    "VALUES",
    "INSERT",
    "REPLACE",
    "UPDATE",
    "DELETE",
    "CALL",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "RENAME",
    "START",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "RELEASE",
    "USE",
    "SHOW",
    "EXPLAIN",
    "DESCRIBE",
    "DESC",
    "ANALYZE",
    "LOCK",
];

impl Statement {
    pub fn read(sql: &str, syntax: Syntax) -> Statement {
        let statements = split(sql, syntax);
        let keyword = statements.first().and_then(|statement| statement.first_keyword(sql));
        let is = |word: &str| keyword.is_some_and(|keyword| keyword.eq_ignore_ascii_case(word));
        Statement {
            is_query: is_cursor_query(sql, syntax),
            is_call: is("CALL"),
            may_set: !LEAVE_SETTINGS.iter().any(|word| is(word)),
            end: transaction_end(sql, syntax),
        }
    }
}

/// The names in `sql` that stand before a parenthesis, as a function's does.
pub(crate) fn called_names(sql: &str, syntax: Syntax) -> Vec<String> {
    let tokens: Vec<_> = tokens(sql, syntax)
        .filter(|token| token.kind != TokenKind::Comment)
        .collect();
    let mut names: Vec<String> = tokens
        .windows(2)
        .filter(|pair| pair[1].text(sql) == "(")
        .filter_map(|pair| match pair[0].kind {
            TokenKind::Word => Some(pair[0].text(sql).to_owned()),
            TokenKind::QuotedIdentifier => Some(unquoted(pair[0].text(sql))),
            _ => None,
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

fn unquoted(name: &str) -> String {
    for (quote, twice) in [("`", "``"), ("\"", "\"\"")] {
        if let Some(inner) = name.strip_prefix(quote).and_then(|name| name.strip_suffix(quote)) {
            return inner.replace(twice, quote);
        }
    }
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use quary_core::split::Flavor;

    use super::*;

    #[test]
    fn a_statement_says_whether_it_can_be_cut_and_what_it_may_set() {
        let read = |sql| Statement::read(sql, Flavor::MySql.into());
        for sql in [
            "SELECT 1",
            "-- all\nselect * from t;",
            "TABLE t",
            "WITH a AS (SELECT 1) SELECT * FROM a",
        ] {
            assert!(read(sql).is_query && !read(sql).may_set, "{sql}");
        }
        for sql in [
            "CALL p()",
            "SHOW TABLES",
            "DELETE FROM t RETURNING id",
            "EXPLAIN SELECT 1",
            "SELECT 1 INTO @a",
        ] {
            assert!(!read(sql).is_query, "{sql}");
        }
        for sql in [
            "SET sql_mode = ''",
            "/*!40101 SET NAMES latin1 */",
            "execute s",
            "BEGIN NOT ATOMIC SET sql_mode = 'ANSI_QUOTES'; END",
        ] {
            assert!(read(sql).may_set, "{sql}");
        }
        assert!(read("call p()").is_call);
        assert_eq!(read("COMMIT").end, Some(TransactionEnd::Saves));
    }

    #[test]
    fn a_function_is_known_by_the_parenthesis_after_its_name() {
        let sql = "SELECT wr(id), db.`odd``name` /* x */ (1), 'no(' FROM t WHERE wr (2) > 1 AND later";
        assert_eq!(called_names(sql, Flavor::MySql.into()), ["odd`name", "wr"]);
        assert!(called_names("SELECT id FROM t", Flavor::MySql.into()).is_empty());
        let ansi_quotes = Syntax {
            ansi_quotes: true,
            ..Flavor::MySql.into()
        };
        assert_eq!(called_names(r#"SELECT "a""b"(1)"#, ansi_quotes), ["a\"b"]);
    }
}
