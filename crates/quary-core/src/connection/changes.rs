use std::collections::BTreeMap;

use super::config::{ConnectionConfig, SafeMode, SshSettings, TlsMode, TlsSettings};

/// Something Replace would change about a connection besides its name and address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// Whether it protects the connection less than what is saved.
    pub weaker: bool,
}

impl Note {
    /// `what` goes from `now` to `then`; `None` when the two read the same.
    fn change(what: &str, now: &str, then: &str, weaker: bool) -> Option<Note> {
        let text = match weaker {
            true => format!("Weaker {what}: {now} → {then}"),
            false => format!("{} changes: {now} → {then}", capitalised(what)),
        };
        (now != then).then_some(Note { text, weaker })
    }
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

fn describe_tls(tls: &TlsSettings) -> String {
    let mut text = tls.mode.as_str().to_owned();
    for (what, path) in [
        ("CA", &tls.ca_cert),
        ("client certificate", &tls.client_cert),
        ("client key", &tls.client_key),
    ] {
        if let Some(path) = path {
            text.push_str(&format!(", {what} {}", path.display()));
        }
    }
    text
}

fn tls(saved: &TlsSettings, file: &TlsSettings) -> Option<Note> {
    let weaker = strength(file) < strength(saved);
    Note::change("TLS", &describe_tls(saved), &describe_tls(file), weaker)
}

fn describe_ssh(ssh: &SshSettings) -> String {
    let mut text = String::new();
    if let Some(user) = &ssh.user {
        text.push_str(&format!("{user}@"));
    }
    text.push_str(&ssh.host);
    if let Some(port) = ssh.port {
        text.push_str(&format!(":{port}"));
    }
    if let Some(jump) = &ssh.jump_host {
        text.push_str(&format!(" via {jump}"));
    }
    if let Some(identity) = &ssh.identity_file {
        text.push_str(&format!(" with {}", identity.display()));
    }
    text
}

fn ssh(saved: Option<&SshSettings>, file: Option<&SshSettings>) -> Option<Note> {
    match (saved.map(describe_ssh), file.map(describe_ssh)) {
        (Some(now), None) => Some(Note {
            text: format!("No SSH tunnel any more: it goes through {now} now"),
            weaker: true,
        }),
        (None, None) => None,
        (now, Some(then)) => Note::change("SSH tunnel", now.as_deref().unwrap_or("none"), &then, false),
    }
}

const CHANNEL_BINDING: &str = "channel_binding";

/// How strictly the option binds the login to the TLS connection, and the word for it. Without
/// it the driver prefers binding.
fn binding(options: &BTreeMap<String, String>) -> (u8, &'static str) {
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
    Note::change("channel binding", now, then, then_rank < now_rank)
}

fn safe_mode(saved: SafeMode, file: SafeMode) -> Option<Note> {
    Note::change("safe mode", saved.label(), file.label(), file < saved)
}

fn group(saved: &ConnectionConfig, file: &ConnectionConfig, groups: &Groups) -> Option<Note> {
    (saved.group_id != file.group_id).then(|| Note {
        text: format!(
            "Group changes: {} → {}",
            groups.saved.unwrap_or("none"),
            groups.file.unwrap_or("none")
        ),
        weaker: false,
    })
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
const NAME_LENGTH: usize = 40;

/// An option's name as a file may spell it, on one line and of a bounded length.
fn option_name(name: &str) -> String {
    let mut shown: String = name
        .chars()
        .take(NAME_LENGTH)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect();
    if name.chars().nth(NAME_LENGTH).is_some() {
        shown.push('…');
    }
    shown
}

/// The value, when showing it cannot give anything private away.
fn plain_value<'a>(name: &str, value: &'a str) -> Option<&'a str> {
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
