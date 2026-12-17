use crate::split::{Flavor, split};

const SCHEMA_CHANGING: [&str; 7] = ["create", "alter", "drop", "comment", "rename", "import", "do"];

/// Whether running `sql` may change what the catalog describes, so a cached schema is stale.
/// Judged from each statement's first keyword; an anonymous code block counts, since it often
/// holds DDL.
pub fn changes_schema(sql: &str, flavor: Flavor) -> bool {
    split(sql, flavor).iter().any(|statement| {
        statement
            .first_keyword(sql)
            .is_some_and(|word| SCHEMA_CHANGING.iter().any(|k| word.eq_ignore_ascii_case(k)))
    })
}
