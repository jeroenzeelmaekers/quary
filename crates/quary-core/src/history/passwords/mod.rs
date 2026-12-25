//! Taking the passwords out of a statement before the history keeps it.

mod connection;
mod statement;
mod text;

#[cfg(test)]
mod tests;

/// Counts the work in tests, which is to grow with the length of the SQL and no faster.
mod steps {
    #[cfg(test)]
    thread_local! {
        static TAKEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[cfg(test)]
    pub fn add(count: usize) {
        TAKEN.with(|taken| taken.set(taken.get() + count));
    }

    #[cfg(not(test))]
    pub fn add(_: usize) {}

    #[cfg(test)]
    pub fn take() -> usize {
        TAKEN.with(|taken| taken.replace(0))
    }
}

use std::collections::HashSet;
use std::ops::Range;

use crate::split::Flavor;
use crate::split::pieces::{Piece, PieceKind, is_blank, pieces};

use connection::Trust;
use statement::{Reading, Statement, first_secret, is_nearly_secret};
use text::Text;

/// What stands where a password stood. It is the same for every password, so it says nothing
/// about the one it replaced.
pub const LEFT_OUT: &str = "[password-left-out-by-quary]";

/// What stands for a server's message that may repeat a password or a value.
pub const MESSAGE_LEFT_OUT: &str = "The server's message was left out, as it may hold a password or a value.";

/// The longest SQL that is searched, in bytes; anything longer is left out whole.
pub(super) const LONGEST: usize = 256 * 1024;

/// How many characters in a row a message and a password may not share.
const SHARED: usize = 4;

/// With more passwords than this in a statement, a message about it is left out unread.
const MANY: usize = 64;

/// How deep literals in literals are read, such as the SQL a `DO` block runs from a string.
const DEEPEST: u8 = 4;

/// What the name of a secret ends with, without its `-` and `_`.
const SECRET_ENDINGS: [&str; 19] = [
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "secretkey",
    "secretkeybase",
    "privatekey",
    "signingkey",
    "encryptionkey",
    "masterkey",
    "credential",
    "credentials",
    "passfile",
    "jwt",
    "authenticationstring",
];

/// The names of a secret that end too many other words to be one without a break before them.
const SHORT_NAMES: [&str; 2] = ["pass", "pw"];

/// What a secret is stored as, after its name: `password_hash`.
const STORED_AS: [&str; 4] = ["hash", "digest", "value", "encrypted"];

/// A statement without its passwords, and what is needed to take them out of a message about it.
pub struct Cleaned {
    pub sql: String,
    /// Every password as it was typed and as the server reads it.
    passwords: Vec<String>,
    /// A message can hold any part of a password whose end could not be told, or a value the
    /// statement ran with.
    unsure: bool,
    flavor: Flavor,
}

impl Cleaned {
    /// `message`, the server's about this statement, without the passwords, those in `internal`
    /// too: the query a function ran when it failed, if the server named one. All of the message is
    /// left out when a part of one remains, when the quoting left it unsure what a password is, and
    /// when there are placeholders, whose values a server repeats.
    pub fn message(&self, message: &str, internal: Option<&str>) -> String {
        let inside = match internal.map(|query| hide_passwords(query, self.flavor)) {
            None => None,
            Some(Some(inside)) => Some(inside),
            Some(None) => return MESSAGE_LEFT_OUT.to_owned(),
        };
        let unsure = self.unsure || inside.as_ref().is_some_and(|inside| inside.unsure);
        let passwords: Vec<&String> = self
            .passwords
            .iter()
            .chain(inside.iter().flat_map(|inside| &inside.passwords))
            .collect();
        if unsure || passwords.len() > MANY {
            return MESSAGE_LEFT_OUT.to_owned();
        }
        let mut parts = vec![message];
        for password in passwords.iter().filter(|p| p.chars().count() >= SHARED) {
            parts = parts.iter().flat_map(|part| part.split(password.as_str())).collect();
        }
        let lower = |text: &str| -> Vec<char> { text.chars().flat_map(char::to_lowercase).collect() };
        let rest: Vec<Vec<char>> = parts.iter().map(|part| lower(part)).collect();
        let runs: HashSet<&[char]> = rest.iter().flat_map(|part| part.windows(SHARED)).collect();
        let shared = passwords.iter().map(|password| lower(password)).any(|password| {
            if password.len() < SHARED {
                return rest
                    .iter()
                    .any(|part| part.windows(password.len()).any(|run| run == password));
            }
            password.windows(SHARED).any(|run| runs.contains(run))
        });
        match shared {
            true => MESSAGE_LEFT_OUT.to_owned(),
            false => parts.join(LEFT_OUT),
        }
    }
}

/// `sql` with [`LEFT_OUT`] in the place of every password it can tell is one, and the rest as it
/// is. A statement that works with rows loses what it gives a column, setting or function with a
/// secret's name or compares with it, what it stores under such a name, and the passwords in
/// connection strings and in the SQL it holds; its other data stays. Any other statement that names
/// a secret loses every literal and number it has, and what may be a password without quotes.
///
/// `None` for SQL over 256 KB, which is left out whole.
pub fn hide_passwords(sql: &str, flavor: Flavor) -> Option<Cleaned> {
    if sql.len() > LONGEST {
        return None;
    }
    let mut search = Search {
        flavor,
        unsure: false,
        takes_values: false,
    };
    let mut hits = search.find(sql, Reading::Script, 0);
    let mut passwords: Vec<String> = Vec::new();
    let mut clean = String::with_capacity(sql.len());
    let mut done = 0;
    for hit in &mut hits {
        clean.push_str(&sql[done..hit.range.start]);
        clean.push_str(&hit.mark);
        done = hit.range.end;
        passwords.append(&mut hit.passwords);
    }
    clean.push_str(&sql[done..]);
    passwords.retain(|password| !password.is_empty());
    passwords.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    passwords.dedup();
    Some(Cleaned {
        sql: clean,
        passwords,
        unsure: search.unsure || search.takes_values,
        flavor,
    })
}

/// A password in a text.
struct Hit {
    range: Range<usize>,
    /// What to put there.
    mark: String,
    passwords: Vec<String>,
}

impl Hit {
    /// A value a statement gives, which a literal takes the place of.
    fn value(range: Range<usize>, passwords: Vec<String>) -> Hit {
        Hit {
            range,
            mark: format!("'{LEFT_OUT}'"),
            passwords,
        }
    }
}

struct Search {
    flavor: Flavor,
    unsure: bool,
    /// The statement ran with values of its own.
    takes_values: bool,
}

impl Search {
    /// The passwords in `text`, in order and apart.
    fn find(&mut self, text: &str, reading: Reading, depth: u8) -> Vec<Hit> {
        let all = pieces(text, self.flavor);
        let ends = |piece: &Piece| piece.kind == PieceKind::Other && &text[piece.range.clone()] == ";";
        let mut hits = Vec::new();
        let mut is_broken = false;
        for part in all.split(ends) {
            let (comments, pieces): (Vec<Piece>, Vec<Piece>) =
                part.iter().cloned().partition(|piece| piece.kind == PieceKind::Comment);
            let statement = Statement::new(text, &pieces, reading);
            let is_data = statement.is_data();
            self.takes_values |= reading == Reading::Script && statement.takes_values();
            if reading != Reading::Prose && !is_broken && quoting_is_off(part, is_data) {
                is_broken = true;
                hits.extend(self.after_mistake(text, part, is_data));
            }
            let is_sensitive = !is_data
                && (reading != Reading::Prose || statement.starts_as_sql())
                && (statement.mentions_secret()
                    || comments
                        .iter()
                        .any(|comment| statement.holds_secret(&text[comment.content.clone()])));
            match is_sensitive {
                true => {
                    hits.extend(statement.values());
                    hits.extend(comments.iter().flat_map(|comment| self.in_comment(text, comment)));
                }
                false => hits.extend(self.in_data(text, &statement, &pieces, &comments, depth)),
            }
            if depth < DEEPEST {
                for (_, body) in pieces.iter().enumerate().filter(|(at, _)| statement.is_body(*at)) {
                    let body = std::slice::from_ref(body);
                    hits.extend(self.inside(text, body, Reading::Body, Trust::Nothing, depth));
                }
            }
        }
        let mut hits = apart(hits);
        for hit in &mut hits {
            hit.passwords.push(text[hit.range.clone()].to_owned());
        }
        hits
    }

    /// The passwords in a statement about rows, or in one that names no secret: what it gives a
    /// secret, and those in its connection strings and in the SQL it holds.
    fn in_data(
        &mut self,
        text: &str,
        statement: &Statement,
        pieces: &[Piece],
        comments: &[Piece],
        depth: u8,
    ) -> Vec<Hit> {
        let mut hits = statement.secrets_of_data();
        if depth >= DEEPEST {
            return hits;
        }
        let trust = statement.arguments();
        let mut at = 0;
        while at < pieces.len() {
            let next = statement.joined(at);
            let is_quoted = matches!(pieces[at].kind, PieceKind::Literal(_) | PieceKind::Name);
            if is_quoted && !statement.is_body(at) {
                hits.extend(self.inside(text, &pieces[at..next], Reading::Prose, trust[at], depth));
            }
            at = next;
        }
        for comment in comments {
            let comment = std::slice::from_ref(comment);
            hits.extend(self.inside(text, comment, Reading::Prose, Trust::Nothing, depth));
        }
        hits
    }

    /// The values in a comment of a statement that names a secret, and all from its first quote on
    /// when its quotes do not pair up, or from a comment inside it.
    fn in_comment(&self, text: &str, comment: &Piece) -> Vec<Hit> {
        let content = &text[comment.content.clone()];
        let pieces = pieces(content, self.flavor);
        let mut hits = Statement::new(content, &pieces, Reading::Prose).values();
        hits.extend(connection::find(content, Trust::Certain));
        let inner = pieces.iter().find(|piece| piece.kind == PieceKind::Comment);
        let unread = match quoting_is_off(&pieces, false) {
            true => first_quoted(&pieces),
            false => None,
        };
        if let Some(start) = unread.into_iter().chain(inner.map(|piece| piece.range.start)).min() {
            hits.push(Hit::value(start..content.len(), Vec::new()));
        }
        for hit in &mut hits {
            hit.range = comment.content.start + hit.range.start..comment.content.start + hit.range.end;
        }
        hits
    }

    /// All that can be a password in `text` from the statement `part` on, whose quoting is off: what
    /// is in quotes and what is not may be the wrong way round there.
    fn after_mistake(&mut self, text: &str, part: &[Piece], is_data: bool) -> Option<Hit> {
        let from = part.first()?.range.start;
        let rest = &text[from..];
        let named = first_secret(rest, |name| is_secret(name) || (!is_data && is_nearly_secret(name)));
        let named = named.map(|name| text.len() - rest[name.end..].trim_start_matches(is_blank).len());
        let connects = connection::find(rest, Trust::Certain);
        let connects = connects.iter().map(|hit| from + hit.range.start).min();
        let mention = named.into_iter().chain(connects).min()?;
        let quoted = first_quoted(part).filter(|_| !is_data);
        let start = quoted.map_or(mention, |quoted| quoted.min(mention));
        if start == text.len() {
            return None;
        }
        self.unsure = true;
        Some(Hit::value(start..text.len(), Vec::new()))
    }

    /// The passwords in what a quoted name, a comment or the literals `parts` of `text` hold.
    fn inside(&mut self, text: &str, parts: &[Piece], reading: Reading, trust: Trust, depth: u8) -> Vec<Hit> {
        let [first, ..] = parts else { return Vec::new() };
        let content = Text::of(text, parts);
        let mut hits = self.find(&content.text, reading, depth + 1);
        hits.extend(connection::find(&content.text, trust));
        let mut hits = apart(hits);
        if parts.iter().any(|part| !part.closed)
            && let Some(first) = hits.first_mut()
        {
            first.range.end = content.text.len();
            hits.truncate(1);
        }
        let doubles_quotes = matches!(first.kind, PieceKind::Literal(_)) && text[..first.content.start].ends_with('\'');
        for hit in &mut hits {
            let password = &content.text[hit.range.clone()];
            if hit.mark == LEFT_OUT {
                hit.passwords.extend(connection::variants(password));
            }
            hit.passwords.push(password.to_owned());
            hit.range = content.source(&hit.range);
            if doubles_quotes {
                hit.mark = hit.mark.replace('\'', "''");
            }
        }
        hits
    }
}

/// Whether a quote or comment is left open. Outside of statements about rows, also whether a quote
/// closes right before a word, as the second one in `'it's'` does.
fn quoting_is_off(pieces: &[Piece], is_data: bool) -> bool {
    let is_quoted = |piece: &Piece| matches!(piece.kind, PieceKind::Literal(_) | PieceKind::Name);
    let is_glued = |pair: &[Piece]| match pair {
        [first, second] => {
            let is_value = second.kind == PieceKind::Word || is_quoted(second);
            is_quoted(first) && is_value && first.range.end == second.range.start
        }
        _ => false,
    };
    pieces.iter().any(|piece| !piece.closed) || (!is_data && pieces.windows(2).any(is_glued))
}

/// Where the first piece starts that a quote or a comment's opening may have made too long.
fn first_quoted(pieces: &[Piece]) -> Option<usize> {
    let is_quoted = |piece: &&Piece| matches!(piece.kind, PieceKind::Literal(_) | PieceKind::Name) || !piece.closed;
    pieces.iter().find(is_quoted).map(|piece| piece.range.start)
}

/// `hits` in order, those that overlap as one.
fn apart(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by_key(|hit| (hit.range.start, std::cmp::Reverse(hit.range.end)));
    let mut apart: Vec<Hit> = Vec::with_capacity(hits.len());
    for mut hit in hits {
        match apart.last_mut() {
            Some(last) if hit.range.start < last.range.end => {
                last.range.end = last.range.end.max(hit.range.end);
                last.passwords.append(&mut hit.passwords);
            }
            _ => apart.push(hit),
        }
    }
    apart
}

/// Whether a column, option, setting or parameter called `name` holds a secret, by how the name
/// ends: `jwt_secret`, `password_hash` and `db_pass` do, and `token_id`, `bypass` and a plain `key`
/// do not.
pub fn is_secret(name: &str) -> bool {
    let plain = without_dashes(name);
    let plain = plain.trim_end_matches(|c: char| c.is_ascii_digit());
    let stored = STORED_AS.iter().find_map(|ending| plain.strip_suffix(ending));
    ends_in_short_name(name)
        || SECRET_ENDINGS
            .iter()
            .any(|ending| plain.ends_with(ending) || stored.is_some_and(|stored| stored.ends_with(ending)))
}

fn ends_in_short_name(name: &str) -> bool {
    let parts = parts(name);
    let mut last = parts.iter().rev().map(String::as_str);
    let named = match last.next() {
        Some(stored) if STORED_AS.contains(&stored) => last.next(),
        part => part,
    };
    named.is_some_and(|part| SHORT_NAMES.contains(&part))
}

/// The words `name` is made of: `db`, `user` and `pass` in `db_user_pass2` and in `DBUserPass`.
fn parts(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut before = ' ';
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        let is_followed_by_lowercase = chars.peek().is_some_and(|next| next.is_lowercase());
        let starts_word = c.is_uppercase() && (before.is_lowercase() || is_followed_by_lowercase);
        if !c.is_alphabetic() || starts_word {
            parts.push(String::new());
        }
        if let Some(part) = parts.last_mut().filter(|_| c.is_alphabetic()) {
            part.extend(c.to_lowercase());
        }
        before = c;
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn without_dashes(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
