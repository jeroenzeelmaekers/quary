//! The sizes of column types, the only numbers a statement that names a secret keeps.

use std::ops::Range;

use super::{Reading, Statement};

/// The types that take a length, a precision or a scale.
const SIZED_TYPES: [&str; 28] = [
    "BIGINT",
    "BINARY",
    "BIT",
    "BPCHAR",
    "CHAR",
    "CHARACTER",
    "DATETIME",
    "DATETIME2",
    "DEC",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "INT",
    "INTEGER",
    "INTERVAL",
    "MEDIUMINT",
    "NATIONAL",
    "NCHAR",
    "NUMERIC",
    "NVARCHAR",
    "SMALLINT",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TINYINT",
    "VARBINARY",
    "VARBIT",
    "VARCHAR",
];

impl Statement<'_> {
    /// The numbers in the types of the columns a `CREATE TABLE` or `ALTER TABLE` defines, such as
    /// the one in `varchar(255)`, in order. They are no values, so they are kept.
    pub(super) fn type_sizes(&self) -> Vec<usize> {
        let mut sizes = Vec::new();
        let creates = self.word(self.first, &["CREATE"]);
        if self.reading != Reading::Script || !(creates || self.word(self.first, &["ALTER"])) {
            return sizes;
        }
        let mut at = self.first + 1;
        while creates && self.word(at, &["GLOBAL", "LOCAL", "TEMP", "TEMPORARY", "UNLOGGED"]) {
            at += 1;
        }
        if !self.word(at, &["TABLE"]) {
            return sizes;
        }
        at += 1;
        while self.word(at, &["IF", "NOT", "EXISTS", "ONLY"]) {
            at += 1;
        }
        while self.symbol(at + 1, ".") {
            at += 2;
        }
        at += 1;
        if creates {
            if !self.symbol(at, "(") {
                return sizes;
            }
            at += 1;
        }
        let mut depth = 0_usize;
        let mut starts = true;
        while at < self.pieces.len() {
            if starts {
                let kind = if creates { Some(at + 1) } else { self.changed_type(at) };
                sizes.extend(kind.map(|kind| self.sizes_of_type(kind)).unwrap_or_default());
            }
            starts = depth == 0 && self.symbol(at, ",");
            if self.symbol(at, "(") {
                depth += 1;
            } else if self.symbol(at, ")") {
                let Some(outside) = depth.checked_sub(1) else { break };
                depth = outside;
            }
            at += 1;
        }
        sizes
    }

    /// Where the type starts in the `ADD COLUMN` or `ALTER COLUMN` at `at`.
    fn changed_type(&self, at: usize) -> Option<usize> {
        let adds = self.word(at, &["ADD"]);
        if !adds && !self.word(at, &["ALTER"]) {
            return None;
        }
        let mut name = at + 1;
        while self.word(name, &["COLUMN", "IF", "NOT", "EXISTS"]) {
            name += 1;
        }
        let mut kind = name + 1;
        if adds {
            return Some(kind);
        }
        if self.word(kind, &["SET"]) && self.word(kind + 1, &["DATA"]) {
            kind += 2;
        }
        self.word(kind, &["TYPE"]).then_some(kind + 1)
    }

    /// The numbers right after the type at `at`, when its parentheses hold nothing else.
    fn sizes_of_type(&self, at: usize) -> Range<usize> {
        if !self.word(at, &SIZED_TYPES) {
            return 0..0;
        }
        let mut open = at + 1;
        while self.word(open, &["CHARACTER", "CHAR", "VARYING"]) {
            open += 1;
        }
        let mut close = open + 1;
        while self.is_number(close) || self.symbol(close, ",") {
            close += 1;
        }
        let end = self.piece(close).map_or(0, |piece| piece.range.start);
        let between = self.text.get(self.end(open)..end).unwrap_or_default();
        let is_size = self.symbol(close, ")")
            && between
                .trim_start_matches(' ')
                .strip_prefix('(')
                .is_some_and(|size| size.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | ' ')));
        if is_size { open + 1..close } else { 0..0 }
    }
}
