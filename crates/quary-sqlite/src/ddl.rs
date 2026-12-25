//! What only the text of a `CREATE` statement says: SQLite's pragmas leave out checks, the names of
//! constraints, the expressions of generated columns and indexes, and all of a trigger.

use std::ops::Range;

use quary_core::schema::{Check, TriggerEvent, TriggerTiming};
use quary_core::split::{Flavor, Token, TokenKind, tokens};

/// The constraints of a `CREATE TABLE`. One without a name has an empty one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Constraints {
    pub primary_key: String,
    /// The columns and the name of each unique key.
    pub unique: Vec<(Vec<String>, String)>,
    /// The name of each foreign key, in the order they are written.
    pub foreign_keys: Vec<String>,
    pub checks: Vec<Check>,
    /// The name of each generated column with its expression.
    pub generated: Vec<(String, String)>,
    /// Whether one of them has an `ON CONFLICT` clause.
    pub on_conflict: bool,
}

/// The columns of a `CREATE INDEX` as written, without their direction, and its `WHERE` condition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexText {
    pub columns: Vec<String>,
    pub predicate: Option<String>,
}

/// The tokens of a statement without its comments.
pub struct Text<'a> {
    pub sql: &'a str,
    pub tokens: Vec<Token>,
}

impl<'a> Text<'a> {
    pub fn of(sql: &'a str) -> Text<'a> {
        let tokens = tokens(sql, Flavor::Sqlite)
            .filter(|token| token.kind != TokenKind::Comment)
            .collect();
        Text { sql, tokens }
    }

    pub fn text(&self, at: usize) -> &'a str {
        self.tokens.get(at).map_or("", |token| token.text(self.sql))
    }

    pub fn is_symbol(&self, at: usize, symbol: &str) -> bool {
        self.tokens.get(at).is_some_and(|token| token.kind == TokenKind::Symbol) && self.text(at) == symbol
    }

    /// The keyword at `at` in capitals, empty for a quoted name or anything else.
    pub fn word(&self, at: usize) -> String {
        match self.tokens.get(at) {
            Some(token) if token.kind == TokenKind::Word => token.text(self.sql).to_ascii_uppercase(),
            _ => String::new(),
        }
    }

    /// The parenthesis that closes the one at `open`, or the end.
    pub fn close(&self, open: usize) -> usize {
        let mut depth = 0_usize;
        for at in open..self.tokens.len() {
            if self.is_symbol(at, "(") {
                depth += 1;
            } else if self.is_symbol(at, ")") {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at;
                }
            }
        }
        self.tokens.len()
    }

    /// The first opening parenthesis from `at` on.
    pub fn open(&self, at: usize) -> Option<usize> {
        (at..self.tokens.len()).find(|&at| self.is_symbol(at, "("))
    }

    /// What stands between the parentheses that open at `open`, cut at its commas.
    pub fn items(&self, open: usize) -> Vec<Range<usize>> {
        let close = self.close(open);
        let mut items = Vec::new();
        let mut start = open + 1;
        let mut at = start;
        while at < close {
            if self.is_symbol(at, "(") {
                at = self.close(at);
            } else if self.is_symbol(at, ",") {
                items.push(start..at);
                start = at + 1;
            }
            at += 1;
        }
        items.push(start..close);
        items.retain(|item| !item.is_empty());
        items
    }

    /// The statement's text from the first token of `range` to its last.
    pub fn slice(&self, range: Range<usize>) -> &'a str {
        let last = range.end.min(self.tokens.len());
        match (
            self.tokens.get(range.start),
            last.checked_sub(1).and_then(|at| self.tokens.get(at)),
        ) {
            (Some(first), Some(last)) => self.sql.get(first.range.start..last.range.end).unwrap_or_default(),
            _ => "",
        }
    }

    pub fn name(&self, at: usize) -> String {
        unquoted(self.text(at))
    }

    /// The place after the number, the string or the blob at `at`. SQLite reads `1.5e-3` and `X'00'` as
    /// one token each, of which there are several here.
    pub fn literal(&self, at: usize) -> Option<usize> {
        let touches = |at: usize| match (
            at.checked_sub(1).and_then(|at| self.tokens.get(at)),
            self.tokens.get(at),
        ) {
            (Some(before), Some(token)) => before.range.end == token.range.start,
            _ => false,
        };
        let is = |at: usize, kind: TokenKind| self.tokens.get(at).is_some_and(|token| token.kind == kind);
        let is_number = |at: usize| is(at, TokenKind::Number) || self.is_symbol(at, ".");
        if is(at, TokenKind::String) {
            return Some(at + 1);
        }
        if self.word(at) == "X" && is(at + 1, TokenKind::String) && touches(at + 1) {
            return Some(at + 2);
        }
        if !is_number(at) {
            return None;
        }
        let signs_exponent = |at: usize| {
            let number = self.text(at - 1).to_ascii_lowercase();
            (self.is_symbol(at, "+") || self.is_symbol(at, "-")) && number.ends_with('e') && !number.starts_with("0x")
        };
        let mut end = at + 1;
        while touches(end) && (is_number(end) || signs_exponent(end)) {
            end += 1;
        }
        Some(end)
    }
}

/// A name as it is stored: without the quotes around it, each kind of which SQLite accepts.
pub fn unquoted(name: &str) -> String {
    let within = |open: char, close: char| name.strip_prefix(open).and_then(|rest| rest.strip_suffix(close));
    for quote in ['"', '`', '\''] {
        if let Some(inner) = within(quote, quote) {
            return inner.replace(&format!("{quote}{quote}"), &quote.to_string());
        }
    }
    within('[', ']').unwrap_or(name).to_owned()
}

pub fn constraints(create_table: &str) -> Constraints {
    let text = Text::of(create_table);
    let mut found = Constraints::default();
    let Some(open) = text.open(0) else { return found };
    for item in text.items(open) {
        read_item(&text, item, &mut found);
    }
    found
}

/// Reads one column or one constraint of the table, or several constraints: SQLite lets the comma
/// between them be left out.
fn read_item(text: &Text<'_>, item: Range<usize>, found: &mut Constraints) {
    let column = text.name(item.start);
    let mut name = String::new();
    let mut at = item.start;
    while at < item.end {
        if text.is_symbol(at, "(") {
            at = text.close(at) + 1;
            continue;
        }
        let opens = text.is_symbol(at + 1, "(");
        match text.word(at).as_str() {
            "CONSTRAINT" => {
                name = text.name(at + 1);
                at += 1;
            }
            "PRIMARY" => found.primary_key = std::mem::take(&mut name),
            "UNIQUE" => {
                let columns = if opens {
                    text.items(at + 1).iter().map(|item| text.name(item.start)).collect()
                } else {
                    vec![column.clone()]
                };
                found.unique.push((columns, std::mem::take(&mut name)));
            }
            "REFERENCES" => found.foreign_keys.push(std::mem::take(&mut name)),
            "CONFLICT" if text.word(at - 1) == "ON" => found.on_conflict = true,
            "CHECK" if opens => found.checks.push(Check {
                name: std::mem::take(&mut name),
                definition: text.slice(at..text.close(at + 1) + 1).to_owned(),
            }),
            "AS" if opens => {
                let expression = text.slice(at + 2..text.close(at + 1)).to_owned();
                found.generated.push((column.clone(), expression));
            }
            "NOT" | "NULL" | "DEFAULT" | "COLLATE" | "GENERATED" => name.clear(),
            _ => {}
        }
        at += 1;
    }
}

pub fn index(create_index: &str) -> IndexText {
    let text = Text::of(create_index);
    let on = (0..text.tokens.len()).find(|&at| text.word(at) == "ON");
    let Some(open) = on.and_then(|on| text.open(on)) else {
        return IndexText::default();
    };
    let columns = text
        .items(open)
        .into_iter()
        .map(|item| {
            let directed = matches!(text.word(item.end - 1).as_str(), "ASC" | "DESC");
            text.slice(item.start..item.end - usize::from(directed)).to_owned()
        })
        .collect();
    let after = text.close(open) + 1;
    let predicate = (text.word(after) == "WHERE").then(|| text.slice(after + 1..text.tokens.len()).to_owned());
    IndexText { columns, predicate }
}

/// When a trigger fires and on what. Without a word for it, that is before.
pub fn trigger(create_trigger: &str) -> Option<(TriggerTiming, TriggerEvent)> {
    let text = Text::of(create_trigger);
    let mut at = (0..text.tokens.len()).find(|&at| text.word(at) == "TRIGGER")? + 1;
    if text.word(at) == "IF" && text.word(at + 1) == "NOT" {
        at += 3;
    }
    at += if text.is_symbol(at + 1, ".") { 3 } else { 1 };
    let timing = match text.word(at).as_str() {
        "AFTER" => TriggerTiming::After,
        "INSTEAD" => TriggerTiming::InsteadOf,
        _ => TriggerTiming::Before,
    };
    at += match text.word(at).as_str() {
        "BEFORE" | "AFTER" => 1,
        "INSTEAD" => 2,
        _ => 0,
    };
    let event = match text.word(at).as_str() {
        "INSERT" => TriggerEvent::Insert,
        "UPDATE" => TriggerEvent::Update,
        "DELETE" => TriggerEvent::Delete,
        _ => return None,
    };
    Some((timing, event))
}

/// The schema of the table or view a trigger is on, where it is written, and its name.
pub fn trigger_table(create_trigger: &str) -> Option<(Option<String>, String)> {
    let text = Text::of(create_trigger);
    let trigger = (0..text.tokens.len()).find(|&at| text.word(at) == "TRIGGER")?;
    let on = (trigger..text.tokens.len()).find(|&at| text.word(at) == "ON")? + 1;
    text.tokens.get(on)?;
    Some(if text.is_symbol(on + 1, ".") {
        (Some(text.name(on)), text.name(on + 2))
    } else {
        (None, text.name(on))
    })
}

/// A default as an expression. SQLite takes a bare or double-quoted word there for a string, which it
/// would take for a column elsewhere. `None` for a default of `NULL`.
pub fn default_expression(default: &str) -> Option<String> {
    let text = Text::of(default);
    let [token] = text.tokens.as_slice() else {
        return Some(default.to_owned());
    };
    let is_string = match token.kind {
        TokenKind::QuotedIdentifier => true,
        TokenKind::Word => match text.word(0).as_str() {
            "NULL" => return None,
            "TRUE" | "FALSE" | "CURRENT_TIME" | "CURRENT_DATE" | "CURRENT_TIMESTAMP" => false,
            word => !word.starts_with("X'"),
        },
        _ => false,
    };
    Some(if is_string {
        crate::value::text_literal(&text.name(0))
    } else {
        default.to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_constraints_of_a_table_are_read_with_their_names() {
        let found = constraints(
            "CREATE TABLE \"child (x\" (a integer CONSTRAINT fk1 REFERENCES p, b CONSTRAINT nn NOT NULL CHECK (b <> ')'),\n\
             -- a comment, with a (\n c text DEFAULT 'x, y' UNIQUE,\n d GENERATED ALWAYS AS (a * (2 + b)) STORED,\n\
             \"e e\" as (lower(c)), CONSTRAINT pk PRIMARY KEY (a, b),\n\
             CONSTRAINT \"x y\" FOREIGN KEY (b, c) REFERENCES wr ON DELETE CASCADE\n\
             CONSTRAINT u2 UNIQUE ([c], \"e e\" DESC) CONSTRAINT ck CHECK (a > 0))",
        );
        assert_eq!(found.primary_key, "pk");
        assert_eq!(found.foreign_keys, ["fk1", "x y"]);
        assert_eq!(
            found.unique,
            [
                (vec!["c".to_owned()], String::new()),
                (vec!["c".to_owned(), "e e".to_owned()], "u2".to_owned())
            ]
        );
        let checks: Vec<(&str, &str)> = found
            .checks
            .iter()
            .map(|check| (check.name.as_str(), check.definition.as_str()))
            .collect();
        assert_eq!(checks, [("", "CHECK (b <> ')')"), ("ck", "CHECK (a > 0)")]);
        assert_eq!(
            found.generated,
            [
                ("d".to_owned(), "a * (2 + b)".to_owned()),
                ("e e".to_owned(), "lower(c)".to_owned())
            ]
        );
    }

    #[test]
    fn a_table_that_resolves_conflicts_itself_is_told_from_the_others() {
        for sql in [
            "CREATE TABLE t (a UNIQUE ON CONFLICT REPLACE)",
            "CREATE TABLE t (a, b, UNIQUE (a, b) on conflict ignore)",
            "CREATE TABLE t (a NOT NULL ON CONFLICT REPLACE DEFAULT 1)",
        ] {
            assert!(constraints(sql).on_conflict, "{sql}");
        }
        for sql in [
            "CREATE TABLE t (conflict text, \"on conflict\" UNIQUE)",
            "CREATE TABLE t (a DEFAULT 'ON CONFLICT REPLACE') -- ON CONFLICT REPLACE",
            "CREATE TABLE t (a REFERENCES p ON DELETE CASCADE)",
        ] {
            assert!(!constraints(sql).on_conflict, "{sql}");
        }
    }

    #[test]
    fn text_that_is_no_table_has_no_constraints() {
        for sql in [
            "",
            "CREATE TABLE t",
            "CREATE TABLE t (",
            "CREATE TABLE t (a CHECK (",
            "CREATE VIEW v AS SELECT 1",
        ] {
            let found = constraints(sql);
            assert!(found.foreign_keys.is_empty() && found.primary_key.is_empty(), "{sql}");
        }
    }

    #[test]
    fn the_columns_of_an_index_can_be_expressions() {
        let found =
            index("CREATE UNIQUE INDEX \"on (\" ON t (lower(\"a b\") DESC, c, d COLLATE NOCASE ASC) WHERE c > 0 AND d");
        assert_eq!(found.columns, ["lower(\"a b\")", "c", "d COLLATE NOCASE"]);
        assert_eq!(found.predicate.as_deref(), Some("c > 0 AND d"));
        assert_eq!(index("CREATE INDEX i ON t (a)").predicate, None);
        assert_eq!(index("CREATE INDEX i"), IndexText::default());
    }

    #[test]
    fn a_trigger_says_what_it_is_on() {
        for (sql, expected) in [
            (
                "CREATE TEMP TRIGGER t AFTER UPDATE OF \"on\", b ON main.[a b] BEGIN SELECT 1 FROM x JOIN y ON 1; END",
                Some((Some("main"), "a b")),
            ),
            ("CREATE TRIGGER t DELETE ON c BEGIN SELECT 1; END", Some((None, "c"))),
            ("CREATE TRIGGER t DELETE", None),
        ] {
            let expected =
                expected.map(|(schema, name): (Option<&str>, &str)| (schema.map(str::to_owned), name.to_owned()));
            assert_eq!(trigger_table(sql), expected, "{sql}");
        }
    }

    #[test]
    fn a_trigger_says_when_it_fires() {
        for (sql, expected) in [
            (
                "CREATE TRIGGER tr AFTER UPDATE OF c, d ON t BEGIN SELECT 1; END",
                Some((TriggerTiming::After, TriggerEvent::Update)),
            ),
            (
                "CREATE TRIGGER \"after\" delete on t begin select 1; end",
                Some((TriggerTiming::Before, TriggerEvent::Delete)),
            ),
            (
                "CREATE TRIGGER IF NOT EXISTS main.tr INSTEAD OF INSERT ON v BEGIN SELECT 1; END",
                Some((TriggerTiming::InsteadOf, TriggerEvent::Insert)),
            ),
            ("CREATE TRIGGER", None),
        ] {
            assert_eq!(trigger(sql), expected, "{sql}");
        }
    }

    #[test]
    fn a_literal_ends_where_sqlite_ends_it() {
        for (sql, rest) in [
            ("1.5e-3 x", "x"),
            (".5,", ","),
            ("7 -2", "- 2"),
            ("0x1e-2", "- 2"),
            ("X'00' x", "x"),
            ("'a''b' 'c'", "'c'"),
        ] {
            let text = Text::of(sql);
            let left: Vec<&str> = (text.literal(0).unwrap_or_default()..text.tokens.len())
                .map(|at| text.text(at))
                .collect();
            assert_eq!(left.join(" "), rest, "{sql}");
        }
        assert_eq!(Text::of("x").literal(0), None);
        assert_eq!(Text::of("").literal(0), None);
    }

    #[test]
    fn a_default_is_written_as_the_expression_it_means() {
        for (default, expected) in [
            ("'open'", Some("'open'")),
            ("-5", Some("-5")),
            ("1+2", Some("1+2")),
            ("CURRENT_TIMESTAMP", Some("CURRENT_TIMESTAMP")),
            ("open", Some("'open'")),
            ("\"it's\"", Some("'it''s'")),
            ("null", None),
            ("abs(1)", Some("abs(1)")),
        ] {
            assert_eq!(default_expression(default).as_deref(), expected, "{default}");
        }
    }
}
