use std::collections::BTreeMap;
use std::path::Path;

use super::config::{ConnectionConfig, SafeMode, SshSettings, TlsMode, TlsSettings, UnknownFields};

/// Something Replace would change about a connection besides its name and address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// Whether it protects the connection less than what is saved.
    pub weaker: bool,
}

impl Note {
    /// `what` goes from `now` to `then`; `None` unless the settings themselves `differ`, which two
    /// that read the same can.
    fn change(what: &str, now: &str, then: &str, differ: bool, weaker: bool) -> Option<Note> {
        let what = match weaker {
            true => format!("Weaker {what}"),
            false => format!("{} changes", capitalised(what)),
        };
        let text = match now == then {
            true => format!("{what} in a way that does not show here: {now}"),
            false => format!("{what}: {now} → {then}"),
        };
        differ.then_some(Note { text, weaker })
    }
}

/// The most characters of a name from a file that show.
pub(super) const NAME_LENGTH: usize = 80;
/// The most characters of a path from a file that show.
pub(super) const PATH_LENGTH: usize = 200;
/// The most characters that show of what stands beside a host, such as a user or a database.
pub(super) const BESIDE_HOST_LENGTH: usize = 40;
/// The most characters a host name can have.
const HOST_LENGTH: usize = 253;
/// The most jump hosts a note names.
const NAMED_JUMPS: usize = 8;

/// Whether `c` draws nothing, or changes the direction of the text around it.
fn is_hidden(c: char) -> bool {
    let formats = matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    );
    c.is_control() || formats
}

/// What a file says on one line, with a `?` for what would not show as itself.
pub(super) fn cleaned(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    line.chars().map(|c| if is_hidden(c) { '?' } else { c }).collect()
}

/// `text` without its middle when it is over `limit` characters.
pub(super) fn shortened(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let start = limit / 2;
    let end = chars.len() - (limit - start - 1);
    let head: String = chars[..start].iter().collect();
    let tail: String = chars[end..].iter().collect();
    format!("{head}…{tail}")
}

/// What a file says, fit to show in a question: [`cleaned`] and at most `limit` characters.
pub(super) fn one_line(text: &str, limit: usize) -> String {
    shortened(&cleaned(text), limit)
}

/// A host in full, or the end of a text too long to be one: the end says whose it is.
pub(super) fn whole_host(host: &str) -> String {
    let over = (host.chars().count() + 1).saturating_sub(HOST_LENGTH);
    if over <= 1 {
        return host.to_owned();
    }
    let end: String = host.chars().skip(over).collect();
    format!("…{end}")
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The name of the group each side is in, if any.
pub(super) struct Groups<'a> {
    pub saved: Option<&'a str>,
    pub file: Option<&'a str>,
}

/// Every difference between `saved` and `file` besides the name and the address, what gets
/// weaker first.
pub(super) fn notes(saved: &ConnectionConfig, file: &ConnectionConfig, groups: &Groups) -> Vec<Note> {
    let all = [
        tls(&saved.tls, &file.tls),
        ssh(saved.ssh.as_ref(), file.ssh.as_ref()),
        channel_binding(&saved.options, &file.options),
        safe_mode(saved.safe_mode, file.safe_mode),
        options(&saved.options, &file.options),
        Note::change(
            "environment",
            saved.environment.label(),
            file.environment.label(),
            saved.environment != file.environment,
            false,
        ),
        group(saved, file, groups),
        colour(saved, file),
    ];
    let mut notes: Vec<Note> = all.into_iter().flatten().collect();
    notes.sort_by_key(|note| !note.weaker);
    notes
}

/// How well the settings protect a connection, to compare two: a CA file makes `require` check
/// the certificate.
fn strength(tls: &TlsSettings) -> (u8, bool) {
    let mode = match tls.mode {
        TlsMode::Disable => 0,
        TlsMode::Prefer => 1,
        TlsMode::Require if tls.ca_cert.is_none() => 2,
        TlsMode::Require | TlsMode::VerifyCa => 3,
        TlsMode::VerifyFull => 4,
    };
    (mode, tls.ca_cert.is_some())
}

pub(super) fn shown_path(path: &Path) -> String {
    one_line(&path.to_string_lossy(), PATH_LENGTH)
}

fn describe_tls(tls: &TlsSettings) -> String {
    let mut text = tls.mode.as_str().to_owned();
    for (what, path) in [
        ("CA", &tls.ca_cert),
        ("client certificate", &tls.client_cert),
        ("client key", &tls.client_key),
    ] {
        if let Some(path) = path {
            text.push_str(&format!(", {what} {}", shown_path(path)));
        }
    }
    text
}

fn tls(saved: &TlsSettings, file: &TlsSettings) -> Option<Note> {
    let weaker = strength(file) < strength(saved);
    let known = |tls: &TlsSettings| TlsSettings {
        unknown: UnknownFields::new(),
        ..tls.clone()
    };
    let differ = known(saved) != known(file);
    Note::change("TLS", &describe_tls(saved), &describe_tls(file), differ, weaker)
}

/// The hosts of a jump host setting, `user@host:port` each with a comma between two.
fn jump_hosts(jump: &str) -> String {
    let jumps: Vec<&str> = jump.split(',').collect();
    let mut shown: Vec<String> = jumps
        .iter()
        .take(NAMED_JUMPS)
        .map(|jump| match cleaned(jump).rsplit_once('@') {
            Some((user, host)) => format!("{}@{}", shortened(user, BESIDE_HOST_LENGTH), whole_host(host)),
            None => whole_host(&cleaned(jump)),
        })
        .collect();
    if jumps.len() > NAMED_JUMPS {
        shown.push(format!("{} more", jumps.len() - NAMED_JUMPS));
    }
    shown.join(", ")
}

pub(super) fn describe_ssh(ssh: &SshSettings) -> String {
    let mut text = String::new();
    if let Some(user) = &ssh.user {
        text.push_str(&format!("{}@", one_line(user, BESIDE_HOST_LENGTH)));
    }
    text.push_str(&whole_host(&cleaned(&ssh.host)));
    if let Some(port) = ssh.port {
        text.push_str(&format!(":{port}"));
    }
    if let Some(jump) = &ssh.jump_host {
        text.push_str(&format!(" via {}", jump_hosts(jump)));
    }
    if let Some(identity) = &ssh.identity_file {
        text.push_str(&format!(" with {}", shown_path(identity)));
    }
    text
}

fn ssh(saved: Option<&SshSettings>, file: Option<&SshSettings>) -> Option<Note> {
    let known = |ssh: &SshSettings| SshSettings {
        unknown: UnknownFields::new(),
        ..ssh.clone()
    };
    let differ = saved.map(known) != file.map(known);
    match (saved.map(describe_ssh), file.map(describe_ssh)) {
        (Some(now), None) => Some(Note {
            text: format!("Saved with an SSH tunnel through {now}. The file would remove it."),
            weaker: true,
        }),
        (None, None) => None,
        (now, Some(then)) => Note::change("SSH tunnel", now.as_deref().unwrap_or("none"), &then, differ, false),
    }
}

pub(super) const CHANNEL_BINDING: &str = "channel_binding";

/// How strictly the option binds the login to the TLS connection, and the word for it. Without
/// it the driver prefers binding.
pub(super) fn binding(options: &BTreeMap<String, String>) -> (u8, &'static str) {
    match options.get(CHANNEL_BINDING).map(String::as_str) {
        None => (1, "not set"),
        Some("disable") => (0, "disable"),
        Some("prefer") => (1, "prefer"),
        Some("require") => (2, "require"),
        Some(_) => (1, "another value"),
    }
}

fn channel_binding(saved: &BTreeMap<String, String>, file: &BTreeMap<String, String>) -> Option<Note> {
    let ((now_rank, now), (then_rank, then)) = (binding(saved), binding(file));
    Note::change("channel binding", now, then, now != then, then_rank < now_rank)
}

fn safe_mode(saved: SafeMode, file: SafeMode) -> Option<Note> {
    Note::change("safe mode", saved.label(), file.label(), saved != file, file < saved)
}

fn group(saved: &ConnectionConfig, file: &ConnectionConfig, groups: &Groups) -> Option<Note> {
    let shown = |name: Option<&str>| name.map_or("none".to_owned(), |name| one_line(name, NAME_LENGTH));
    let differ = saved.group_id != file.group_id;
    Note::change("group", &shown(groups.saved), &shown(groups.file), differ, false)
}

fn colour(saved: &ConnectionConfig, file: &ConnectionConfig) -> Option<Note> {
    (saved.colour != file.colour).then(|| Note {
        text: "Colour changes".to_owned(),
        weaker: false,
    })
}

/// The options whose value is a number or one of [`PLAIN_VALUES`], never something private.
const PLAIN_OPTIONS: [&str; 9] = [
    "connect_timeout",
    "keepalives",
    "keepalives_idle",
    "keepalives_interval",
    "keepalives_retries",
    "load_balance_hosts",
    "sslnegotiation",
    "target_session_attrs",
    "tcp_user_timeout",
];

const PLAIN_VALUES: [&str; 10] = [
    "any",
    "direct",
    "disable",
    "postgres",
    "prefer-standby",
    "primary",
    "random",
    "read-only",
    "read-write",
    "standby",
];

/// The most options a note names of those added, changed or removed.
const NAMED_OPTIONS: usize = 6;
/// The most characters of an option's name a note shows.
const OPTION_LENGTH: usize = 40;

/// An option's name as a file may spell it, on one line and of a bounded length.
pub(super) fn option_name(name: &str) -> String {
    let mut shown: String = name
        .chars()
        .take(OPTION_LENGTH)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect();
    if name.chars().nth(OPTION_LENGTH).is_some() {
        shown.push('…');
    }
    shown
}

/// The value, when showing it cannot give anything private away.
pub(super) fn plain_value<'a>(name: &str, value: &'a str) -> Option<&'a str> {
    let number = !value.is_empty() && value.len() <= 10 && value.bytes().all(|b| b.is_ascii_digit());
    (PLAIN_OPTIONS.contains(&name) && (number || PLAIN_VALUES.contains(&value))).then_some(value)
}

fn listed(verb: &str, named: &[String]) -> Option<String> {
    let mut parts: Vec<String> = named.iter().take(NAMED_OPTIONS).cloned().collect();
    if named.len() > NAMED_OPTIONS {
        parts.push(format!("{} more", named.len() - NAMED_OPTIONS));
    }
    (!parts.is_empty()).then(|| format!("{verb} {}", parts.join(", ")))
}

/// The extra options that are added, changed or removed, by name, without a `channel_binding`
/// that has a note of its own.
fn options(saved: &BTreeMap<String, String>, file: &BTreeMap<String, String>) -> Option<Note> {
    let noted_apart = binding(saved) != binding(file);
    let is_ours = |name: &str| name != CHANNEL_BINDING || !noted_apart;
    let (mut added, mut changed, mut removed) = (Vec::new(), Vec::new(), Vec::new());
    for (name, then) in file.iter().filter(|(name, _)| is_ours(name)) {
        let shown = option_name(name);
        let then_shown = plain_value(name, then);
        match saved.get(name) {
            None => added.push(match then_shown {
                Some(then) => format!("{shown}={then}"),
                None => shown,
            }),
            Some(now) if now != then => changed.push(match (plain_value(name, now), then_shown) {
                (Some(now), Some(then)) => format!("{shown} ({now} → {then})"),
                _ => shown,
            }),
            Some(_) => {}
        }
    }
    for name in saved.keys().filter(|name| is_ours(name) && !file.contains_key(*name)) {
        removed.push(option_name(name));
    }
    let parts: Vec<String> = [("adds", added), ("changes", changed), ("removes", removed)]
        .iter()
        .filter_map(|(verb, named)| listed(verb, named))
        .collect();
    (!parts.is_empty()).then(|| Note {
        text: format!("Options: {}", parts.join("; ")),
        weaker: false,
    })
}
