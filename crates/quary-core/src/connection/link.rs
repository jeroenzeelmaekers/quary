//! Links from outside the app: what one asks for, in words a question can show. Whoever made the
//! link chose every part of it, so nothing here connects, and no message repeats the link.

use std::fmt;
use std::path::Path;

use super::changes::{
    BESIDE_HOST_LENGTH, CHANNEL_BINDING, NAME_LENGTH, binding, cleaned, describe_ssh, one_line, option_name,
    plain_value, shown_path, whole_host,
};
use super::config::{ConnectionConfig, TlsMode};
use super::draft::is_socket_host;
use super::id::ConnectionId;
use super::store::ConnectionStore;
use super::url::{Password, parse_connection_url};
use crate::driver::DriverKind;

const SCHEME: &str = "quary://";
/// The most options without a line of their own a link may set, so that the question names them all.
const NAMED_OPTIONS: usize = 12;
/// The option that sets server settings for the whole session, such as a role or a search path.
const SERVER_SETTINGS: &str = "options";
/// The most characters that option may have, so that the question shows all of it.
const SETTINGS_LENGTH: usize = 1_000;

/// What a link asks to open.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    /// A saved connection, from `quary://connect?id=…`.
    Saved(ConnectionId),
    /// The database at a URL.
    Database(Box<DatabaseLink>),
}

/// Why a link was refused. It never repeats the link, which may hold a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkError(String);

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LinkError {}

/// Whether `text` is on the app's own scheme, right or wrong.
pub fn is_quary_link(text: &str) -> bool {
    after_scheme(text).is_some()
}

fn after_scheme(text: &str) -> Option<&str> {
    let (scheme, rest) = text.trim().split_at_checked(SCHEME.len())?;
    scheme.eq_ignore_ascii_case(SCHEME).then_some(rest)
}

impl Link {
    pub fn read(text: &str) -> Result<Link, LinkError> {
        match after_scheme(text) {
            Some(rest) => saved(rest).map(Link::Saved),
            None => DatabaseLink::read(text).map(|link| Link::Database(Box::new(link))),
        }
    }
}

/// The connection of `connect?id=…`, the only form a link of the app's own has.
fn saved(rest: &str) -> Result<ConnectionId, LinkError> {
    let refused = || LinkError("a quary:// link must read quary://connect?id= and a connection's id".to_owned());
    let (action, query) = rest.split_once('?').ok_or_else(refused)?;
    if !action.trim_end_matches('/').eq_ignore_ascii_case("connect") {
        return Err(refused());
    }
    let id = query.strip_prefix("id=").ok_or_else(refused)?;
    ConnectionId::parse(id).map_err(|_| refused())
}

/// A line of the question: what it is and what it is set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub label: &'static str,
    pub value: String,
}

/// The database a link names, with its URL kept as a secret.
#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseLink {
    url: Password,
    config: ConnectionConfig,
    has_password: bool,
}

impl DatabaseLink {
    fn read(text: &str) -> Result<DatabaseLink, LinkError> {
        let parsed = parse_connection_url(text).map_err(|err| LinkError(err.message))?;
        if let Some(option) = parsed.config.overriding_option() {
            return Err(LinkError(format!(
                "it has the option {option}, which could send the connection elsewhere than it says"
            )));
        }
        let settings = parsed.config.options.get(SERVER_SETTINGS);
        if settings.is_some_and(|settings| settings.chars().count() > SETTINGS_LENGTH) {
            return Err(LinkError(format!(
                "its {SERVER_SETTINGS} are longer than the {SETTINGS_LENGTH} characters a question shows"
            )));
        }
        let link = DatabaseLink {
            url: Password::new(text.trim()),
            has_password: parsed.password.is_some(),
            config: parsed.config,
        };
        if link.other_options().count() > NAMED_OPTIONS {
            return Err(LinkError(format!(
                "it sets more than the {NAMED_OPTIONS} options a question names"
            )));
        }
        Ok(link)
    }

    pub fn url(&self) -> &Password {
        &self.url
    }

    /// Everything the link says but its password.
    pub fn config(&self) -> &ConnectionConfig {
        &self.config
    }

    pub fn details(&self) -> Vec<Detail> {
        let mut details = connection_details(&self.config);
        let password = match self.has_password {
            true => "In the link",
            false => "None in the link",
        };
        let at = details.iter().position(|detail| detail.label == "TLS");
        details.insert(at.unwrap_or(details.len()), detail("Password", password));
        let tls = &self.config.tls;
        for (label, path) in [
            ("Trusts", &tls.ca_cert),
            ("Certificate", &tls.client_cert),
            ("Key", &tls.client_key),
        ] {
            details.extend(path.as_ref().map(|path| detail(label, shown_path(path))));
        }
        if let Some(settings) = self.config.options.get(SERVER_SETTINGS) {
            details.push(detail("Settings", cleaned(settings)));
        }
        details.extend(self.named_options().map(|named| detail("Options", named)));
        details
    }

    /// The options the question has no line of their own for.
    fn other_options(&self) -> impl Iterator<Item = (&String, &String)> {
        let options = self.config.options.iter();
        options.filter(|(name, _)| ![CHANNEL_BINDING, SERVER_SETTINGS].contains(&name.as_str()))
    }

    /// The names of the [`other_options`](DatabaseLink::other_options), with a value only when it
    /// cannot be private.
    fn named_options(&self) -> Option<String> {
        let others: Vec<String> = self
            .other_options()
            .map(|(name, value)| match plain_value(name, value) {
                Some(value) => format!("{}={value}", option_name(name)),
                None => option_name(name),
            })
            .collect();
        (!others.is_empty()).then(|| others.join(", "))
    }

    /// What is weaker or stranger about the link than a plain connection URL, the worst first. Each
    /// is a short line whose length the link has no say in, so that none pushes another out of sight;
    /// what it is about is among the [`details`](DatabaseLink::details).
    pub fn warnings(&self) -> Vec<String> {
        let config = &self.config;
        let mut warnings = Vec::new();
        if !config.host.is_ascii() {
            warnings.push("The host has letters that look like other letters.".to_owned());
        }
        if config.tls.mode == TlsMode::Disable && !is_socket_host(&config.host) {
            warnings.push("TLS is off: everything is sent unencrypted.".to_owned());
        }
        if binding(&config.options).0 == 0 {
            warnings.push("Channel binding is off: another server can pose as it.".to_owned());
        }
        let tls = &config.tls;
        let has_files = [&tls.ca_cert, &tls.client_cert, &tls.client_key]
            .iter()
            .any(|path| path.is_some());
        let sets: Vec<&str> = [
            (has_files, "certificate files"),
            (config.options.contains_key(SERVER_SETTINGS), "server settings"),
            (self.named_options().is_some(), "options"),
        ]
        .into_iter()
        .filter_map(|(is_set, what)| is_set.then_some(what))
        .collect();
        if !sets.is_empty() {
            warnings.push(format!("It sets {}: see below.", sets.join(", ")));
        }
        warnings
    }

    /// The saved connection to the same server and database as the same user. One behind an SSH
    /// tunnel is never it: its host is one the tunnel's far end reaches, not this Mac.
    pub fn saved_in<'a>(&self, store: &'a ConnectionStore) -> Option<&'a ConnectionConfig> {
        let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        store.connections().iter().find(|saved| {
            self.is_server_of(saved)
                && given(&saved.user) == given(&self.config.user)
                && given(&saved.database) == given(&self.config.database)
        })
    }

    /// Whether a saved connection goes to the link's server, or opens its file.
    pub fn is_server_saved(&self, store: &ConnectionStore) -> bool {
        store.connections().iter().any(|saved| self.is_server_of(saved))
    }

    fn is_server_of(&self, saved: &ConnectionConfig) -> bool {
        if self.config.driver.form().database.is_file() {
            return saved.driver == self.config.driver && saved.database == self.config.database;
        }
        saved.ssh.is_none()
            && saved.driver == self.config.driver
            && saved.host.trim().eq_ignore_ascii_case(self.config.host.trim())
            && saved.effective_port() == self.config.effective_port()
    }
}

fn detail(label: &'static str, value: impl Into<String>) -> Detail {
    Detail {
        label,
        value: value.into(),
    }
}

fn describe_mode(mode: TlsMode, checks_ca: bool) -> &'static str {
    match mode {
        TlsMode::Disable => "Off",
        TlsMode::Prefer => "When the server offers it, without checking its certificate",
        TlsMode::Require if !checks_ca => "Always, without checking the certificate",
        TlsMode::Require | TlsMode::VerifyCa => "Always, checking who signed the certificate",
        TlsMode::VerifyFull => "Always, checking the certificate and the host",
    }
}

/// Where a connection goes and as whom, the host in full. What would not show as itself is a `?`.
pub fn connection_details(config: &ConnectionConfig) -> Vec<Detail> {
    let (no_user, no_database) = match config.driver {
        DriverKind::Postgres => (
            "Not given, so the name of your Mac account is sent",
            "Not given, so the one named after the user",
        ),
        DriverKind::MySql | DriverKind::MariaDb | DriverKind::Sqlite | DriverKind::DuckDb | DriverKind::Demo => {
            ("Not given", "Not given")
        }
    };
    let shown = |text: &Option<String>, none: &str| match text.as_deref() {
        None | Some("") => none.to_owned(),
        Some(text) => one_line(text, BESIDE_HOST_LENGTH),
    };
    let mut details = vec![detail("Type", config.driver.label())];
    if config.driver.form().database.is_file() {
        let path = config.database.as_deref().unwrap_or_default();
        details.push(detail("File", shown_path(Path::new(path))));
        return details;
    }
    let is_socket = is_socket_host(&config.host);
    let host = whole_host(&cleaned(&config.host));
    details.push(detail(if is_socket { "Socket in" } else { "Host" }, host));
    if let Some(port) = config.effective_port() {
        details.push(detail("Port", port.to_string()));
    }
    details.push(detail("User", shown(&config.user, no_user)));
    details.push(detail("Database", shown(&config.database, no_database)));
    if let Some(ssh) = &config.ssh {
        details.push(detail("SSH tunnel", describe_ssh(ssh)));
    }
    if !is_socket {
        let mode = describe_mode(config.tls.mode, config.tls.ca_cert.is_some());
        details.push(detail("TLS", mode));
    }
    details
}

/// The name of the file at `path`, fit to show on one line.
pub fn shown_file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    one_line(&name.to_string_lossy(), NAME_LENGTH)
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
