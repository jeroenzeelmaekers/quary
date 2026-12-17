use crate::split::{Flavor, split};

const SCHEMA_CHANGING: [&str; 8] = ["create", "alter", "drop", "comment", "rename", "import", "do", "call"];
const EXPLAIN_OPTIONS: [&str; 3] = ["analyze", "analyse", "verbose"];

/// Whether running `sql` may change what the catalog describes, so a cached schema is stale.
/// Judged from each statement's first keyword; anonymous code blocks and procedure calls count,
/// since they often hold DDL, and so does an `EXPLAIN ANALYZE` that runs a schema change.
pub fn changes_schema(sql: &str, flavor: Flavor) -> bool {
    split(sql, flavor).iter().any(|statement| {
        let Some(keyword) = statement.first_keyword(sql) else {
            return false;
        };
        if keyword.eq_ignore_ascii_case("explain") {
            return explained_changes_schema(statement.text(sql));
        }
        is_schema_changing(keyword)
    })
}

fn is_schema_changing(word: &str) -> bool {
    SCHEMA_CHANGING.iter().any(|k| word.eq_ignore_ascii_case(k))
}

fn explained_changes_schema(text: &str) -> bool {
    let rest = text.get("explain".len()..).unwrap_or_default().trim_start();
    let (options, statement) = match rest.strip_prefix('(') {
        Some(inside) => inside.split_once(')').unwrap_or((inside, "")),
        None => ("", rest),
    };
    let mut analyzes = words(options).any(is_analyze);
    for word in words(statement) {
        if !EXPLAIN_OPTIONS.iter().any(|o| word.eq_ignore_ascii_case(o)) {
            return analyzes && is_schema_changing(word);
        }
        analyzes |= is_analyze(word);
    }
    false
}

fn is_analyze(word: &str) -> bool {
    word.eq_ignore_ascii_case("analyze") || word.eq_ignore_ascii_case("analyse")
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
}
