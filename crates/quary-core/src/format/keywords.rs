//! Which words are keywords wherever they stand unquoted, and which only beside another word.

const RESERVED: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "between",
    "case",
    "check",
    "collate",
    "constraint",
    "create",
    "default",
    "delete",
    "distinct",
    "drop",
    "else",
    "except",
    "exists",
    "foreign",
    "from",
    "group",
    "having",
    "in",
    "index",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "limit",
    "not",
    "null",
    "on",
    "or",
    "order",
    "primary",
    "references",
    "select",
    "set",
    "table",
    "then",
    "to",
    "union",
    "unique",
    "update",
    "using",
    "values",
    "when",
    "where",
];

const STARTS: &[&str] = &[
    "abort",
    "analyze",
    "attach",
    "begin",
    "call",
    "checkpoint",
    "cluster",
    "comment",
    "commit",
    "copy",
    "deallocate",
    "declare",
    "desc",
    "describe",
    "detach",
    "discard",
    "do",
    "end",
    "execute",
    "explain",
    "fetch",
    "grant",
    "import",
    "kill",
    "listen",
    "load",
    "lock",
    "merge",
    "notify",
    "pragma",
    "prepare",
    "reassign",
    "refresh",
    "reindex",
    "release",
    "rename",
    "replace",
    "reset",
    "revoke",
    "rollback",
    "savepoint",
    "show",
    "start",
    "truncate",
    "unlisten",
    "use",
    "vacuum",
    "with",
];

const MODIFIERS: &[&str] = &[
    "global",
    "local",
    "materialized",
    "or",
    "recursive",
    "replace",
    "temp",
    "temporary",
    "unique",
    "unlogged",
    "virtual",
];

const OBJECTS: &[&str] = &[
    "aggregate",
    "database",
    "domain",
    "event",
    "extension",
    "function",
    "index",
    "policy",
    "procedure",
    "role",
    "rule",
    "schema",
    "sequence",
    "table",
    "trigger",
    "type",
    "user",
    "view",
];

/// Reserved in MySQL and SQLite, so an unquoted one never names anything whose case a client sees.
/// Postgres lets a few of them name a column, but folds those to lower case.
pub(super) fn is_reserved(word: &str) -> bool {
    RESERVED.contains(&word)
}

/// Words that are keywords as the first of a statement, beside the reserved ones.
pub(super) fn starts_statement(word: &str) -> bool {
    STARTS.contains(&word)
}

/// Whether both words are keywords when the second follows the first.
pub(super) fn is_pair(first: &str, second: &str) -> bool {
    match first {
        "add" | "drop" | "alter" => second == "column",
        "after" | "before" => matches!(second, "insert" | "update" | "delete" | "truncate"),
        "analyze" | "lock" => second == "table",
        "begin" | "start" => second == "transaction",
        "check" => second == "option",
        "delete" | "update" => matches!(second, "cascade" | "restrict"),
        "each" => matches!(second, "row" | "statement"),
        "execute" => matches!(second, "function" | "procedure"),
        "explain" => second == "analyze",
        "for" => matches!(second, "each" | "update" | "share"),
        "force" | "ignore" | "use" => second == "index",
        "group" | "order" | "partition" => second == "by",
        "insert" => second == "ignore",
        "instead" => second == "of",
        "merge" | "replace" => second == "into",
        "not" => matches!(second, "matched" | "materialized"),
        "on" => matches!(second, "delete" | "update"),
        "primary" | "foreign" => second == "key",
        "rename" => matches!(second, "to" | "column"),
        "skip" => second == "locked",
        "when" => second == "matched",
        "with" => matches!(second, "check" | "ordinality" | "ties"),
        "within" => second == "group",
        _ => false,
    }
}

/// Words that may stand between `CREATE`, `DROP` or `ALTER` and the kind of object.
pub(super) fn modifies_object(word: &str) -> bool {
    MODIFIERS.contains(&word)
}

pub(super) fn is_object(word: &str) -> bool {
    OBJECTS.contains(&word)
}

/// Words a query or a write starts with.
pub(super) fn is_verb(word: &str) -> bool {
    matches!(word, "select" | "values" | "table" | "with") || writes(word)
}

pub(super) fn writes(word: &str) -> bool {
    matches!(word, "insert" | "update" | "delete" | "merge" | "replace")
}

/// Words that come before `JOIN`.
pub(super) fn qualifies_join(word: &str) -> bool {
    matches!(
        word,
        "left" | "right" | "inner" | "outer" | "cross" | "full" | "natural"
    )
}

/// Words the body of a routine may start with, for one that is no string. `COMMENT` and `TABLE`
/// also stand among the properties before it.
pub(super) fn starts_routine_body(word: &str) -> bool {
    match word {
        "comment" | "table" => false,
        "alter" | "case" | "create" | "drop" | "if" | "loop" | "repeat" | "return" | "while" => true,
        _ => is_verb(word) || starts_statement(word),
    }
}

/// Words after the arguments of a `CREATE FUNCTION` that say how it behaves.
pub(super) fn describes_routine(word: &str) -> bool {
    matches!(
        word,
        "deterministic" | "immutable" | "leakproof" | "stable" | "strict" | "volatile"
    )
}

pub(super) fn matches_pattern(word: &str) -> bool {
    matches!(word, "like" | "ilike" | "rlike" | "regexp" | "glob")
}
