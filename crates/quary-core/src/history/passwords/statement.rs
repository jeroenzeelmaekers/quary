//! The passwords a statement sets, by the keywords before them.

use crate::split::Flavor;
use crate::split::pieces::{Piece, PieceKind, Quoting, is_blank};

use super::connection::Trust;
use super::text::Text;
use super::{Hit, is_secret, without_dashes};

/// How sure it is that a text is SQL.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    /// A password that lost its quotes is looked for too.
    bare: bool,
    /// In a statement that sets a password, every literal not known to be something else is one.
    strict: bool,
    /// It starts in the middle of a statement that sets a password.
    sets_password: bool,
    /// It is SQL that runs, so quoting that is off is a mistake and not an apostrophe.
    code: bool,
}

impl Reading {
    pub const SQL: Reading = Reading {
        bare: true,
        strict: true,
        sets_password: false,
        code: true,
    };

    /// What a literal holds is often prose, except in dollar quotes.
    pub fn within(quoting: Quoting, code: bool) -> Reading {
        Reading {
            bare: quoting == Quoting::Dollar,
            code,
            ..Reading::SQL
        }
    }

    pub fn comment(sets_password: bool) -> Reading {
        Reading {
            bare: false,
            strict: false,
            sets_password,
            code: false,
        }
    }

    pub fn is_code(self) -> bool {
        self.code
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Plain,
    /// `CREATE USER` and the like, `SET PASSWORD`, or after `IDENTIFIED`.
    Account,
    /// The options of a server or a subscription, or MySQL's replication settings.
    Options,
    /// The options of a user mapping, of which any can be a secret.
    Mapping,
    /// SQLite's `PRAGMA` and `ATTACH`, whose `key` encrypts the file.
    Key,
    /// `SET name = value`.
    Settings,
}

/// The options of a user mapping that are kept.
const MAPPING_OPTIONS: [&str; 7] = [
    "user",
    "username",
    "login",
    "passwordrequired",
    "sslcert",
    "sslkey",
    "usescrampassthrough",
];

/// The words a statement starts with. One that starts with another is misspelled or cut off.
const VERBS: [&str; 77] = [
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "REPLACE",
    "WITH",
    "VALUES",
    "TABLE",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "RENAME",
    "COMMENT",
    "GRANT",
    "REVOKE",
    "SET",
    "RESET",
    "SHOW",
    "EXPLAIN",
    "DESCRIBE",
    "DESC",
    "ANALYZE",
    "VACUUM",
    "BEGIN",
    "START",
    "COMMIT",
    "ROLLBACK",
    "ABORT",
    "END",
    "SAVEPOINT",
    "RELEASE",
    "DO",
    "CALL",
    "EXECUTE",
    "EXEC",
    "PREPARE",
    "DEALLOCATE",
    "DECLARE",
    "FETCH",
    "MOVE",
    "CLOSE",
    "COPY",
    "LOCK",
    "UNLOCK",
    "USE",
    "PRAGMA",
    "ATTACH",
    "DETACH",
    "REINDEX",
    "CLUSTER",
    "REFRESH",
    "LISTEN",
    "NOTIFY",
    "UNLISTEN",
    "DISCARD",
    "CHECKPOINT",
    "LOAD",
    "IMPORT",
    "SECURITY",
    "REASSIGN",
    "CHANGE",
    "STOP",
    "FLUSH",
    "KILL",
    "OPTIMIZE",
    "CHECK",
    "REPAIR",
    "CHECKSUM",
    "CACHE",
    "HANDLER",
    "INSTALL",
    "PURGE",
    "IF",
    "FROM",
    "HELP",
];

/// The words after `CREATE` or `ALTER` that say what it is about.
const OBJECTS: [&str; 58] = [
    "TABLE",
    "VIEW",
    "MATERIALIZED",
    "INDEX",
    "SEQUENCE",
    "DATABASE",
    "SCHEMA",
    "FUNCTION",
    "PROCEDURE",
    "ROUTINE",
    "TRIGGER",
    "TYPE",
    "DOMAIN",
    "EXTENSION",
    "SERVER",
    "FOREIGN",
    "SUBSCRIPTION",
    "PUBLICATION",
    "POLICY",
    "RULE",
    "SYSTEM",
    "DEFAULT",
    "EVENT",
    "TEMP",
    "TEMPORARY",
    "UNLOGGED",
    "UNIQUE",
    "OR",
    "VIRTUAL",
    "GLOBAL",
    "LOCAL",
    "AGGREGATE",
    "CAST",
    "COLLATION",
    "CONVERSION",
    "LANGUAGE",
    "LARGE",
    "OPERATOR",
    "TABLESPACE",
    "TEXT",
    "STATISTICS",
    "ACCESS",
    "TRANSFORM",
    "INSTANCE",
    "LOGFILE",
    "UNDO",
    "RESOURCE",
    "SPATIAL",
    "FULLTEXT",
    "DEFINER",
    "ALGORITHM",
    "SQL",
    "TRUSTED",
    "ROLE",
    "USER",
    "GROUP",
    "RECURSIVE",
    "CONSTRAINT",
];

/// The words before a literal in a statement about users that make it something else.
const DESCRIBED: [&str; 13] = [
    "ROLE",
    "USER",
    "GROUP",
    "EXISTS",
    "FOR",
    "TO",
    "UNTIL",
    "COMMENT",
    "ATTRIBUTE",
    "SUBJECT",
    "ISSUER",
    "CIPHER",
    "VIA",
];

/// How many pieces before a literal can hold the `dblink` it is an argument of.
const ARGUMENTS: usize = 8;

pub(super) struct Found {
    pub hits: Vec<Hit>,
    /// The text sets the password of a user.
    pub sets_password: bool,
    /// The text sets a password or names options that can be one.
    pub sensitive: bool,
}

pub(super) fn find(text: &str, pieces: &[Piece], flavor: Flavor, reading: Reading) -> Found {
    let mut finder = Finder {
        text,
        pieces,
        flavor,
        reading,
        found: Found {
            hits: Vec::new(),
            sets_password: false,
            sensitive: false,
        },
    };
    finder.run();
    let mut found = finder.found;
    if pieces.iter().any(|piece| !piece.closed)
        && let Some(first) = found.hits.first_mut()
    {
        first.range.end = text.len();
    }
    found
}

fn is_word(text: &str, pieces: &[Piece], index: Option<usize>, word: &str) -> bool {
    let piece = index.and_then(|index| pieces.get(index));
    piece.is_some_and(|piece| piece.kind == PieceKind::Word && text[piece.range.clone()].eq_ignore_ascii_case(word))
}

/// Whether the literal at `index` is the body of a function or a `DO` block.
pub(super) fn is_code(text: &str, pieces: &[Piece], index: usize) -> bool {
    let follows = |back: usize, word: &str| is_word(text, pieces, index.checked_sub(back), word);
    follows(1, "DO") || follows(1, "AS") || follows(2, "LANGUAGE")
}

/// How sure the words before the literal or name at `index` make it a connection string.
pub(super) fn trust(text: &str, pieces: &[Piece], index: usize) -> Trust {
    let follows = |back: usize, word: &str| is_word(text, pieces, index.checked_sub(back), word);
    let is_argument =
        follows(1, "CONNECTION") || follows(1, "ATTACH") || (follows(1, "DATABASE") && follows(2, "ATTACH"));
    let is_open = pieces.get(index).is_some_and(|piece| !piece.closed);
    if is_argument || is_open {
        return Trust::Certain;
    }
    let before = pieces.get(..index).unwrap_or_default().iter().rev().take(ARGUMENTS);
    let is_of_dblink = before
        .map(|piece| &text[piece.range.clone()])
        .take_while(|word| *word != ";")
        .filter_map(|word| word.get(..6))
        .any(|start| start.eq_ignore_ascii_case("dblink"));
    match is_of_dblink {
        true => Trust::IfItStartsAsOne,
        false => Trust::Nothing,
    }
}

struct Finder<'a> {
    text: &'a str,
    /// Without the comments, which can stand between any two of them.
    pieces: &'a [Piece],
    flavor: Flavor,
    reading: Reading,
    found: Found,
}

impl Finder<'_> {
    fn run(&mut self) {
        let mut context = match self.reading.sets_password || self.is_garbled() {
            true => Context::Account,
            false => Context::Plain,
        };
        self.found.sets_password = context == Context::Account;
        self.found.sensitive = self.found.sets_password;
        let mut stores_rows = false;
        let mut listed = false;
        let mut at = 0;
        while at < self.pieces.len() {
            if self.symbol(at, ";") {
                context = Context::Plain;
                stores_rows = false;
                at += 1;
                continue;
            }
            stores_rows |= self.word(at, &["UPDATE", "MERGE", "INSERT"])
                || (self.word(at, &["REPLACE"]) && self.word(at + 1, &["INTO"]));
            if let Some((entered, next)) = self.enters(at, context, stores_rows) {
                context = entered;
                listed = false;
                self.found.sets_password |= context == Context::Account;
                self.found.sensitive |= context != Context::Settings;
                at = next;
                continue;
            }
            if self.symbol(at, "(") && self.word_before(at, 1, &["OPTIONS"]) {
                listed = true;
            } else if self.symbol(at, ")") {
                listed = false;
            }
            let password = match context {
                Context::Plain => None,
                Context::Account => self.account(at),
                Context::Options => self.option(at, listed),
                Context::Mapping => self.option(at, listed).or_else(|| self.mapping(at, listed)),
                Context::Key => self.key(at),
                Context::Settings => self.setting(at),
            };
            at = match password.or_else(|| self.after_password(at)) {
                Some(password) => self.hide(password),
                None => at + 1,
            };
        }
    }

    fn slice(&self, at: usize) -> &str {
        self.pieces.get(at).map_or("", |piece| &self.text[piece.range.clone()])
    }

    fn content(&self, at: usize) -> &str {
        self.pieces
            .get(at)
            .map_or("", |piece| &self.text[piece.content.clone()])
    }

    fn is(&self, at: usize, kind: PieceKind) -> bool {
        self.pieces.get(at).is_some_and(|piece| piece.kind == kind)
    }

    fn word(&self, at: usize, words: &[&str]) -> bool {
        self.is(at, PieceKind::Word) && words.iter().any(|word| self.slice(at).eq_ignore_ascii_case(word))
    }

    fn word_before(&self, at: usize, back: usize, words: &[&str]) -> bool {
        at.checked_sub(back).is_some_and(|before| self.word(before, words))
    }

    fn symbol(&self, at: usize, symbol: &str) -> bool {
        self.is(at, PieceKind::Other) && self.slice(at) == symbol
    }

    fn symbol_before(&self, at: usize, symbol: &str) -> bool {
        at.checked_sub(1).is_some_and(|before| self.symbol(before, symbol))
    }

    fn is_literal(&self, at: usize) -> bool {
        self.pieces
            .get(at)
            .is_some_and(|piece| matches!(piece.kind, PieceKind::Literal(_)))
    }

    fn is_quoted(&self, at: usize) -> bool {
        self.is_literal(at) || self.is(at, PieceKind::Name)
    }

    /// Whether the word at `at` is `IDENTIFIED`, also when its end is misspelled.
    fn is_identified(&self, at: usize) -> bool {
        let start = self.slice(at).get(..7);
        self.is(at, PieceKind::Word) && start.is_some_and(|start| start.eq_ignore_ascii_case("IDENTIF"))
    }

    /// Whether the SQL mentions a password and does not start as any statement does: a word is
    /// misspelled, or it is a part of a statement run on its own.
    fn is_garbled(&self) -> bool {
        let mentions = |at: usize| {
            let is_password = self.is(at, PieceKind::Word) && without_dashes(self.slice(at)).ends_with("password");
            is_password || self.is_identified(at)
        };
        if !self.reading.code || !(0..self.pieces.len()).any(mentions) {
            return false;
        }
        let Some(first) = (0..self.pieces.len()).find(|at| !self.symbol(*at, "(")) else {
            return false;
        };
        if self.word(first, &["CREATE", "ALTER"]) {
            return self.is(first + 1, PieceKind::Word) && !self.word(first + 1, &OBJECTS);
        }
        self.is(first, PieceKind::Word) && !self.word(first, &VERBS)
    }

    /// The context the words at `at` start and where to go on in it.
    fn enters(&self, at: usize, context: Context, stores_rows: bool) -> Option<(Context, usize)> {
        if self.is_identified(at) {
            let sets_password = self.word(at + 1, &["BY", "VIA"])
                || (self.word(at + 1, &["WITH"]) && !self.word(at + 2, &["ROLLUP", "TIES"]))
                || (self.word(at + 1, &["AS"]) && context == Context::Account);
            return sets_password.then_some((Context::Account, at + 1));
        }
        if self.word(at, &["CREATE", "ALTER"]) {
            return self.enters_definition(at);
        }
        let replicates = (self.word(at, &["START"])
            && self.word(at + 1, &["SLAVE", "REPLICA", "GROUP_REPLICATION", "ALL"]))
            || (self.word(at, &["CHANGE"]) && self.word(at + 1, &["MASTER", "REPLICATION"]));
        if replicates {
            return Some((Context::Options, at + 1));
        }
        if at == 0 || self.symbol_before(at, ";") {
            if self.word(at, &["CHANGE"]) {
                return Some((Context::Options, at + 1));
            }
            if self.word(at, &["PRAGMA", "ATTACH"]) {
                return Some((Context::Key, at + 1));
            }
        }
        self.enters_set(at, context, stores_rows)
    }

    fn enters_definition(&self, at: usize) -> Option<(Context, usize)> {
        let replaces = self.word(at + 1, &["OR"]) && self.word(at + 2, &["REPLACE"]);
        let object = at + if replaces { 3 } else { 1 };
        if self.word(object, &["USER"]) && self.word(object + 1, &["MAPPING"]) {
            return Some((Context::Mapping, object + 2));
        }
        if self.word(object, &["ROLE", "USER", "GROUP"]) {
            return Some((Context::Account, object + 1));
        }
        let has_options = self.word(object, &["SERVER", "SUBSCRIPTION", "FOREIGN"]);
        has_options.then_some((Context::Options, object + 1))
    }

    /// `SET` starts a statement, or a part of one, unless it stores rows: `UPDATE users SET
    /// password` is not `SET PASSWORD`.
    fn enters_set(&self, at: usize, context: Context, stores_rows: bool) -> Option<(Context, usize)> {
        let in_options = matches!(context, Context::Options | Context::Mapping);
        let starts_statement = self.word_before(at, 1, &["BEGIN", "THEN", "ELSE", "DO", "LOOP"]);
        if in_options || !self.word(at, &["SET"]) || (stores_rows && !starts_statement) {
            return None;
        }
        let sets_password = self.word(at + 1, &["PASSWORD", "ENCRYPTED", "UNENCRYPTED"]) || self.word(at + 2, &["FOR"]);
        Some(match sets_password {
            true => (Context::Account, at + 1),
            false => (Context::Settings, at + 1),
        })
    }

    /// The literal right after the word `PASSWORD`, where hardly any other SQL has one.
    fn after_password(&self, at: usize) -> Option<usize> {
        let value = at + if self.word(at + 1, &["TO"]) { 2 } else { 1 };
        (self.word(at, &["PASSWORD"]) && self.is_literal(value)).then_some(value)
    }

    /// The password at or after `at` in a statement about users.
    fn account(&self, at: usize) -> Option<usize> {
        let names_password =
            self.word(at, &["PASSWORD", "OLD_PASSWORD"]) && !self.word_before(at, 1, &["CURRENT", "OLD", "RANDOM"]);
        let replaces = self.word(at, &["REPLACE"]) && !self.word_before(at, 1, &["OR"]);
        if names_password || replaces || self.word(at, &["BY", "AS", "USING"]) || self.symbol(at, "=") {
            return self.value(at);
        }
        (self.reading.strict && self.is_literal(at) && !self.is_known(at)).then_some(at)
    }

    /// Whether the literal at `at` is a name, a date or a description by what is around it.
    fn is_known(&self, at: usize) -> bool {
        let is_plugin = self.word_before(at, 1, &["WITH"]) && at >= 2 && self.is_identified(at - 2);
        is_plugin
            || self.symbol(at + 1, "@")
            || self.symbol_before(at, "@")
            || self.symbol_before(at, ",")
            || self.word_before(at, 1, &DESCRIBED)
    }

    fn is_name(&self, at: usize) -> bool {
        self.is(at, PieceKind::Word) || self.is_quoted(at)
    }

    /// The secret the option at `at` is given. `listed` says that `at` is in the parentheses after
    /// `OPTIONS`, and not among the columns of a foreign table.
    fn option(&self, at: usize, listed: bool) -> Option<usize> {
        if !self.reading.strict || !self.is_name(at) {
            return None;
        }
        let name = without_dashes(self.content(at));
        let is_password = name.contains("pass") && name != "passwordrequired";
        let is_given = listed || self.symbol(at + 1, "=") || self.is_quoted(at + 1);
        match is_given && (is_password || is_secret(&name)) {
            true => self.value(at),
            false => None,
        }
    }

    /// The literal at `at` when it is the value of an option not known to be harmless.
    fn mapping(&self, at: usize, listed: bool) -> Option<usize> {
        if !self.reading.strict || !listed || !self.is_literal(at) {
            return None;
        }
        let name = at.checked_sub(if self.symbol_before(at, "=") { 2 } else { 1 })?;
        let is_kept = MAPPING_OPTIONS.contains(&without_dashes(self.content(name)).as_str());
        (!is_kept).then_some(at)
    }

    /// The key `PRAGMA key = …`, or `ATTACH … KEY …`, encrypts a file with.
    fn key(&self, at: usize) -> Option<usize> {
        let names_key = self.word(at, &["KEY", "REKEY", "HEXKEY", "HEXREKEY", "TEXTKEY", "TEXTREKEY"]);
        let is_given = self.symbol(at + 1, "=") || self.symbol(at + 1, "(") || self.is_quoted(at + 1);
        match self.reading.strict && names_key && is_given {
            true => self.value(at),
            false => None,
        }
    }

    /// The value of a setting with a secret's name, such as `app.jwt_secret`. An expression, or a
    /// column a trigger sets, is not one.
    fn setting(&self, at: usize) -> Option<usize> {
        let of_row = self.symbol_before(at, ".") && self.word_before(at, 2, &["NEW", "OLD"]);
        let is_given = self.symbol(at + 1, "=")
            || self.word(at + 1, &["TO"])
            || (self.symbol(at + 1, ":") && self.symbol(at + 2, "="));
        let names_secret = self.is_name(at) && is_secret(self.content(at));
        if !self.reading.strict || of_row || !is_given || !names_secret {
            return None;
        }
        let value = self.value(at)?;
        let is_word = self.flavor != Flavor::MySql
            && self.is(value, PieceKind::Word)
            && !self.word(value, &["DEFAULT"])
            && !self.symbol(value + 1, ".")
            && !self.symbol(value + 1, "(");
        (self.is_quoted(value) || is_word).then_some(value)
    }

    /// Where the value after the keyword at `at` starts, past a `=`, a `TO` or a function's
    /// parenthesis; `None` when none follows, as in `PASSWORD NULL`.
    fn value(&self, at: usize) -> Option<usize> {
        let mut value = at + 1;
        while self.symbol(value, "=")
            || self.symbol(value, "(")
            || self.word(value, &["TO"])
            || (self.symbol(value, ":") && self.symbol(value + 1, "="))
        {
            value += 1;
        }
        let first = self.pieces.get(value)?;
        if self.is_quoted(value) {
            return Some(value);
        }
        let options = ["EXPIRE", "HISTORY", "REUSE", "REQUIRE", "RANDOM", "FOR"];
        let not_a_value = match first.kind {
            PieceKind::Word => {
                self.word(value, &["NULL", "PASSWORD", "OLD_PASSWORD"])
                    || (self.flavor != Flavor::Postgres && self.word(value, &options))
            }
            _ => [",", ")", ";"].contains(&self.slice(value)) || self.text[first.range.start..].starts_with("*/"),
        };
        (self.reading.bare && !not_a_value).then_some(value)
    }

    /// Hides the value at `at` and returns where to go on.
    fn hide(&mut self, at: usize) -> usize {
        let Some(first) = self.pieces.get(at) else {
            return at + 1;
        };
        let start = first.range.start;
        let is_quoted = self.is_quoted(at);
        let end = match is_quoted {
            true => self.quoted_end(at),
            false => self.bare_end(at),
        };
        let mut next = at;
        let mut passwords = Vec::new();
        while let Some(piece) = self.pieces.get(next).filter(|piece| piece.range.start < end) {
            if is_quoted {
                passwords.push(match piece.kind {
                    PieceKind::Literal(quoting) => Text::decode(self.text, piece.content.clone(), quoting).text,
                    _ => self.text[piece.content.clone()].to_owned(),
                });
            }
            next += 1;
        }
        self.found.hits.push(Hit::value(start..end, passwords));
        next.max(at + 1)
    }

    /// The end of a password in quotes, with the literals that continue it. Something right after
    /// its quote means the password holds one, so where it ends is unknown.
    fn quoted_end(&self, at: usize) -> usize {
        let mut last = at;
        loop {
            if self.is_literal(last + 1) {
                last += 1;
            } else if self.word(last + 1, &["UESCAPE"]) && self.is_literal(last + 2) {
                last += 2;
            } else {
                break;
            }
        }
        let end = self.pieces.get(last).map_or(self.text.len(), |piece| piece.range.end);
        let rest = &self.text[end..];
        let ends = rest.is_empty()
            || rest.starts_with(|c: char| is_blank(c) || matches!(c, ',' | ';' | ')'))
            || ["*/", "::", "||"].iter().any(|after| rest.starts_with(after));
        if ends { end } else { self.text.len() }
    }

    /// The end of a password without quotes: that of the statement, as it can hold spaces.
    fn bare_end(&self, at: usize) -> usize {
        let terminator = (at..self.pieces.len()).find(|at| self.symbol(*at, ";"));
        let end = terminator
            .and_then(|at| self.pieces.get(at))
            .map_or(self.text.len(), |piece| piece.range.start);
        self.text[..end].trim_end_matches(is_blank).len()
    }
}
