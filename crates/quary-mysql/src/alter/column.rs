//! The definition of a column: everything behind its name. One that exists is repeated from the text of
//! `SHOW CREATE TABLE`, where only what changes is written again, since the structure has no field for its
//! character set, `ON UPDATE`, `INVISIBLE` and more. A text that is not understood to the last word is
//! refused.

use std::collections::HashMap;

use quary_core::alter::{NewColumn, Unsupported, enclosed};
use quary_core::dialect::{Dialect, is_plain_number};
use quary_core::split::{Flavor, Token, TokenKind, tokens};

use super::plain_string;
use crate::dialect::MySqlDialect;

const WOULD_LOSE: Unsupported = Unsupported {
    what: "change this column without losing a part of it that Quary does not know",
};

const PRINTED_AS_A_MARK: Unsupported = Unsupported {
    what: "tell whether a ? in the definition of this column is one, or a character that the server cannot print and \
           that would be lost",
};
const COMPUTED_NULL: Unsupported = Unsupported {
    what: "say of a computed column whether it may be NULL",
};
const SHAPES: [&str; 9] = [
    "geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geomcollection",
    "geometrycollection",
];

/// A part of a definition, in the order that new ones are put in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Type,
    /// `CHARACTER SET` or `COLLATE`.
    Charset,
    /// Something that is repeated as it is and stood before the parts below.
    Early,
    Generated,
    Nullable,
    Default,
    /// Something that is repeated as it is.
    Other,
    Comment,
    Check,
}

/// The tokens of a text without its comments. One that the server runs, such as `/*!80023 INVISIBLE */`, is
/// a token.
struct Text<'a> {
    sql: &'a str,
    tokens: Vec<Token>,
}

impl<'a> Text<'a> {
    fn of(sql: &'a str) -> Text<'a> {
        let tokens = tokens(sql, Flavor::MySql)
            .filter(|token| token.kind != TokenKind::Comment)
            .collect();
        Text { sql, tokens }
    }

    fn len(&self) -> usize {
        self.tokens.len()
    }

    fn kind(&self, at: usize) -> Option<TokenKind> {
        self.tokens.get(at).map(|token| token.kind)
    }

    fn text(&self, at: usize) -> &'a str {
        self.tokens.get(at).map_or("", |token| token.text(self.sql))
    }

    /// The keyword at `at` in capitals, empty for anything else.
    fn word(&self, at: usize) -> String {
        match self.kind(at) {
            Some(TokenKind::Word) => self.text(at).to_ascii_uppercase(),
            _ => String::new(),
        }
    }

    fn is_symbol(&self, at: usize, symbol: &str) -> bool {
        self.kind(at) == Some(TokenKind::Symbol) && self.text(at) == symbol
    }

    /// The place behind the token at `at`, or behind the parenthesis that closes the one there.
    fn behind(&self, at: usize) -> usize {
        let mut depth = 0_usize;
        for next in at..self.len() {
            if self.is_symbol(next, "(") {
                depth += 1;
            } else if self.is_symbol(next, ")") {
                depth = depth.saturating_sub(1);
            }
            if depth == 0 {
                return next + 1;
            }
        }
        self.len()
    }

    /// The text from the token at `start` to the one before `end`.
    fn slice(&self, start: usize, end: usize) -> &'a str {
        let last = end.checked_sub(1).and_then(|last| self.tokens.get(last));
        match (self.tokens.get(start), last) {
            (Some(first), Some(last)) => self.sql.get(first.range.start..last.range.end).unwrap_or_default(),
            _ => "",
        }
    }

    /// Whether something about the column starts at `at`, rather than more of its default.
    fn starts_a_part(&self, at: usize) -> bool {
        const FIRST_WORDS: [&str; 14] = [
            "CHARACTER",
            "CHARSET",
            "COLLATE",
            "GENERATED",
            "NOT",
            "NULL",
            "DEFAULT",
            "ON",
            "AUTO_INCREMENT",
            "INVISIBLE",
            "COMMENT",
            "CHECK",
            "WITHOUT",
            "REF_SYSTEM_ID",
        ];
        self.kind(at) == Some(TokenKind::ExecutableComment) || FIRST_WORDS.contains(&self.word(at).as_str())
    }

    /// Whether a text in it, or what only a server runs, has a question mark.
    fn has_a_mark(&self) -> bool {
        self.tokens.iter().any(|token| {
            matches!(token.kind, TokenKind::String | TokenKind::ExecutableComment) && token.text(self.sql).contains('?')
        })
    }

    /// The columns of a `CREATE TABLE`: the place of each name, and the end of what stands behind it.
    fn columns(&self) -> Vec<(usize, usize)> {
        let mut columns = Vec::new();
        let Some(open) = (0..self.len()).find(|&at| self.is_symbol(at, "(")) else {
            return columns;
        };
        let close = self.behind(open).saturating_sub(1);
        let mut start = open + 1;
        while start < close {
            let mut end = start;
            while end < close && !self.is_symbol(end, ",") {
                end = self.behind(end);
            }
            if self.kind(start) == Some(TokenKind::QuotedIdentifier) {
                columns.push((start, end));
            }
            start = end + 1;
        }
        columns
    }

    /// Where the type at the start ends.
    fn type_end(&self) -> Option<usize> {
        self.kind(0).filter(|kind| *kind == TokenKind::Word)?;
        let mut at = if self.is_symbol(1, "(") { self.behind(1) } else { 1 };
        while matches!(self.word(at).as_str(), "UNSIGNED" | "SIGNED" | "ZEROFILL") {
            at += 1;
        }
        Some(at)
    }

    /// The first place from `at` on where a part starts, or the end.
    fn next_part(&self, mut at: usize) -> usize {
        while at < self.len() && !self.starts_a_part(at) {
            at = self.behind(at);
        }
        at
    }

    /// What starts at `at` and where it ends, `None` when that is not known.
    fn part(&self, at: usize) -> Option<(Part, usize)> {
        if self.kind(at) == Some(TokenKind::ExecutableComment) {
            return Some((Part::Other, at + 1));
        }
        let follows = |words: &[&str]| {
            let mut words = words.iter().enumerate();
            words.all(|(index, word)| self.word(at + 1 + index) == *word)
        };
        let is_string = |at: usize| self.kind(at) == Some(TokenKind::String);
        let is_open = |at: usize| self.is_symbol(at, "(");
        let part = match self.word(at).as_str() {
            "CHARACTER" if follows(&["SET"]) => (Part::Charset, at + 3),
            "CHARSET" | "COLLATE" => (Part::Charset, at + 2),
            "GENERATED" if follows(&["ALWAYS", "AS"]) && is_open(at + 3) => {
                let end = self.behind(at + 3);
                let kept = matches!(self.word(end).as_str(), "VIRTUAL" | "STORED" | "PERSISTENT");
                (Part::Generated, end + usize::from(kept))
            }
            "NOT" if follows(&["NULL"]) => (Part::Nullable, at + 2),
            "NULL" => (Part::Nullable, at + 1),
            "DEFAULT" => (Part::Default, self.next_part(self.behind(at + 1))),
            "ON" if follows(&["UPDATE", "CURRENT_TIMESTAMP"]) => {
                let end = at + 3;
                (Part::Other, if is_open(end) { self.behind(end) } else { end })
            }
            "AUTO_INCREMENT" | "INVISIBLE" => (Part::Other, at + 1),
            "WITHOUT" if follows(&["SYSTEM", "VERSIONING"]) => (Part::Other, at + 3),
            "REF_SYSTEM_ID" if self.is_symbol(at + 1, "=") => (Part::Other, at + 3),
            "COMMENT" if is_string(at + 1) => (Part::Comment, at + 2),
            "CHECK" if is_open(at + 1) => (Part::Check, self.behind(at + 1)),
            _ => return None,
        };
        (part.1 <= self.len()).then_some(part)
    }
}

/// What stands behind the name of each column of `create`, a statement of `SHOW CREATE TABLE`.
pub(crate) fn definitions(create: &str) -> HashMap<String, String> {
    let text = Text::of(create);
    let columns = text.columns().into_iter();
    columns
        .map(|(name, end)| (unquoted(text.text(name)), text.slice(name + 1, end).to_owned()))
        .collect()
}

/// Whether a column of the table that `create` makes holds shapes.
pub(crate) fn holds_shapes(create: &str) -> bool {
    let text = Text::of(create);
    let columns = text.columns().into_iter();
    columns
        .map(|(name, _)| text.word(name + 1).to_ascii_lowercase())
        .any(|type_name| SHAPES.contains(&type_name.as_str()))
}

/// `create` with the reference system of each of these columns behind its type, where MariaDB reads it.
pub(crate) fn with_reference_systems(create: &str, systems: &HashMap<String, String>) -> String {
    let text = Text::of(create);
    let mut with = create.to_owned();
    for (name, _) in text.columns().into_iter().rev() {
        if let Some(system) = systems.get(&unquoted(text.text(name)))
            && let Some(type_name) = text.tokens.get(name + 1)
        {
            with.insert_str(type_name.range.end, &format!(" REF_SYSTEM_ID={system}"));
        }
    }
    with
}

/// Whether `definition` ends in a check of its own.
pub(super) fn has_check(definition: &str) -> bool {
    let text = Text::of(definition);
    (0..text.len()).any(|at| text.word(at) == "CHECK")
}

/// `create` without the number that the next row gets, which is not part of the structure.
pub(crate) fn without_counter(create: &str) -> String {
    let text = Text::of(create);
    let options = (0..text.len())
        .find(|&at| text.is_symbol(at, "("))
        .map_or(0, |open| text.behind(open));
    let counter = (options..text.len()).find(|&at| text.word(at) == "AUTO_INCREMENT" && text.is_symbol(at + 1, "="));
    let range = counter.and_then(|at| {
        let first = text.tokens.get(at.checked_sub(1)?)?;
        Some(first.range.end..text.tokens.get(at + 2)?.range.end)
    });
    let mut without = create.to_owned();
    if let Some(range) = range {
        without.replace_range(range, "");
    }
    without
}

fn unquoted(name: &str) -> String {
    let inner = name.strip_prefix('`').and_then(|name| name.strip_suffix('`'));
    inner.unwrap_or(name).replace("``", "`")
}

/// `None` for a text with a word that is not known, or with a part where the servers never write it: that is
/// more of the default, as in `DEFAULT 1 IS NOT NULL`.
fn parts(sql: &str) -> Option<Vec<(Part, String)>> {
    let text = Text::of(sql);
    let mut at = text.type_end()?;
    let mut parts = vec![(Part::Type, text.slice(0, at).to_owned())];
    while at < text.len() {
        let (mut part, end) = text.part(at)?;
        if part == Part::Other && parts.iter().all(|(before, _)| *before <= Part::Early) {
            part = Part::Early;
        }
        let is_known = |part: Part| !matches!(part, Part::Early | Part::Other);
        let before = parts
            .iter()
            .map(|(before, _)| *before)
            .rfind(|before| is_known(*before));
        let is_repeated = before == Some(part) && part != Part::Charset;
        if is_known(part) && (is_repeated || before > Some(part)) {
            return None;
        }
        parts.push((part, text.slice(at, end).to_owned()));
        at = end;
    }
    Some(parts)
}

/// Puts `sql` in the place of `part`, or where a new one goes. `None` takes the part out.
fn set(parts: &mut Vec<(Part, String)>, part: Part, sql: Option<String>) {
    let at = parts.iter().position(|(there, _)| *there == part);
    match (at, sql) {
        (Some(at), Some(sql)) => parts[at].1 = sql,
        (Some(at), None) => drop(parts.remove(at)),
        (None, Some(sql)) => {
            let at = parts.iter().position(|(there, _)| *there > part);
            parts.insert(at.unwrap_or(parts.len()), (part, sql));
        }
        (None, None) => {}
    }
}

/// The definition of a column that exists, with what is different from what was read.
pub(super) fn repeated(dialect: MySqlDialect, column: &NewColumn) -> Result<String, Unsupported> {
    let kept = column.kept.as_ref().ok_or(WOULD_LOSE)?;
    let read = &kept.read;
    let written = parts(&kept.sql).ok_or(WOULD_LOSE)?;
    let mut parts = written.clone();
    if column.type_name != read.type_name {
        let was_json = read.type_name == "json" && !parts[0].1.eq_ignore_ascii_case("json");
        let keeps_charset = holds_text(&column.type_name) && !names_charset(&column.type_name) && !was_json;
        let is_valid = format!("CHECK (json_valid({}))", dialect.quote_ident(&read.name));
        let holds_shapes = SHAPES.contains(&first_word(&column.type_name.trim().to_ascii_lowercase()));
        let keeps_system = holds_shapes && !names_reference_system(&column.type_name);
        parts.retain(|(part, sql)| match part {
            Part::Charset => keeps_charset,
            Part::Check => !(was_json && *sql == is_valid),
            Part::Early | Part::Other => keeps_system || !is_reference_system(sql),
            _ => true,
        });
        set(&mut parts, Part::Type, Some(column.type_name.trim().to_owned()));
        for (part, sql) in &mut parts {
            match part {
                Part::Default => *sql = fitted(sql, &column.type_name),
                Part::Early | Part::Other if sql.starts_with("ON UPDATE") && holds_a_moment(&column.type_name) => {
                    *sql = format!("ON UPDATE {}", now(&column.type_name));
                }
                _ => {}
            }
        }
    }
    if dialect.is_mariadb && column.generated.is_some() && column.nullable != read.nullable {
        return Err(COMPUTED_NULL);
    }
    if column.generated.is_none() || column.nullable != read.nullable {
        set(&mut parts, Part::Nullable, Some(nullable(column)));
    }
    if column.default != read.default {
        set(&mut parts, Part::Default, default(column));
    } else if !column.nullable {
        parts.retain(|(part, sql)| *part != Part::Default || !sql.eq_ignore_ascii_case("DEFAULT NULL"));
    }
    if column.comment != read.comment {
        set(&mut parts, Part::Comment, comment(column)?);
    }
    if is_a_mark_kept(&written, &parts) {
        return Err(PRINTED_AS_A_MARK);
    }
    Ok(joined(parts))
}

/// Whether a question mark that the server wrote goes back to it. It prints a character that its own character
/// set does not have as one, and only the comment is sure to be right.
fn is_a_mark_kept(written: &[(Part, String)], now: &[(Part, String)]) -> bool {
    let has_a_mark = |parts: &[(Part, String)], wanted: Part| {
        parts
            .iter()
            .any(|(part, sql)| *part == wanted && Text::of(sql).has_a_mark())
    };
    let mut parts = written
        .iter()
        .map(|(part, _)| *part)
        .filter(|part| *part != Part::Comment);
    parts.any(|part| has_a_mark(written, part) && has_a_mark(now, part))
}

/// Whether `sql` says in which reference system the shapes are: `REF_SYSTEM_ID=4326`, or `SRID 4326` in what
/// only MySQL runs.
fn is_reference_system(sql: &str) -> bool {
    sql.starts_with("REF_SYSTEM_ID") || (sql.starts_with("/*") && sql.contains(" SRID "))
}

/// The default that a column keeps, as its new type takes it.
fn fitted(sql: &str, type_name: &str) -> String {
    let default = sql.get("DEFAULT ".len()..).unwrap_or_default();
    let text = Text::of(default);
    if is_now(&text) && holds_a_moment(type_name) {
        format!("DEFAULT {}", now(type_name))
    } else if is_constant(&text) && !takes_constants(&type_name.trim().to_ascii_lowercase()) {
        format!("DEFAULT ({default})")
    } else {
        sql.to_owned()
    }
}

/// The moment of the insert, with as many digits as the type has: another number is refused.
fn now(type_name: &str) -> String {
    let text = Text::of(type_name);
    match text.kind(2) {
        Some(TokenKind::Number) if text.is_symbol(1, "(") => format!("CURRENT_TIMESTAMP({})", text.text(2)),
        _ => "CURRENT_TIMESTAMP".to_owned(),
    }
}

pub(crate) fn is_timestamp(type_name: &str) -> bool {
    first_word(&type_name.trim().to_ascii_lowercase()) == "timestamp"
}

/// Whether the type holds a date with its time, and so takes the moment of the insert bare.
fn holds_a_moment(type_name: &str) -> bool {
    is_timestamp(type_name) || first_word(&type_name.trim().to_ascii_lowercase()) == "datetime"
}

/// The definition of a new column.
pub(super) fn fresh(dialect: MySqlDialect, column: &NewColumn) -> Result<String, Unsupported> {
    if dialect.is_mariadb && column.generated.is_some() && !column.nullable {
        return Err(COMPUTED_NULL);
    }
    let mut parts = vec![(Part::Type, column.type_name.trim().to_owned())];
    if let Some(generated) = &column.generated {
        let kept = if generated.stored { "STORED" } else { "VIRTUAL" };
        let sql = format!("GENERATED ALWAYS AS {} {kept}", enclosed(&generated.expression));
        parts.push((Part::Generated, sql));
    }
    if column.generated.is_none() || !column.nullable {
        parts.push((Part::Nullable, nullable(column)));
    }
    parts.extend(default(column).map(|sql| (Part::Default, sql)));
    if column.identity.is_some() {
        parts.push((Part::Other, "AUTO_INCREMENT".to_owned()));
    }
    parts.extend(comment(column)?.map(|sql| (Part::Comment, sql)));
    Ok(joined(parts))
}

fn joined(parts: Vec<(Part, String)>) -> String {
    let parts: Vec<String> = parts.into_iter().map(|(_, sql)| sql).collect();
    parts.join(" ")
}

/// Written out for `NULL` too, since a `timestamp` can be `NOT NULL` without it.
fn nullable(column: &NewColumn) -> String {
    let nullable = if column.nullable { "NULL" } else { "NOT NULL" };
    nullable.to_owned()
}

fn comment(column: &NewColumn) -> Result<Option<String>, Unsupported> {
    let comment = column.comment.as_deref().map(plain_string).transpose()?;
    Ok(comment.map(|comment| format!("COMMENT {comment}")))
}

/// A constant is written bare, where a server without expressions as defaults takes it and MySQL keeps it as
/// a constant. A `text` or `json` takes only an expression.
fn default(column: &NewColumn) -> Option<String> {
    let sql = column.default.as_ref()?.trim();
    let text = Text::of(sql);
    let type_name = column.type_name.trim().to_ascii_lowercase();
    let is_null = sql.eq_ignore_ascii_case("null");
    let is_bare =
        is_null || (is_constant(&text) && takes_constants(&type_name)) || (holds_a_moment(&type_name) && is_now(&text));
    let is_enclosed = text.is_symbol(0, "(") && text.behind(0) == text.len();
    Some(if is_bare || is_enclosed {
        format!("DEFAULT {sql}")
    } else {
        format!("DEFAULT {}", enclosed(sql))
    })
}

fn is_constant(text: &Text<'_>) -> bool {
    let is_string = |at: usize| text.kind(at) == Some(TokenKind::String);
    let is_prefix = |word: &str| matches!(word, "B" | "X" | "N") || word.starts_with('_');
    match text.len() {
        1 => {
            is_string(0) || text.kind(0) == Some(TokenKind::Number) || matches!(text.word(0).as_str(), "TRUE" | "FALSE")
        }
        2 if is_string(1) && is_prefix(&text.word(0)) => true,
        _ => is_plain_number(text.sql),
    }
}

/// Whether `text` is the moment of the insert, as a time column takes it bare.
fn is_now(text: &Text<'_>) -> bool {
    let is_name = matches!(
        text.word(0).as_str(),
        "CURRENT_TIMESTAMP" | "NOW" | "LOCALTIME" | "LOCALTIMESTAMP"
    );
    is_name && (text.len() == 1 || (text.is_symbol(1, "(") && text.behind(1) == text.len() && text.len() <= 4))
}

fn takes_constants(type_name: &str) -> bool {
    const EXPRESSIONS_ONLY: [&str; 9] = [
        "tinytext",
        "text",
        "mediumtext",
        "longtext",
        "tinyblob",
        "blob",
        "mediumblob",
        "longblob",
        "json",
    ];
    let first = first_word(type_name);
    !EXPRESSIONS_ONLY.contains(&first) && !SHAPES.contains(&first)
}

/// Whether a label that goes into the type becomes the number of its place.
pub(super) fn holds_numbers(type_name: &str) -> bool {
    matches!(
        first_word(&type_name.trim().to_ascii_lowercase()),
        "tinyint"
            | "smallint"
            | "mediumint"
            | "int"
            | "integer"
            | "bigint"
            | "decimal"
            | "numeric"
            | "dec"
            | "fixed"
            | "float"
            | "double"
            | "real"
            | "bit"
            | "bool"
            | "boolean"
            | "year"
    )
}

fn holds_text(type_name: &str) -> bool {
    let type_name = type_name.trim().to_ascii_lowercase();
    matches!(
        first_word(&type_name),
        "char" | "character" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set"
    )
}

fn first_word(type_name: &str) -> &str {
    let end = type_name.find(|c: char| !c.is_ascii_alphanumeric());
    end.map_or(type_name, |end| &type_name[..end])
}

fn names_charset(type_name: &str) -> bool {
    let text = Text::of(type_name);
    (0..text.len()).any(|at| match text.word(at).as_str() {
        "CHARACTER" | "CHAR" => text.word(at + 1) == "SET",
        word => matches!(word, "CHARSET" | "COLLATE" | "ASCII" | "UNICODE" | "BINARY" | "BYTE"),
    })
}

fn names_reference_system(type_name: &str) -> bool {
    let text = Text::of(type_name);
    (0..text.len()).any(|at| matches!(text.word(at).as_str(), "SRID" | "REF_SYSTEM_ID"))
}
