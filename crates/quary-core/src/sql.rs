//! SQL text helpers shared by the drivers and the app.

use crate::split::{Flavor, split};

/// Whether `sql` is one query a cursor can be declared for: a `SELECT`, `WITH`, `VALUES` or
/// `TABLE` that returns rows and changes no data, not even through a `WITH` query.
pub fn is_cursor_query(sql: &str, flavor: Flavor) -> bool {
    let statements = split(sql, flavor);
    let [statement] = statements.as_slice() else {
        return false;
    };
    let keyword = statement.first_keyword(sql).map(str::to_ascii_lowercase);
    statement.returns_rows
        && !statement.modifies_data
        && !statement.unterminated
        && matches!(keyword.as_deref(), Some("select" | "with" | "values" | "table"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
