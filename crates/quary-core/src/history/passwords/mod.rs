//! Taking the passwords out of a statement before the history keeps it.

mod connection;
mod statement;
mod text;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::ops::Range;

use crate::connection::is_secret_option;
use crate::split::Flavor;
use crate::split::pieces::{Piece, PieceKind, Quoting, pieces};

use statement::Reading;
use text::Text;

/// What stands where a password stood. It is the same for every password, so it says nothing
/// about the one it replaced.
pub const LEFT_OUT: &str = "[password-left-out-by-quary]";

/// What stands for a server's message that repeats a part of a password.
pub const MESSAGE_LEFT_OUT: &str = "The server's message was left out, as it may hold the password.";

/// How many characters in a row a message and a password may not share.
const SHARED: usize = 4;

/// How deep literals in literals are read, such as the SQL a `DO` block runs from a string.
const DEEPEST: u8 = 4;

/// Parts of a name that make it one of a secret, without its `-` and `_`.
const SECRET_PARTS: [&str; 9] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
];

const NOT_SECRET: [&str; 2] = ["passwordencryption", "passwordrequired"];

/// A statement without its passwords, and what is needed to take them out of a message about it.
pub struct Cleaned {
    pub sql: String,
    /// Every password as it was typed and as the server reads it.
    passwords: Vec<String>,
}

impl Cleaned {
    /// `message` without the passwords; all of it is left out when a part of one remains.
    pub fn message(&self, message: &str) -> String {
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
/// is. It reads the statements that set a password, options with a secret's name, and connection
/// strings and SQL inside literals and comments. When in doubt it hides too much.
///
/// A value compared with or stored in a column is data, whatever the column is called.
pub fn hide_passwords(sql: &str, flavor: Flavor) -> Cleaned {
    let mut hits = find(sql, flavor, Reading::SQL, 0);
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
    passwords.sort_by_key(|password| std::cmp::Reverse(password.len()));
    passwords.dedup();
    Cleaned { sql: clean, passwords }
}

/// A password in a text.
struct Hit {
    range: Range<usize>,
    /// What to put there.
    mark: String,
    passwords: Vec<String>,
}

/// The passwords in `text`, in order and apart.
fn find(text: &str, flavor: Flavor, reading: Reading, depth: u8) -> Vec<Hit> {
    let (comments, pieces): (Vec<Piece>, Vec<Piece>) = pieces(text, flavor)
        .into_iter()
        .partition(|piece| piece.kind == PieceKind::Comment);
    let (mut hits, sets_password) = statement::find(text, &pieces, flavor, reading);
    if depth < DEEPEST {
        for (index, piece) in pieces.iter().enumerate() {
            if let PieceKind::Literal(quoting) = piece.kind {
                let is_code = quoting == Quoting::Dollar && statement::is_code(text, &pieces, index);
                let reading = Reading::within(quoting);
                hits.extend(inside(text, piece, quoting, flavor, (reading, is_code), depth));
            }
        }
        for comment in &comments {
            let reading = Reading::comment(sets_password);
            hits.extend(inside(text, comment, Quoting::Dollar, flavor, (reading, false), depth));
        }
    }
    let mut hits = apart(hits);
    for hit in &mut hits {
        hit.passwords.push(text[hit.range.clone()].to_owned());
    }
    hits
}

/// The passwords in what a literal or comment of `text` holds. Code is not searched for
/// connection strings itself, since its `password = 'x'` is about a column; its literals are.
fn inside(
    text: &str,
    piece: &Piece,
    quoting: Quoting,
    flavor: Flavor,
    (reading, is_code): (Reading, bool),
    depth: u8,
) -> Vec<Hit> {
    let content = Text::decode(text, piece.content.clone(), quoting);
    let mut hits = find(&content.text, flavor, reading, depth + 1);
    if !is_code {
        hits.extend(connection::find(&content.text));
    }
    let mut hits = apart(hits);
    if !piece.closed
        && let Some(first) = hits.first_mut()
    {
        first.range.end = content.text.len();
        hits.truncate(1);
    }
    let doubles_quotes = quoting != Quoting::Dollar && text[..piece.content.start].ends_with('\'');
    for hit in &mut hits {
        hit.passwords.push(content.text[hit.range.clone()].to_owned());
        hit.range = content.source(&hit.range);
        if doubles_quotes {
            hit.mark = hit.mark.replace('\'', "''");
        }
    }
    hits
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

/// Whether an option, setting or parameter called `name` holds a secret.
fn is_secret(name: &str) -> bool {
    let plain = without_dashes(name);
    !NOT_SECRET.contains(&plain.as_str())
        && (is_secret_option(name) || plain.ends_with("pwd") || SECRET_PARTS.iter().any(|part| plain.contains(part)))
}

fn without_dashes(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
