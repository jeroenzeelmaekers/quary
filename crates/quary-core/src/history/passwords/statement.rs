//! The passwords a statement sets, by the keywords before them.

use crate::split::Flavor;
use crate::split::pieces::{Piece, PieceKind, Quoting};

use super::text::Text;
use super::{Hit, LEFT_OUT, is_secret, without_dashes};

/// How sure it is that a text is SQL.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    /// A password that lost its quotes is looked for too.
    bare: bool,
    /// In a statement that sets a password, every literal not known to be something else is one.
    strict: bool,
    /// It starts in the middle of a statement that sets a password.
    sets_password: bool,
}

impl Reading {
    pub const SQL: Reading = Reading {
        bare: true,
        strict: true,
        sets_password: false,
    };

    /// What a literal holds is often prose, except in dollar quotes.
    pub fn within(quoting: Quoting) -> Reading {
        Reading {
            bare: quoting == Quoting::Dollar,
            ..Reading::SQL
        }
    }

    pub fn comment(sets_password: bool) -> Reading {
        Reading {
            bare: false,
            strict: false,
            sets_password,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Plain,
    /// `CREATE USER` and the like, `SET PASSWORD`, or after `IDENTIFIED`.
    Account,
    /// Options by name; `listed` once the parenthesis after `OPTIONS` opened.
    Options {
        mapping: bool,
        listed: bool,
    },
}

const OPTIONS: Context = Context::Options {
    mapping: false,
    listed: false,
};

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

/// The passwords, and whether `text` sets one or could.
pub(super) fn find(text: &str, pieces: &[Piece], flavor: Flavor, reading: Reading) -> (Vec<Hit>, bool) {
    let mut finder = Finder {
        text,
        pieces,
        flavor,
        reading,
        hits: Vec::new(),
    };
    let sets_password = finder.run();
    let quoting_is_off = pieces.iter().any(|piece| !piece.closed);
    if quoting_is_off && let Some(first) = finder.hits.first_mut() {
        first.range.end = text.len();
    }
    (finder.hits, sets_password)
}

/// Whether the literal at `index` is the body of a function or a `DO` block.
pub(super) fn is_code(text: &str, pieces: &[Piece], index: usize) -> bool {
    let word = |back: usize| {
        let piece = index.checked_sub(back).and_then(|at| pieces.get(at));
        piece.map_or("", |piece| &text[piece.range.clone()])
    };
    word(1).eq_ignore_ascii_case("do") || word(1).eq_ignore_ascii_case("as") || word(2).eq_ignore_ascii_case("language")
}

struct Finder<'a> {
    text: &'a str,
    /// Without the comments, which can stand between any two of them.
    pieces: &'a [Piece],
    flavor: Flavor,
    reading: Reading,
    hits: Vec<Hit>,
}

impl Finder<'_> {
    fn run(&mut self) -> bool {
        let mut context = match self.reading.sets_password {
            true => Context::Account,
            false => Context::Plain,
        };
        let mut sets_password = false;
        let mut at = 0;
        while at < self.pieces.len() {
            if self.symbol(at, ";") {
                context = Context::Plain;
                at += 1;
                continue;
            }
            if let Some((entered, next)) = self.enters(at) {
                context = entered;
                sets_password = true;
                at = next;
                continue;
            }
            let password = match context {
                Context::Plain => None,
                Context::Account if self.word(at, &["SET"]) => {
                    let name = self.setting(at + 1);
                    context = Context::Plain;
                    self.names_secret(name)
                        .then(|| self.value(name, self.word(name + 1, &["TO"])))
                        .flatten()
                }
                Context::Account => self.account(at),
                Context::Options { mapping, listed } => {
                    if self.symbol(at, "(") && self.word_before(at, &["OPTIONS"]) {
                        context = Context::Options { mapping, listed: true };
                    }
                    self.option(at, mapping, listed)
                }
            };
            at = match password {
                Some(password) => self.hide(password),
                None => at + 1,
            };
        }
        sets_password
    }

    fn slice(&self, at: usize) -> &str {
        self.pieces.get(at).map_or("", |piece| &self.text[piece.range.clone()])
    }

    fn word(&self, at: usize, words: &[&str]) -> bool {
        self.is(at, PieceKind::Word) && words.iter().any(|word| self.slice(at).eq_ignore_ascii_case(word))
    }

    fn word_before(&self, at: usize, words: &[&str]) -> bool {
        at.checked_sub(1).is_some_and(|before| self.word(before, words))
    }

    fn symbol(&self, at: usize, symbol: &str) -> bool {
        self.is(at, PieceKind::Other) && self.slice(at) == symbol
    }

    fn symbol_before(&self, at: usize, symbol: &str) -> bool {
        at.checked_sub(1).is_some_and(|before| self.symbol(before, symbol))
    }

    fn is(&self, at: usize, kind: PieceKind) -> bool {
        self.pieces.get(at).is_some_and(|piece| piece.kind == kind)
    }

    fn is_literal(&self, at: usize) -> bool {
        matches!(self.pieces.get(at), Some(piece) if matches!(piece.kind, PieceKind::Literal(_)))
    }

    fn is_quoted(&self, at: usize) -> bool {
        self.is_literal(at) || self.is(at, PieceKind::Name)
    }

    /// Whether a statement can start here, so `UPDATE users SET password` is not `SET PASSWORD`.
    fn starts_statement(&self, at: usize) -> bool {
        at == 0 || self.symbol_before(at, ";") || self.word_before(at, &["BEGIN", "THEN", "ELSE", "DO"])
    }

    /// The context the words at `at` start and where to go on in it.
    fn enters(&self, at: usize) -> Option<(Context, usize)> {
        if self.word(at, &["IDENTIFIED"]) && self.word(at + 1, &["BY", "WITH", "VIA", "AS"]) {
            return Some((Context::Account, at + 1));
        }
        if self.word(at, &["CREATE", "ALTER"]) {
            let replaces = self.word(at + 1, &["OR"]) && self.word(at + 2, &["REPLACE"]);
            let object = at + if replaces { 3 } else { 1 };
            if self.word(object, &["USER"]) && self.word(object + 1, &["MAPPING"]) {
                let mapping = Context::Options {
                    mapping: true,
                    listed: false,
                };
                return Some((mapping, object + 2));
            }
            if self.word(object, &["ROLE", "USER", "GROUP"]) {
                return Some((Context::Account, object + 1));
            }
            let has_options = self.word(object, &["SERVER", "SUBSCRIPTION", "FOREIGN"]);
            return has_options.then_some((OPTIONS, object + 1));
        }
        if !self.starts_statement(at) {
            return None;
        }
        if self.word(at, &["SET"]) && self.word(at + 1, &["PASSWORD"]) {
            return Some((Context::Account, at + 1));
        }
        let replicates =
            self.word(at, &["START"]) && self.word(at + 1, &["SLAVE", "REPLICA", "GROUP_REPLICATION", "ALL"]);
        (replicates || self.word(at, &["CHANGE", "PRAGMA", "ATTACH"])).then_some((OPTIONS, at + 1))
    }

    /// The last part of the setting's name that starts at `at`: `token` of `app.token`.
    fn setting(&self, at: usize) -> usize {
        let mut last = at;
        while self.symbol(last + 1, ".") {
            last += 2;
        }
        last
    }

    fn names_secret(&self, at: usize) -> bool {
        let is_name = self.is(at, PieceKind::Word) || self.is_quoted(at);
        is_name && is_secret(self.content(at))
    }

    fn content(&self, at: usize) -> &str {
        self.pieces
            .get(at)
            .map_or("", |piece| &self.text[piece.content.clone()])
    }

    /// The password at or after `at` in a statement about users.
    fn account(&self, at: usize) -> Option<usize> {
        let names_password = self.word(at, &["PASSWORD", "OLD_PASSWORD"])
            && !self.word_before(
                at,
                &["CURRENT", "OLD", "RANDOM", "ROLE", "USER", "GROUP", "EXISTS", "FOR"],
            );
        let replaces = self.word(at, &["REPLACE"]) && !self.word_before(at, &["OR"]);
        if names_password || replaces || self.word(at, &["BY", "AS", "USING"]) || self.symbol(at, "=") {
            return self.value(at, false);
        }
        (self.reading.strict && self.is_literal(at) && !self.is_known(at)).then_some(at)
    }

    /// Whether the literal at `at` is a name, a date or a description by what is around it.
    fn is_known(&self, at: usize) -> bool {
        let described = [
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
        let is_plugin = self.word_before(at, &["WITH"]) && at > 1 && self.word_before(at - 1, &["IDENTIFIED"]);
        is_plugin
            || self.symbol(at + 1, "@")
            || self.symbol_before(at, "@")
            || self.symbol_before(at, ",")
            || self.word_before(at, &described)
    }

    /// The secret the option at `at` is given, or the literal at `at` when it is the value of an
    /// option of a user mapping that is not known to be harmless.
    fn option(&self, at: usize, mapping: bool, listed: bool) -> Option<usize> {
        if !self.reading.strict {
            return None;
        }
        if self.names_secret(at) {
            let assigned = self.symbol(at + 1, "=") || self.symbol(at + 1, "(");
            if listed || assigned || self.is_quoted(at + 1) {
                return self.value(at, false);
            }
        }
        if !mapping || !listed || !self.is_literal(at) {
            return None;
        }
        let assigned = self.symbol_before(at, "=");
        let name = at.checked_sub(if assigned { 2 } else { 1 })?;
        let known = MAPPING_OPTIONS.contains(&without_dashes(self.content(name)).as_str());
        (!known).then_some(at)
    }

    /// Where the value after the keyword at `at` starts, past a `=` or a function's parenthesis;
    /// `None` when none follows, as in `PASSWORD NULL`.
    fn value(&self, at: usize, skip_word: bool) -> Option<usize> {
        let mut value = at + 1 + usize::from(skip_word);
        while self.symbol(value, "=") || self.symbol(value, "(") {
            value += 1;
        }
        let first = self.pieces.get(value)?;
        if self.is_quoted(value) {
            return Some(value);
        }
        let not_a_value = match first.kind {
            PieceKind::Word => {
                self.word(value, &["NULL", "PASSWORD", "OLD_PASSWORD"])
                    || (self.flavor != Flavor::Postgres
                        && self.word(value, &["EXPIRE", "HISTORY", "REUSE", "REQUIRE", "RANDOM", "FOR", "TO"]))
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
        let end = match self.is_quoted(at) {
            true => self.quoted_end(at),
            false => self.bare_end(at),
        };
        let mut next = at;
        let mut passwords = Vec::new();
        while let Some(piece) = self.pieces.get(next).filter(|piece| piece.range.start < end) {
            passwords.push(match piece.kind {
                PieceKind::Literal(quoting) => Text::decode(self.text, piece.content.clone(), quoting).text,
                _ => self.text[piece.content.clone()].to_owned(),
            });
            next += 1;
        }
        let is_one_word = next == at + 1;
        passwords.retain(|_| is_one_word || self.is_quoted(at));
        self.hits.push(Hit {
            range: start..end,
            mark: format!("'{LEFT_OUT}'"),
            passwords,
        });
        next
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
            || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')'))
            || ["*/", "::", "||"].iter().any(|after| rest.starts_with(after));
        if ends { end } else { self.text.len() }
    }

    /// The end of a password without quotes: up to the next space, and past any literal that
    /// starts before it.
    fn bare_end(&self, at: usize) -> usize {
        let Some(first) = self.pieces.get(at) else {
            return self.text.len();
        };
        let start = first.range.start;
        let word = self.text[start..].split(char::is_whitespace).next().unwrap_or_default();
        let word = word.strip_suffix("*/").unwrap_or(word);
        let mut end = start + word.trim_end_matches([',', ')', ';']).len();
        for piece in &self.pieces[at..] {
            if piece.range.start >= end.max(start + 1) {
                break;
            }
            end = end.max(piece.range.end);
        }
        end
    }
}
