//! Taking credentials out of text before it is written down.

use std::fmt;
use std::ops::Range;

use crate::connection::percent;
use crate::connection::{Password, parse_connection_url};

/// What stands in the place of a credential.
pub const HIDDEN: &str = "[redacted]";

/// The words that name a secret when a `=` or `:` follows them, also at the end of a longer name
/// such as `PGPASSWORD` or `sslpassword`.
const SECRET_NAMES: [&str; 8] = [
    "password",
    "passphrase",
    "passwd",
    "pass",
    "pwd",
    "secret",
    "token",
    "apikey",
];

/// Text that may be written to a log or a crash report: it is written in the source, or a
/// [`Redactor`] cleaned it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redacted(String);

impl Redacted {
    pub fn fixed(text: &'static str) -> Redacted {
        Redacted(text.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first `max` characters, then `…` when there were more.
    pub fn shortened(mut self, max: usize) -> Redacted {
        if let Some((end, _)) = self.0.char_indices().nth(max) {
            self.0.truncate(end);
            self.0.push('…');
        }
        self
    }
}

impl fmt::Display for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Cleans text of the credentials it can recognise, in URLs and `name=value` pairs, and of the
/// secrets it was told about, wherever they are. When in doubt it hides too much.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
    home: Option<String>,
}

impl Redactor {
    /// Knows the target a driver connects to and every password in it, also when the target is
    /// not a valid URL.
    pub fn for_target(target: &str) -> Redactor {
        let mut redactor = Redactor::default().secret(target);
        if let Some(raw) = raw_password(target) {
            redactor = redactor.secret(raw);
            if let Ok(decoded) = percent::decode(raw) {
                redactor = redactor.secret(&decoded);
            }
        }
        if let Ok(parsed) = parse_connection_url(target) {
            for password in [parsed.password, parsed.client_key_passphrase].into_iter().flatten() {
                redactor = redactor.password(&password);
            }
        }
        redactor
    }

    pub fn password(self, password: &Password) -> Redactor {
        self.secret(password.expose())
    }

    /// Shows the folder `home`, whose name is often the user's, as `~`.
    pub fn home(mut self, home: &str) -> Redactor {
        self.home = (home.len() > 1).then(|| home.trim_end_matches('/').to_owned());
        self
    }

    fn secret(mut self, secret: &str) -> Redactor {
        for form in [secret.to_owned(), percent::encode(secret, percent::USERINFO)] {
            if !form.is_empty() && !self.secrets.contains(&form) {
                self.secrets.push(form);
            }
        }
        self
    }

    /// `text` on one line, without its credentials.
    pub fn clean(&self, text: &str) -> Redacted {
        Redacted(self.clean_lines(text).0.replace('\n', " "))
    }

    /// `text` without its credentials, its line breaks kept.
    pub fn clean_lines(&self, text: &str) -> Redacted {
        let mut hidden = Vec::new();
        for secret in &self.secrets {
            hidden.extend(text.match_indices(secret.as_str()).map(|(at, _)| at..at + secret.len()));
        }
        url_credentials(text, &mut hidden);
        named_secrets(text, &mut hidden);
        let mut out = hide(text, hidden);
        if let Some(home) = &self.home {
            out = out.replace(home.as_str(), "~");
        }
        Redacted(
            out.chars()
                .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
                .collect(),
        )
    }
}

fn raw_password(target: &str) -> Option<&str> {
    let (_, rest) = target.split_once("://")?;
    let (userinfo, _) = rest.rsplit_once('@')?;
    userinfo.split_once(':').map(|(_, password)| password)
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..].find('\n').map_or(text.len(), |at| from + at)
}

/// Everything between a `://` and the last `@` of its line, since a password that was not
/// encoded can hold any character. Without an `@`, what follows the host's `:` unless it is a port.
fn url_credentials(text: &str, hidden: &mut Vec<Range<usize>>) {
    for (at, scheme_end) in text.match_indices("://") {
        let start = at + scheme_end.len();
        let line = &text[start..line_end(text, start)];
        if let Some(end) = line.rfind('@') {
            hidden.push(start..start + end);
            continue;
        }
        let stop = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | '`');
        let authority = line.split(stop).next().unwrap_or_default();
        if authority.starts_with('[') {
            continue;
        }
        if let Some((host, port)) = authority.split_once(':') {
            let digits = port.trim_end_matches([':', ',', '.', ';', ')']);
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                let from = start + host.len() + 1;
                hidden.push(from..from + port.len());
            }
        }
    }
}

/// The values after `password=`, `"password": ` and the like: quoted ones to their closing
/// quote, others to the next space or `&`.
fn named_secrets(text: &str, hidden: &mut Vec<Range<usize>>) {
    let lower = text.to_ascii_lowercase();
    for name in SECRET_NAMES {
        for (at, _) in lower.match_indices(name) {
            let after = &text[at + name.len()..];
            let unquoted = after.strip_prefix(['"', '\'']).unwrap_or(after).trim_start();
            let Some(value) = unquoted.strip_prefix(['=', ':']) else {
                continue;
            };
            if unquoted.starts_with("::") {
                continue;
            }
            let value = value.trim_start_matches([' ', '\t']);
            let start = text.len() - value.len();
            let line = &text[start..line_end(text, start)];
            let range = match line.chars().next() {
                Some(quote @ ('"' | '\'')) => start + 1..start + 1 + quoted_len(&line[1..], quote),
                _ => {
                    let len = line.find(|c: char| c.is_whitespace() || c == '&').unwrap_or(line.len());
                    start..start + len
                }
            };
            hidden.push(range);
        }
    }
}

fn quoted_len(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == quote => return at,
            _ => {}
        }
    }
    text.len()
}

fn hide(text: &str, mut hidden: Vec<Range<usize>>) -> String {
    hidden.retain(|range| !range.is_empty());
    hidden.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in hidden {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for range in merged {
        out.push_str(&text[done..range.start]);
        out.push_str(HIDDEN);
        done = range.end;
    }
    out.push_str(&text[done..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(text: &str) -> String {
        Redactor::default().clean(text).to_string()
    }

    #[test]
    fn a_url_loses_its_credentials_and_keeps_its_host() {
        let cases = [
            (
                "cannot open postgres://app:hunter2@db.example.com:5432/shop",
                "cannot open postgres://[redacted]@db.example.com:5432/shop",
            ),
            (
                "postgres://app:p@ss/w rd?@localhost/shop",
                "postgres://[redacted]@localhost/shop",
            ),
            ("tried \"mysql://app:hunter2\"", "tried \"mysql://app:[redacted]\""),
            (
                "postgres://localhost:5432/shop is down",
                "postgres://localhost:5432/shop is down",
            ),
            (
                "postgres://localhost:5432: refused",
                "postgres://localhost:5432: refused",
            ),
            ("postgres://[::1]:5432/shop", "postgres://[::1]:5432/shop"),
        ];
        for (text, expected) in cases {
            assert_eq!(clean(text), expected);
        }
    }

    #[test]
    fn a_named_secret_loses_its_value() {
        let cases = [
            (
                "host=localhost password=hunter2 user=app",
                "host=localhost password=[redacted] user=app",
            ),
            (
                "password = 'hunter 2\\' x' user=app",
                "password = '[redacted]' user=app",
            ),
            ("at token::next", "at token::next"),
            ("PGPASSWORD=hunter2", "PGPASSWORD=[redacted]"),
            (
                "?sslpassword=hunter2&sslmode=require",
                "?sslpassword=[redacted]&sslmode=require",
            ),
            (
                "{\"password\": \"hunter2\", \"port\": 1}",
                "{\"password\": \"[redacted]\", \"port\": 1}",
            ),
            (
                "password authentication failed for user \"app\"",
                "password authentication failed for user \"app\"",
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(clean(text), expected);
        }
    }

    #[test]
    fn a_target_s_password_is_hidden_wherever_and_however_it_is_written() {
        let redactor = Redactor::for_target("postgres://app:p%40ss%20word@localhost/shop?sslpassword=k%26y");
        let text = redactor.clean("tried p@ss word, then p%40ss%20word, then the key k&y");
        assert_eq!(
            text.as_str(),
            "tried [redacted], then [redacted], then the key [redacted]"
        );
    }

    #[test]
    fn a_target_that_is_no_url_is_hidden_whole() {
        for target in ["app hunter2 localhost", "postgres://app:hun/ter2@localhost:x/shop"] {
            let redactor = Redactor::for_target(target);
            let text = redactor.clean(&format!("invalid target {target}, near hun/ter2"));
            assert!(!text.as_str().contains("ter2@"), "{text}");
            assert!(!text.as_str().contains("hunter2"), "{text}");
        }
        let broken = Redactor::for_target("postgres://app:hun/ter2@localhost:x/shop");
        assert_eq!(broken.clean("near hun/ter2").as_str(), "near [redacted]");
    }

    #[test]
    fn a_password_that_looks_like_a_url_or_a_name_leaves_nothing_behind() {
        let redactor = Redactor::default()
            .password(&Password::new("x://y@tail"))
            .password(&Password::new("pass"));
        assert_eq!(redactor.clean("got x://y@tail").as_str(), "got [redacted]");
        assert!(!redactor.clean("password=other").as_str().contains("other"));
    }

    #[test]
    fn the_home_folder_shows_as_a_tilde_and_a_line_stays_one_line() {
        let redactor = Redactor::default().home("/Users/someone");
        assert_eq!(
            redactor.clean("no /Users/someone/ca.pem\nforged\tline").as_str(),
            "no ~/ca.pem forged line"
        );
        assert_eq!(redactor.clean_lines("a\nb").as_str(), "a\nb");
        assert_eq!(Redactor::default().home("/").clean("/etc/x").as_str(), "/etc/x");
    }

    #[test]
    fn text_is_shortened_between_characters() {
        assert_eq!(Redacted::fixed("née").shortened(2).as_str(), "né…");
        assert_eq!(Redacted::fixed("née").shortened(3).as_str(), "née");
    }

    #[test]
    fn no_password_hides_nothing() {
        let redactor = Redactor::for_target("").password(&Password::new(""));
        assert_eq!(redactor.clean("connection refused").as_str(), "connection refused");
    }
}
