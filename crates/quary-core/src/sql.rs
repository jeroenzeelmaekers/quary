//! SQL text helpers shared by the drivers and the app.

/// Whether `sql` is one statement a cursor can be declared for.
pub fn returns_rows(sql: &str) -> bool {
    let sql = sql.trim().trim_end_matches(';');
    if sql.contains(';') {
        return false;
    }
    let first = sql
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(first.as_str(), "select" | "with" | "values" | "table")
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_queries_go_through_a_cursor() {
        assert!(returns_rows("select 1"));
        assert!(returns_rows("  WITH t AS (SELECT 1) SELECT * FROM t;"));
        assert!(returns_rows("VALUES (1), (2)"));
        assert!(returns_rows("table orders"));
        assert!(!returns_rows("update orders set total = 0"));
        assert!(!returns_rows("select 1; select 2"));
        assert!(!returns_rows("selection"));
        assert!(!returns_rows(""));
    }

    #[test]
    fn identifiers_are_quoted_with_embedded_quotes_doubled() {
        assert_eq!(quote_ident("orders"), "\"orders\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
    }
}
