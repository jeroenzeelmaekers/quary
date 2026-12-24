//! What one statement is about, and which of its values can be a password. A statement that works
//! with rows keeps its data. Any other one that names a secret keeps its words and names and loses
//! every value, so nothing depends on where in it the password stands.

use std::ops::Range;

use crate::split::pieces::{Piece, PieceKind, Quoting};

use super::connection::{self, Trust, is_one_of};
use super::text::Text;
use super::{Hit, is_secret, steps, without_dashes};

/// What a text is, which says how much of it is taken for SQL.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reading {
    /// What was run.
    Script,
    /// The body of a routine or a `DO` block, in whatever language.
    Body,
    /// What a literal, name or comment holds, which is often no SQL at all.
    Prose,
}

const DATA: [&str; 9] = [
    "SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE", "VALUES", "TABLE", "WITH",
];

/// The words that open a block, before its first statement.
const OPENINGS: [&str; 5] = ["BEGIN", "ATOMIC", "THEN", "ELSE", "LOOP"];

/// The words a statement that sets a password or a key starts with.
const SETTERS: [&str; 8] = ["CREATE", "ALTER", "SET", "GRANT", "CHANGE", "START", "PRAGMA", "ATTACH"];

/// The other words that make a text SQL that can hold a password.
const CALLERS: [&str; 6] = ["COPY", "DO", "CALL", "EXECUTE", "EXEC", "IF"];

/// The words a statement starts with in which a word after a secret's name is never its value.
const WITHOUT_VALUES: [&str; 26] = [
    "ANALYZE", "CALL", "CLOSE", "CLUSTER", "COMMENT", "COPY", "DECLARE", "DESC", "DESCRIBE", "DO", "DROP", "EXECUTE",
    "EXPLAIN", "FETCH", "IMPORT", "LISTEN", "LOCK", "NOTIFY", "PREPARE", "REFRESH", "REINDEX", "RENAME", "REVOKE",
    "SHOW", "TRUNCATE", "VACUUM",
];

/// What `CREATE` and `ALTER` define whose columns and code can be called after a secret.
const DEFINITIONS: [&str; 12] = [
    "TABLE",
    "VIEW",
    "INDEX",
    "FUNCTION",
    "PROCEDURE",
    "TRIGGER",
    "TYPE",
    "DOMAIN",
    "SEQUENCE",
    "RULE",
    "POLICY",
    "EVENT",
];

/// What else they define, which ends the search for one of [`DEFINITIONS`].
const OTHER_OBJECTS: [&str; 9] = [
    "ROLE",
    "USER",
    "GROUP",
    "SERVER",
    "SUBSCRIPTION",
    "DATABASE",
    "SYSTEM",
    "DATA",
    "LOGIN",
];

/// How many pieces after `CREATE` can stand before what it defines.
const BEFORE_OBJECT: usize = 12;

/// The words that follow the name of a secret, or its value, without being a password.
const CLAUSES: [&str; 58] = [
    "NULL",
    "DEFAULT",
    "EXPIRE",
    "HISTORY",
    "REUSE",
    "REQUIRE",
    "RANDOM",
    "FOR",
    "FROM",
    "CURRENT",
    "LOGIN",
    "NOLOGIN",
    "SUPERUSER",
    "NOSUPERUSER",
    "CREATEDB",
    "NOCREATEDB",
    "CREATEROLE",
    "NOCREATEROLE",
    "INHERIT",
    "NOINHERIT",
    "REPLICATION",
    "NOREPLICATION",
    "BYPASSRLS",
    "NOBYPASSRLS",
    "CONNECTION",
    "VALID",
    "IN",
    "ROLE",
    "ADMIN",
    "USER",
    "SYSID",
    "ENCRYPTED",
    "UNENCRYPTED",
    "WITH",
    "ACCOUNT",
    "COMMENT",
    "ATTRIBUTE",
    "REPLACE",
    "RETAIN",
    "DISCARD",
    "AND",
    "OR",
    "UESCAPE",
    "SERVER",
    "TO",
    "RENAME",
    "SET",
    "OPTIONS",
    "OWNER",
    "BY",
    "VIA",
    "AS",
    "USING",
    "SELECT",
    "FOREIGN",
    "PUBLICATION",
    "TEMPLATE",
    "AUTHORIZATION",
];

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

/// The words between the name of a secret and its value.
const GIVES: [&str; 4] = ["TO", "BY", "AS", "USING"];

/// How many pieces the user in `SET PASSWORD FOR user = …` can take.
const USER: usize = 5;

/// What a secret's name holds in a statement that has no columns: also `secret_value`.
const SECRET_PARTS: [&str; 6] = ["password", "passwd", "passphrase", "pwd", "secret", "credential"];

pub(super) struct Statement<'a> {
    text: &'a str,
    /// Without the comments, which can stand between any two of them.
    pieces: &'a [Piece],
    reading: Reading,
    /// The first word that says what it does.
    first: usize,
    /// It names columns or holds code, so only a name that ends as a secret's does is one.
    defines: bool,
}

impl<'a> Statement<'a> {
    pub fn new(text: &'a str, pieces: &'a [Piece], reading: Reading) -> Statement<'a> {
        let mut statement = Statement {
            text,
            pieces,
            reading,
            first: 0,
            defines: false,
        };
        let first = (0..pieces.len())
            .find(|at| !statement.symbol(*at, "(") && !statement.word(*at, &OPENINGS))
            .unwrap_or(pieces.len());
        statement.first = first;
        if statement.word(first, &["CREATE", "ALTER"]) {
            statement.defines = (first + 1..first + BEFORE_OBJECT)
                .find(|at| statement.word(*at, &DEFINITIONS) || statement.word(*at, &OTHER_OBJECTS))
                .is_some_and(|at| statement.word(at, &DEFINITIONS));
        }
        statement
    }

    fn piece(&self, at: usize) -> Option<&Piece> {
        steps::add(1);
        self.pieces.get(at)
    }

    fn is(&self, at: usize, kind: PieceKind) -> bool {
        self.piece(at).is_some_and(|piece| piece.kind == kind)
    }

    fn slice(&self, at: usize) -> &'a str {
        self.piece(at).map_or("", |piece| &self.text[piece.range.clone()])
    }

    fn content(&self, at: usize) -> &'a str {
        self.piece(at).map_or("", |piece| &self.text[piece.content.clone()])
    }

    fn word(&self, at: usize, words: &[&str]) -> bool {
        self.is(at, PieceKind::Word) && is_one_of(self.slice(at), words)
    }

    fn word_before(&self, at: usize, back: usize, words: &[&str]) -> bool {
        at.checked_sub(back).is_some_and(|before| self.word(before, words))
    }

    fn symbol(&self, at: usize, symbol: &str) -> bool {
        self.is(at, PieceKind::Other) && self.slice(at) == symbol
    }

    /// Whether nothing stands between the piece at `at` and the next one.
    fn touches(&self, at: usize) -> bool {
        match (self.piece(at), self.piece(at + 1)) {
            (Some(piece), Some(next)) => piece.range.end == next.range.start,
            _ => false,
        }
    }

    fn is_literal(&self, at: usize) -> bool {
        self.piece(at)
            .is_some_and(|piece| matches!(piece.kind, PieceKind::Literal(_)))
    }

    fn is_number(&self, at: usize) -> bool {
        self.is(at, PieceKind::Other) && self.slice(at).starts_with(|c: char| c.is_ascii_digit())
    }

    /// Whether it reads or changes rows, or explains a statement that does.
    pub fn is_data(&self) -> bool {
        let mut first = self.first;
        if self.word(first, &["EXPLAIN", "DESCRIBE", "DESC"]) {
            first += 1;
            if self.symbol(first, "(") {
                first = (first..self.pieces.len())
                    .find(|at| self.symbol(*at, ")"))
                    .map_or(self.pieces.len(), |at| at + 1);
            }
            while self.word(
                first,
                &["ANALYZE", "VERBOSE", "QUERY", "PLAN", "EXTENDED", "PARTITIONS"],
            ) {
                first += 1;
            }
            if self.word(first, &["FORMAT"]) && self.symbol(first + 1, "=") {
                first += 3;
            }
        }
        self.word(first, &DATA)
    }

    /// Whether a text that need not be SQL starts as a statement that can set a password.
    pub fn starts_as_sql(&self) -> bool {
        self.word(self.first, &SETTERS) || self.word(self.first, &CALLERS)
    }

    /// Whether the literal at `at` is the body of a routine or a `DO` block.
    pub fn is_body(&self, at: usize) -> bool {
        let is_code = self.word_before(at, 1, &["DO", "AS"]) || self.word_before(at, 2, &["LANGUAGE"]);
        self.is(at, PieceKind::Literal(Quoting::Dollar))
            && is_code
            && (self.word(self.first, &["DO"]) || (self.word(self.first, &["CREATE"]) && self.defines))
    }

    /// Whether it names a secret anywhere, except one that is given a placeholder for its value.
    pub fn mentions_secret(&self) -> bool {
        let first = self.first;
        let maps_user = (first..first + USER)
            .any(|at| self.word(at, &["USER"]) && self.word(at + 1, &["MAPPING"]) && self.is_setter());
        (0..self.pieces.len()).any(|at| match self.piece(at) {
            Some(piece) if piece.kind == PieceKind::Name && !is_name(self.content(at)) => {
                self.holds_secret(self.content(at))
            }
            Some(piece) if matches!(piece.kind, PieceKind::Word | PieceKind::Name) => {
                self.is_secret_name(at) && !self.takes_placeholder(at)
            }
            Some(piece) if self.is_literal(at) && !self.is_body(at) => {
                let content = decoded(self.text, piece);
                let is_of_user = at.checked_sub(1).is_some_and(|name| {
                    ["user", "username"].contains(&self.content(name).to_ascii_lowercase().as_str())
                });
                (maps_user && !is_of_user) || self.holds_secret(&content)
            }
            _ => false,
        })
    }

    /// Whether what a literal or comment says names a secret or is a connection string with one.
    pub fn holds_secret(&self, content: &str) -> bool {
        first_secret(content, |name| self.is_secret(name)).is_some()
            || !connection::find(content, Trust::Certain).is_empty()
    }

    fn is_setter(&self) -> bool {
        self.word(self.first, &SETTERS)
    }

    /// Whether a name with a secret in it, or one misspelled, counts too. In columns and in code
    /// those are too often something else.
    fn is_wide(&self) -> bool {
        !self.defines && (self.reading == Reading::Script || self.is_setter())
    }

    fn is_secret(&self, name: &str) -> bool {
        is_secret(name) || (self.is_wide() && is_nearly_secret(name))
    }

    fn is_secret_name(&self, at: usize) -> bool {
        if at > 0 && self.placeholder(at - 1).is_some() {
            return false;
        }
        let identifies = self.is_identified(at) && self.word(at + 1, &["BY", "WITH", "VIA", "AS"]);
        let content = self.content(at);
        steps::add(content.len());
        identifies || (is_name(content) && self.is_secret(content))
    }

    /// Whether the word at `at` is `IDENTIFIED`, also misspelled.
    fn is_identified(&self, at: usize) -> bool {
        self.is(at, PieceKind::Word) && is_one_edit(&self.slice(at).to_ascii_lowercase(), "identified")
    }

    /// Where the placeholder at `at` ends: `:name`, `$1` or `?`, with nothing glued to it, as a
    /// password without quotes can start with the same character.
    fn placeholder(&self, at: usize) -> Option<usize> {
        let end = match self.slice(at) {
            "?" => at + 1,
            ":" if self.touches(at) && self.is(at + 1, PieceKind::Word) && !self.is_after_colon(at) => at + 2,
            "$" if self.touches(at) && self.is_number(at + 1) => at + 2,
            _ => return None,
        };
        let is_alone = !self.touches(end - 1)
            || [",", ")"].contains(&self.slice(end))
            || (self.symbol(end, ":") && self.symbol(end + 1, ":"));
        is_alone.then_some(end)
    }

    fn is_after_colon(&self, at: usize) -> bool {
        at > 0 && self.symbol(at - 1, ":") && self.touches(at - 1)
    }

    /// Whether the statement is run with values of its own, which the server can repeat.
    pub fn takes_values(&self) -> bool {
        (0..self.pieces.len()).any(|at| {
            let is_glued = at > 0
                && self.touches(at - 1)
                && (self.is(at - 1, PieceKind::Word) || self.is_number(at - 1) || self.symbol(at - 1, "]"));
            !is_glued && !self.symbol(at, "?") && self.placeholder(at).is_some()
        })
    }

    /// Whether the secret named at `at` is given a placeholder, or a name that is judged itself.
    fn takes_placeholder(&self, at: usize) -> bool {
        let value = self.value(at);
        let is_empty = |at: usize| !self.is_literal(at) && !self.is_number(at);
        if self.word_before(at, 1, &["CURRENT", "OLD", "RANDOM"]) && value == at + 1 {
            return is_empty(value);
        }
        match self.placeholder(value) {
            Some(end) => is_empty(end),
            None => value > at && self.is(value, PieceKind::Word) && self.is_secret_name(value),
        }
    }

    /// Where the value of the secret named at `at` starts, past what gives it.
    fn value(&self, at: usize) -> usize {
        let mut value = at + 1;
        if self.is_identified(at) && self.word(value, &["WITH", "VIA"]) {
            value += 2;
        }
        if self.word(value, &["FOR"]) {
            value = (value + 1..=value + USER)
                .find(|at| self.symbol(*at, "=") || self.word(*at, &["TO"]))
                .unwrap_or(value);
        }
        while self.symbol(value, "=")
            || self.symbol(value, "(")
            || (self.symbol(value, ":") && self.symbol(value + 1, "="))
            || (self.symbol(value, ">") && self.symbol(value - 1, "="))
            || self.word(value, &GIVES)
        {
            value += 1;
        }
        value
    }

    /// The numbers in the types of the columns a `CREATE TABLE` or `ALTER TABLE` defines, such as
    /// the one in `varchar(255)`, in order. They are no values, so they are kept.
    fn type_sizes(&self) -> Vec<usize> {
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

    /// Every value of the statement: its literals and numbers, the names that are connection
    /// strings, and what may be a password without quotes with all that follows it.
    pub fn values(&self) -> Vec<Hit> {
        let mut hits = Vec::new();
        let sizes = self.type_sizes();
        let mut at = 0;
        while let Some(piece) = self.piece(at) {
            let mut next = at + 1;
            if self.is_literal(at) && !self.is_body(at) {
                let mut passwords = vec![decoded(self.text, piece)];
                while let Some(more) = self.piece(next).filter(|_| self.is_literal(next)) {
                    passwords.push(decoded(self.text, more));
                    next += 1;
                }
                passwords.push(passwords.concat());
                hits.push(Hit::value(piece.range.start..self.end(next), passwords));
            } else if self.is_number(at)
                && sizes.binary_search(&at).is_err()
                && !(at > 0 && self.symbol(at - 1, "$") && self.touches(at - 1))
            {
                while self.touches(next - 1) && self.symbol(next, ".") && self.is_number(next + 1) {
                    next += 2;
                }
                hits.push(Hit::value(piece.range.start..self.end(next), Vec::new()));
            } else if self.is(at, PieceKind::Name) && !connection::find(self.content(at), Trust::Certain).is_empty() {
                hits.push(Hit::value(piece.range.clone(), vec![self.content(at).to_owned()]));
            }
            at = next;
        }
        if let Some(start) = self.unquoted() {
            let end = self.end(self.pieces.len());
            hits.push(Hit::value(start..end, Vec::new()));
        }
        hits
    }

    fn end(&self, next: usize) -> usize {
        let last = next.checked_sub(1).and_then(|last| self.piece(last));
        last.map_or(self.text.len(), |piece| piece.range.end)
    }

    /// Where the first thing starts that may be a password without its quotes, or the rest of one
    /// that holds a quote.
    fn unquoted(&self) -> Option<usize> {
        let first = self.first;
        let can_hold_one = !self.defines
            && match self.reading {
                Reading::Script => !self.word(first, &WITHOUT_VALUES),
                Reading::Body => self.is_setter(),
                Reading::Prose => false,
            };
        if !can_hold_one {
            return None;
        }
        let grants = self.word(first, &["GRANT"]);
        let found = (0..self.pieces.len())
            .filter(|at| self.is(*at, PieceKind::Word) || self.is(*at, PieceKind::Name))
            .filter(|at| {
                if grants {
                    self.is_identified(*at)
                } else {
                    self.is_secret_name(*at)
                }
            })
            .find_map(|at| self.unquoted_after(at, self.word(first, &["SET"])))?;
        self.piece(found).map(|piece| piece.range.start)
    }

    /// The piece after the secret named at `at`, or after its literal, when it is no SQL.
    fn unquoted_after(&self, at: usize, is_set: bool) -> Option<usize> {
        let mut value = self.value(at);
        let start = value;
        while self.is_literal(value) {
            value += 1;
        }
        let is_quoted = value > start;
        let piece = self.piece(value)?;
        let is_sql = match piece.kind {
            PieceKind::Literal(_) | PieceKind::Comment => true,
            PieceKind::Name => is_quoted,
            PieceKind::Word => {
                let is_expression = is_set && (self.symbol(value + 1, "(") || self.symbol(value + 1, "."));
                self.word(value, &CLAUSES) || is_expression || self.is_secret_name(value)
            }
            PieceKind::Other => {
                let next = self.slice(value + 1);
                match self.slice(value) {
                    "," | ")" | "." => true,
                    symbol @ (":" | "|") if symbol == next => true,
                    "*" => next == "/",
                    "@" => is_set,
                    _ => self.placeholder(value).is_some(),
                }
            }
        };
        (!is_sql).then_some(value)
    }

    /// The values a statement about rows gives as a secret: those right after `PASSWORD` or
    /// `IDENTIFIED BY`, which is never data, and those of a setting with a secret's name.
    pub fn secrets_of_data(&self) -> Vec<Hit> {
        let mut found: Vec<usize> = Vec::new();
        let mut calls: Vec<bool> = Vec::new();
        let mut settings: Vec<Setting> = Vec::new();
        for at in 0..self.pieces.len() {
            if self.symbol(at, "(") {
                let sets = at > 0 && is_one_of(self.content(at - 1), &["set_config", "sp_set_session_context"]);
                calls.push(sets);
                if sets {
                    settings.push(Setting::default());
                }
            } else if self.symbol(at, ")") && calls.pop() == Some(true) {
                found.extend(settings.pop().and_then(Setting::secrets).unwrap_or_default());
            }
            if !self.is_literal(at) && !self.is_number(at) {
                continue;
            }
            if self.is_literal(at) && self.follows_password(at) {
                found.push(at);
            }
            if let Some(setting) = settings.last_mut() {
                match self.is_literal(at) && is_secret(self.content(at)) {
                    true => setting.is_secret = true,
                    false => setting.values.push(at),
                }
            }
        }
        found.extend(settings.into_iter().filter_map(Setting::secrets).flatten());
        let hit = |at: usize| {
            let piece = self.piece(at)?;
            Some(Hit::value(piece.range.clone(), vec![decoded(self.text, piece)]))
        };
        found.into_iter().filter_map(hit).collect()
    }

    fn follows_password(&self, at: usize) -> bool {
        let identified = |back: usize| at.checked_sub(back).is_some_and(|before| self.is_identified(before));
        self.word_before(at, 1, &["PASSWORD"])
            || (self.word_before(at, 1, &["TO"]) && self.word_before(at, 2, &["PASSWORD"]))
            || (self.word_before(at, 1, &["BY"]) && identified(2))
            || (self.word_before(at, 1, &["BY", "AS", "USING"]) && identified(4))
    }

    /// For every piece, whether it is an argument of a function that connects to a database,
    /// however deep.
    pub fn arguments(&self) -> Vec<Trust> {
        let mut calls: Vec<Trust> = Vec::new();
        let trust_of = |calls: &[Trust]| calls.last().copied().unwrap_or(Trust::Nothing);
        (0..self.pieces.len())
            .map(|at| {
                if self.symbol(at, "(") {
                    let connects = at > 0 && connects(self.content(at - 1));
                    calls.push(if connects {
                        Trust::IfItStartsAsOne
                    } else {
                        trust_of(&calls)
                    });
                } else if self.symbol(at, ")") {
                    calls.pop();
                }
                trust_of(&calls)
            })
            .collect()
    }
}

/// The arguments of a function that changes a setting.
#[derive(Default)]
struct Setting {
    values: Vec<usize>,
    is_secret: bool,
}

impl Setting {
    fn secrets(self) -> Option<Vec<usize>> {
        self.is_secret.then_some(self.values)
    }
}

fn connects(function: &str) -> bool {
    let name = function.to_ascii_lowercase();
    ["dblink", "odbc_", "postgres_", "mysql_", "openrowset", "opendatasource"]
        .iter()
        .any(|start| name.starts_with(start))
}

/// Whether a quoted name is one, rather than a string or an address in the wrong quotes.
fn is_name(content: &str) -> bool {
    content
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' ' | '$' | '#'))
}

/// What the literal `piece` of `text` says.
pub(super) fn decoded(text: &str, piece: &Piece) -> String {
    match piece.kind {
        PieceKind::Literal(quoting) => Text::decode(text, piece.content.clone(), quoting).text,
        _ => text[piece.content.clone()].to_owned(),
    }
}

/// Where the first name in `text` is that `is_secret` says is one.
pub(super) fn first_secret(text: &str, is_secret: impl Fn(&str) -> bool) -> Option<Range<usize>> {
    steps::add(text.len());
    let in_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let mut start = 0;
    for part in text.split(|c: char| !in_name(c)) {
        if !part.is_empty() && is_secret(part) {
            return Some(start..start + part.len());
        }
        start += part.len();
        start += text[start..].chars().next().map_or(0, char::len_utf8);
    }
    None
}

/// Whether `name` has a secret in it, is a key, or is `password` or `identified` misspelled.
pub(super) fn is_nearly_secret(name: &str) -> bool {
    let plain = without_dashes(name);
    let last = name.rsplit(['_', '-']).next().unwrap_or_default().to_ascii_lowercase();
    plain.ends_with("key")
        || SECRET_PARTS.iter().any(|part| plain.contains(part))
        || is_one_edit(&last, "password")
        || is_one_edit(&last, "identified")
}

/// Whether `word` is `known`, or is with one character changed, added or left out.
fn is_one_edit(word: &str, known: &str) -> bool {
    let (word, known) = (word.as_bytes(), known.as_bytes());
    if word.len().abs_diff(known.len()) > 1 {
        return false;
    }
    let start = word.iter().zip(known).take_while(|(a, b)| a == b).count();
    let rest = (word[start..].iter().rev()).zip(known[start..].iter().rev());
    let end = rest.take_while(|(a, b)| a == b).count();
    word.len().max(known.len()) - start - end <= 1
}
