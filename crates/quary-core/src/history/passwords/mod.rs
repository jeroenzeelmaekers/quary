//! Taking the passwords out of a statement before the history keeps it.

mod connection;
mod statement;
mod text;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ops::Range;

use crate::split::Flavor;
use crate::split::pieces::{Piece, PieceKind, Quoting, is_blank, pieces};

use connection::Trust;
use statement::Reading;
use text::Text;

/// What stands where a password stood. It is the same for every password, so it says nothing
/// about the one it replaced.
pub const LEFT_OUT: &str = "[password-left-out-by-quary]";

/// What stands for a server's message that repeats a part of a password.
pub const MESSAGE_LEFT_OUT: &str = "The server's message was left out, as it may hold the password.";

/// How many characters in a row a message and a password may not share.
const SHARED: usize = 4;

/// With more passwords than this in a statement, a message about it is left out unread.
const MANY: usize = 64;

/// How deep literals in literals are read, such as the SQL a `DO` block runs from a string.
const DEEPEST: u8 = 4;

/// What the name of a secret ends with, without its `-` and `_`.
const SECRET_ENDINGS: [&str; 16] = [
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "secretkey",
    "privatekey",
    "signingkey",
    "encryptionkey",
    "masterkey",
    "credential",
    "credentials",
    "passfile",
];

/// A statement without its passwords, and what is needed to take them out of a message about it.
pub struct Cleaned {
    pub sql: String,
    /// Every password as it was typed and as the server reads it.
    passwords: Vec<String>,
    /// Where a password ends could not be told, so a message can hold any part of it.
    unsure: bool,
}

impl Cleaned {
    /// `message` without the passwords; all of it is left out when a part of one remains, or
    /// when the statement's quoting left it unsure what the password is.
    pub fn message(&self, message: &str) -> String {
        if self.unsure || self.passwords.len() > MANY {
            return MESSAGE_LEFT_OUT.to_owned();
        }
        let mut parts = vec![message];
        for password in self.passwords.iter().filter(|p| p.chars().count() >= SHARED) {
            parts = parts.iter().flat_map(|part| part.split(password.as_str())).collect();
        }
        let lower = |text: &str| -> Vec<char> { text.chars().flat_map(char::to_lowercase).collect() };
        let rest: Vec<Vec<char>> = parts.iter().map(|part| lower(part)).collect();
        let runs: HashSet<&[char]> = rest.iter().flat_map(|part| part.windows(SHARED)).collect();
        let shared = self.passwords.iter().map(|password| lower(password)).any(|password| {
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
/// is. It reads the statements that set a password, options and settings with a secret's name, and
/// the connection strings and SQL inside literals, quoted names and comments. Where a statement
/// sets a password, or mentions one and its quoting is off, it hides too much when in doubt.
///
/// A value compared with or stored in a column is data, whatever the column is called.
pub fn hide_passwords(sql: &str, flavor: Flavor) -> Cleaned {
    let mut search = Search { flavor, unsure: false };
    let mut hits = search.find(sql, Reading::SQL, 0);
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
    Cleaned {
        sql: clean,
        passwords,
        unsure: search.unsure,
    }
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
}

impl Search {
    /// The passwords in `text`, in order and apart.
    fn find(&mut self, text: &str, reading: Reading, depth: u8) -> Vec<Hit> {
        let (comments, pieces): (Vec<Piece>, Vec<Piece>) = pieces(text, self.flavor)
            .into_iter()
            .partition(|piece| piece.kind == PieceKind::Comment);
        let found = statement::find(text, &pieces, self.flavor, reading);
        let mut hits = found.hits;
        if reading.is_code() {
            let mention = quoting_is_off(text, &pieces, &comments).then(|| after_first_mention(text));
            let open = found.sensitive.then(|| first_open(&pieces));
            for start in [mention.flatten(), open.flatten()].into_iter().flatten() {
                hits.push(Hit::value(start..text.len(), Vec::new()));
                self.unsure = true;
            }
        }
        if depth < DEEPEST {
            for (index, piece) in pieces.iter().enumerate() {
                let quoting = match piece.kind {
                    PieceKind::Literal(quoting) => quoting,
                    PieceKind::Name => Quoting::Doubled,
                    _ => continue,
                };
                let is_code = quoting == Quoting::Dollar && statement::is_code(text, &pieces, index);
                let trust = statement::trust(text, &pieces, index);
                hits.extend(self.inside(text, piece, quoting, Reading::within(quoting, is_code), trust, depth));
            }
            for comment in &comments {
                let reading = Reading::comment(found.sets_password);
                hits.extend(self.inside(text, comment, Quoting::Dollar, reading, Trust::Nothing, depth));
            }
        }
        let mut hits = apart(hits);
        for hit in &mut hits {
            hit.passwords.push(text[hit.range.clone()].to_owned());
        }
        hits
    }

    /// The passwords in what a literal, quoted name or comment of `text` holds.
    fn inside(
        &mut self,
        text: &str,
        piece: &Piece,
        quoting: Quoting,
        reading: Reading,
        trust: Trust,
        depth: u8,
    ) -> Vec<Hit> {
        let content = Text::decode(text, piece.content.clone(), quoting);
        let mut hits = self.find(&content.text, reading, depth + 1);
        hits.extend(connection::find(&content.text, trust));
        let mut hits = apart(hits);
        if !piece.closed
            && let Some(first) = hits.first_mut()
        {
            first.range.end = content.text.len();
            hits.truncate(1);
        }
        let doubles_quotes = quoting != Quoting::Dollar && text[..piece.content.start].ends_with('\'');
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

/// Whether a quote or comment is left open, or a quote closes right before a word, as the second
/// quote in `'it's'` does: then what is in quotes and what is not may be the wrong way round.
fn quoting_is_off(text: &str, pieces: &[Piece], comments: &[Piece]) -> bool {
    let is_quoted = |piece: &Piece| matches!(piece.kind, PieceKind::Literal(_) | PieceKind::Name);
    let starts_value = |piece: &Piece| {
        is_quoted(piece)
            || piece.kind == PieceKind::Word
            || text[piece.range.clone()].starts_with(|c: char| c.is_ascii_digit())
    };
    pieces.iter().chain(comments).any(|piece| !piece.closed)
        || pieces.windows(2).any(|pair| match pair {
            [first, second] => is_quoted(first) && first.range.end == second.range.start && starts_value(second),
            _ => false,
        })
}

/// Where the text after the first word about a password starts, whatever that word is part of.
fn after_first_mention(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let mention = ["password", "identif"]
        .iter()
        .filter_map(|word| lower.find(word).map(|at| at + word.len()))
        .min()?;
    let rest = text[mention..].trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let rest = rest.trim_start_matches(is_blank);
    (!rest.is_empty()).then(|| text.len() - rest.len())
}

fn first_open(pieces: &[Piece]) -> Option<usize> {
    pieces.iter().find(|piece| !piece.closed).map(|piece| piece.range.start)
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

/// Whether an option, setting or parameter called `name` holds a secret, by how the name ends:
/// `jwt_secret` does and `token_id` does not.
fn is_secret(name: &str) -> bool {
    let plain = without_dashes(name);
    let plain = plain.trim_end_matches(|c: char| c.is_ascii_digit());
    plain == "pass" || SECRET_ENDINGS.iter().any(|ending| plain.ends_with(ending))
}

fn without_dashes(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
