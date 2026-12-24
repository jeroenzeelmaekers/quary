//! The passwords in connection strings: `key=value` pairs and URLs.

use std::ops::Range;

use crate::connection::percent;

use super::{Hit, LEFT_OUT, is_secret};

pub(super) fn find(text: &str) -> Vec<Hit> {
    let mut found = Vec::new();
    pairs(text, &mut found);
    urls(text, &mut found);
    found.retain(|range| !range.is_empty());
    let hit = |range: Range<usize>| Hit {
        mark: LEFT_OUT.to_owned(),
        passwords: variants(&text[range.clone()]),
        range,
    };
    found.into_iter().map(hit).collect()
}

/// What the server may call the password `value` was typed as.
fn variants(value: &str) -> Vec<String> {
    let bare = value.trim_matches(['\'', '"', '{', '}']);
    let unescaped = bare.replace("\\'", "'").replace("\\\\", "\\");
    let decoded = percent::decode(bare).ok();
    [Some(bare.to_owned()), Some(unescaped), decoded]
        .into_iter()
        .flatten()
        .collect()
}

fn pairs(text: &str, found: &mut Vec<Range<usize>>) {
    for (at, _) in text.match_indices('=') {
        let before = text[..at].trim_end();
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let lead = before.trim_end_matches(is_name);
        let name = &before[lead.len()..];
        let lead = lead.chars().next_back();
        let in_url = matches!(lead, Some('?' | '&'));
        if !is_secret(name) || (name.eq_ignore_ascii_case("key") && !in_url) {
            continue;
        }
        let value = text[at + 1..].trim_start();
        let len = match value.chars().next() {
            Some(quote @ ('\'' | '"')) => enclosed(value, quote),
            Some('{') => enclosed(value, '}'),
            _ => unquoted(value, in_url, lead == Some(';')),
        };
        let start = text.len() - value.len();
        if !value[..len].chars().all(|c| c == '%') {
            found.push(start..start + len);
        }
    }
}

/// The length of a value that starts with a quote, up to and with `closing`.
fn enclosed(value: &str, closing: char) -> usize {
    let mut escaped = false;
    for (at, c) in value.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == closing => return at + 1,
            _ => {}
        }
    }
    value.len()
}

fn unquoted(value: &str, in_url: bool, after_semicolon: bool) -> usize {
    let mut escaped = false;
    for (at, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '&' if in_url => return at,
            ';' if after_semicolon => return at,
            c if c.is_whitespace() => return at,
            _ => {}
        }
    }
    value.len()
}

/// What follows the user's `:` up to the last `@`, since a password that was not encoded can hold
/// any character. Without an `@` it is what follows a host's `:` unless that is a port.
fn urls(text: &str, found: &mut Vec<Range<usize>>) {
    for (at, separator) in text.match_indices("://") {
        let start = at + separator.len();
        let rest = &text[start..];
        let rest = &rest[..rest.find(separator).unwrap_or(rest.len())];
        let url = rest.split(char::is_whitespace).next().unwrap_or_default();
        if let Some(end) = url.rfind('@') {
            if let Some(colon) = url[..end].find(':') {
                found.push(start + colon + 1..start + end);
            }
            continue;
        }
        let authority = url.split(['/', '?', '#', '\'', '"']).next().unwrap_or_default();
        let is_host = |host: &str| {
            let port = host.rsplit_once(':').map_or("", |(_, port)| port);
            host.starts_with('[') || port.bytes().all(|byte| byte.is_ascii_digit())
        };
        if authority.split(',').all(is_host) {
            continue;
        }
        if let Some(colon) = authority.find(':') {
            let line = rest.lines().next().unwrap_or_default();
            let end = line.rfind('@').unwrap_or(url.len());
            found.push(start + colon + 1..start + end);
        }
    }
}
