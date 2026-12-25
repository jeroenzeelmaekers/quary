//! The passwords in connection strings: `key=value` pairs and URLs. A `password=…` on its own is
//! more often about a column, so what else is there has to say that it is a connection string.

use std::borrow::Cow;
use std::ops::Range;

use crate::connection::percent;
use crate::split::pieces::is_blank;

use super::{Hit, LEFT_OUT, is_secret, steps};

/// How sure the SQL around a text makes it that the text is a connection string.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trust {
    Nothing,
    /// It is one if it starts with a `key=value`, such as an argument of `dblink`.
    IfItStartsAsOne,
    Certain,
}

/// The keys that make a `password=…` beside them part of a connection string.
const CONNECTION_KEYS: [&str; 11] = [
    "host", "hostaddr", "user", "username", "uid", "dbname", "database", "port", "server", "service", "sslmode",
];

/// Variables that are a password on their own, and never a column.
const VARIABLES: [&str; 2] = ["pgpassword", "mysql_pwd"];

/// The schemes of databases and queues, whose URLs are connection strings.
const SCHEMES: [&str; 16] = [
    "postgres",
    "postgresql",
    "mysql",
    "mariadb",
    "redis",
    "rediss",
    "mongodb",
    "mongodb+srv",
    "sqlserver",
    "mssql",
    "oracle",
    "clickhouse",
    "amqp",
    "amqps",
    "file",
    "sqlite",
];

/// The parameters that encrypt the file a `file:` URL names.
const FILE_KEYS: [&str; 3] = ["key", "hexkey", "textkey"];

const QUOTES: [char; 3] = ['\'', '"', '`'];

pub(super) fn find(text: &str, trust: Trust) -> Vec<Hit> {
    let urls = urls(text, trust);
    let pairs = pairs(text, trust, &urls.found);
    let hit = |range: Range<usize>| Hit {
        range,
        mark: LEFT_OUT.to_owned(),
        passwords: Vec::new(),
    };
    urls.passwords.into_iter().chain(pairs).map(hit).collect()
}

/// What the server may call the password `value` was typed as.
pub(super) fn variants(value: &str) -> Vec<String> {
    let bare = value.trim_matches(['\'', '"', '{', '}']);
    let unescaped = bare.replace("\\'", "'").replace("\\\\", "\\");
    let decoded = percent::decode(bare).ok();
    [Some(bare.to_owned()), Some(unescaped), decoded]
        .into_iter()
        .flatten()
        .collect()
}

pub(super) fn is_one_of(name: &str, names: &[&str]) -> bool {
    names.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// The passwords of `key=value` pairs. Every value is read once, so the work stays in proportion
/// to the text.
fn pairs(text: &str, trust: Trust, urls: &[Url]) -> Vec<Range<usize>> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let is_file = text
        .trim_start()
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
    let mut urls = urls.iter().peekable();
    let mut values = Values::default();
    let mut found = Vec::new();
    let mut waiting = Vec::new();
    let (mut read, mut last_end) = (0, 0);
    let (mut is_connection, mut is_first) = (false, true);
    for (at, _) in text.match_indices('=') {
        if at < read {
            continue;
        }
        let before = text[read..at].trim_end_matches(is_blank);
        let encoded = read + before.trim_end_matches(|c| is_name(c) || c == '%').len();
        let start = match text[..encoded].ends_with(['?', '&']) {
            true => encoded,
            false => read + before.trim_end_matches(is_name).len(),
        };
        let typed = &text[start..read + before.len()];
        let decoded = Some(typed).filter(|typed| typed.contains('%'));
        let decoded = decoded.and_then(|typed| percent::decode(typed).ok());
        let name = &*decoded.map_or(Cow::Borrowed(typed), Cow::Owned);
        if name.is_empty() {
            read = at + 1;
            continue;
        }
        let lead = text[..start].chars().next_back();
        let in_url = matches!(lead, Some('?' | '&'));
        let gap = text.get(last_end..start).unwrap_or_default();
        let is_beside = gap.chars().all(|c| is_blank(c) || matches!(c, ';' | '&' | ','));
        if is_first || !is_beside {
            is_connection = trust == Trust::Certain || (trust != Trust::Nothing && is_beside);
            waiting.clear();
        }
        is_first = false;
        while urls.next_if(|url| url.range.end <= start).is_some() {}
        let url = urls.peek().filter(|url| in_url && url.range.start <= start);
        let in_connection = in_url && (is_file || url.is_some_and(|url| url.connects));
        let in_web_address = url.is_some_and(|url| !url.connects);

        let value = text.len() - text[at + 1..].trim_start_matches(is_blank).len();
        let is_password = is_secret(name) || (is_file && in_url && is_one_of(name, &FILE_KEYS));
        let end = match is_password {
            true => values.password_end(text, value, in_url, lead == Some(';')),
            false => values.other_end(text, value),
        };
        last_end = end.max(at + 1);
        steps::add(last_end - start);
        let is_quoted = text[value..].starts_with(['\'', '"', '{']);
        read = if is_password || is_quoted { last_end } else { at + 1 };
        if is_one_of(name, &CONNECTION_KEYS) && !in_web_address {
            is_connection = true;
            found.append(&mut waiting);
        }
        if is_password && end > value && !is_placeholder(&text[value..end]) {
            let is_certain = is_connection || in_connection || is_one_of(name, &VARIABLES);
            let list = if is_certain { &mut found } else { &mut waiting };
            list.push(value..end);
        }
    }
    found
}

/// Whether `value` stands for one that is filled in later, as in `format('password=%s', …)`.
fn is_placeholder(value: &str) -> bool {
    let number = value.strip_prefix('$').unwrap_or_default();
    matches!(value, "?" | "%s" | "%L" | "%I")
        || value.chars().all(|c| c == '%')
        || (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Finds where values end, and remembers the quotes that nothing closes any more.
#[derive(Default)]
struct Values {
    never_closed: Vec<char>,
}

impl Values {
    /// The end of the value at `start` when it is in quotes or braces that close.
    fn enclosed_end(&mut self, text: &str, start: usize) -> Option<usize> {
        let closing = match text[start..].chars().next()? {
            quote @ ('\'' | '"') => quote,
            '{' => '}',
            _ => return None,
        };
        if self.never_closed.contains(&closing) {
            return None;
        }
        let mut escaped = false;
        for (at, c) in text[start..].char_indices().skip(1) {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                c if c == closing => return Some(start + at + 1),
                _ => {}
            }
        }
        self.never_closed.push(closing);
        None
    }

    /// Where the password at `start` ends: the end of `text` when its quote stays open.
    fn password_end(&mut self, text: &str, start: usize, in_url: bool, after_semicolon: bool) -> usize {
        if text[start..].starts_with(['\'', '"', '{']) {
            return self.enclosed_end(text, start).unwrap_or(text.len());
        }
        let mut escaped = false;
        for (at, c) in text[start..].char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '&' if in_url => return start + at,
                ';' if after_semicolon => return start + at,
                c if is_blank(c) => return start + at,
                _ => {}
            }
        }
        text.len()
    }

    /// Where any other value ends: before whatever can be the start of another pair.
    fn other_end(&mut self, text: &str, start: usize) -> usize {
        let ends = |c: char| is_blank(c) || matches!(c, '=' | '?' | '&' | ';' | ',' | '(' | ')' | '\'' | '"');
        self.enclosed_end(text, start)
            .unwrap_or_else(|| text[start..].find(ends).map_or(text.len(), |at| start + at))
    }
}

#[derive(Default)]
struct Urls {
    passwords: Vec<Range<usize>>,
    found: Vec<Url>,
}

struct Url {
    range: Range<usize>,
    /// It is of a database or has a user, so its parameters can be passwords too.
    connects: bool,
}

/// The passwords before the `@` of a URL's authority. The password of a database's URL that was not
/// encoded can hold a `/` or an `@` itself, so there it goes up to the last `@`.
fn urls(text: &str, trust: Trust) -> Urls {
    let mut found = Urls::default();
    for (at, separator) in text.match_indices("://") {
        let start = at + separator.len();
        let rest = &text[start..];
        let rest = &rest[..rest.find(separator).unwrap_or(rest.len())];
        steps::add(rest.len());
        let url = rest.split(is_blank).next().unwrap_or_default();
        let ends = |c: char| matches!(c, '/' | '?' | '#') || QUOTES.contains(&c);
        let authority = url.split(ends).next().unwrap_or_default();
        let in_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-');
        let scheme = &text[text[..at].trim_end_matches(in_scheme).len()..at];
        let is_database = is_one_of(scheme, &SCHEMES);
        let user_end = match authority.rfind('@') {
            Some(end) if is_database && !url[end..].contains(QUOTES) => url.rfind('@'),
            Some(end) => Some(end),
            None if authority.split(',').all(is_host) => None,
            None if is_database && rest.contains('@') => rest.rfind('@'),
            None => (trust != Trust::Nothing).then_some(url.len()),
        };
        if let Some(end) = user_end
            && let Some(colon) = rest[..end].find(':')
            && colon + 1 < end
        {
            found.passwords.push(start + colon + 1..start + end);
        }
        found.found.push(Url {
            range: start..start + url.len().max(user_end.unwrap_or_default()),
            connects: is_database || authority.contains('@'),
        });
    }
    found
}

/// Whether `text` is a host with or without a port, rather than a user and a password.
fn is_host(text: &str) -> bool {
    let port = text.rsplit_once(':').map_or("", |(_, port)| port);
    text.starts_with('[') || port.bytes().all(|byte| byte.is_ascii_digit())
}
