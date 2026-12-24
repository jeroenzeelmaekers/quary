//! A connection as the form edits it: text as typed, checked only when it becomes a
//! [`ConnectionConfig`]. The form's URL field and its other fields are two views of one draft.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::config::{ConnectionConfig, Environment, SafeMode, SshSettings, TlsMode};
use super::id::GroupId;
use super::url::{Password, UrlError, UrlPart, format_connection_url, parse_connection_url};
use crate::driver::DriverKind;

const KEY_PASSPHRASE_REFUSED: &str = "sslpassword is a passphrase for an encrypted client key, which Quary \
     cannot read yet; decrypt the key with `openssl pkey -in client.key -out client-plain.key`, point sslkey \
     at it and remove sslpassword";

/// Where a driver keeps its database: a name on a server, or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseField {
    Name,
    File,
}

/// The fields a driver's connections have, so the form shows only those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverFields {
    /// Host, port, user and password.
    pub server: bool,
    pub tls: bool,
    pub ssh: bool,
    pub database: DatabaseField,
}

impl DriverKind {
    pub fn fields(self) -> DriverFields {
        match self {
            Self::Postgres | Self::MySql | Self::MariaDb => DriverFields {
                server: true,
                tls: true,
                ssh: true,
                database: DatabaseField::Name,
            },
            Self::Sqlite | Self::Demo => DriverFields {
                server: false,
                tls: false,
                ssh: false,
                database: DatabaseField::File,
            },
        }
    }

    /// The host a server connection reaches when none is given.
    pub fn default_host(self) -> &'static str {
        match self.fields().server {
            true => "localhost",
            false => "",
        }
    }
}

impl TlsMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disable => "Disable",
            Self::Prefer => "Prefer",
            Self::Require => "Require",
            Self::VerifyCa => "Verify CA",
            Self::VerifyFull => "Verify CA and host",
        }
    }
}

impl SafeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::ConfirmCommits => "Confirm commits",
            Self::ConfirmWrites => "Confirm writes",
            Self::ReadOnly => "Read only",
        }
    }
}

/// A text field of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TextField {
    Name,
    Host,
    Port,
    User,
    Database,
    CaCert,
    ClientCert,
    ClientKey,
    SshHost,
    SshPort,
    SshUser,
    SshIdentity,
    SshJump,
}

impl TextField {
    pub const ALL: [TextField; 13] = [
        Self::Name,
        Self::Host,
        Self::Port,
        Self::User,
        Self::Database,
        Self::CaCert,
        Self::ClientCert,
        Self::ClientKey,
        Self::SshHost,
        Self::SshPort,
        Self::SshUser,
        Self::SshIdentity,
        Self::SshJump,
    ];
}

/// What the form reports beside a field before it can save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub field: TextField,
    pub message: &'static str,
}

/// A connection being created or edited.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionDraft {
    pub name: String,
    pub driver: DriverKind,
    pub host: String,
    pub port: String,
    pub user: String,
    pub database: String,
    pub tls_mode: TlsMode,
    pub ca_cert: String,
    pub client_cert: String,
    pub client_key: String,
    pub use_ssh: bool,
    pub ssh_host: String,
    pub ssh_port: String,
    pub ssh_user: String,
    pub ssh_identity: String,
    pub ssh_jump: String,
    pub colour: Option<String>,
    pub environment: Environment,
    pub group: Option<GroupId>,
    pub safe_mode: SafeMode,
    pub options: BTreeMap<String, String>,
    /// The connection edited, or a fresh one: its id, dates and the fields this version does not
    /// know carry over unchanged.
    base: ConnectionConfig,
}

fn text(value: Option<&str>) -> String {
    value.unwrap_or_default().to_owned()
}

fn path_text(path: Option<&PathBuf>) -> String {
    path.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

fn non_empty(text: &str) -> Option<String> {
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

fn path(text: &str) -> Option<PathBuf> {
    non_empty(text).map(PathBuf::from)
}

fn port_text(port: Option<u16>) -> String {
    port.map(|port| port.to_string()).unwrap_or_default()
}

/// A port as typed: `Ok(None)` when blank, else a number from 1 to 65535.
fn parse_port(text: &str) -> Result<Option<u16>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(Some(port)),
        _ => Err(()),
    }
}

/// Whether a host is a directory holding a Unix socket rather than a name or an address.
pub fn is_socket_host(host: &str) -> bool {
    host.trim_start().starts_with('/')
}

impl ConnectionDraft {
    /// A new connection to a server on this machine.
    pub fn new(driver: DriverKind) -> ConnectionDraft {
        let mut draft = ConnectionDraft::from_config(&ConnectionConfig::new(String::new(), driver));
        draft.host = driver.default_host().to_owned();
        draft
    }

    pub fn from_config(config: &ConnectionConfig) -> ConnectionDraft {
        let ssh = config.ssh.clone().unwrap_or_default();
        ConnectionDraft {
            name: config.name.clone(),
            driver: config.driver,
            host: config.host.clone(),
            port: port_text(config.port),
            user: text(config.user.as_deref()),
            database: text(config.database.as_deref()),
            tls_mode: config.tls.mode,
            ca_cert: path_text(config.tls.ca_cert.as_ref()),
            client_cert: path_text(config.tls.client_cert.as_ref()),
            client_key: path_text(config.tls.client_key.as_ref()),
            use_ssh: config.ssh.is_some(),
            ssh_host: ssh.host,
            ssh_port: port_text(ssh.port),
            ssh_user: text(ssh.user.as_deref()),
            ssh_identity: path_text(ssh.identity_file.as_ref()),
            ssh_jump: text(ssh.jump_host.as_deref()),
            colour: config.colour.clone(),
            environment: config.environment,
            group: config.group_id.clone(),
            safe_mode: config.safe_mode,
            options: config.options.clone(),
            base: config.clone(),
        }
    }

    /// The connection's id, which the Keychain keys its password by.
    pub fn id(&self) -> &super::id::ConnectionId {
        &self.base.id
    }

    /// Makes this the draft of another connection, with an id of its own.
    pub fn renew_id(&mut self) {
        self.base.id = super::id::ConnectionId::generate();
    }

    /// Whether `other` goes to the same server and database, the same way and as the same user.
    pub fn goes_where(&self, other: &ConnectionDraft) -> bool {
        let ssh = |draft: &ConnectionDraft| {
            let fields = [&draft.ssh_host, &draft.ssh_port, &draft.ssh_user, &draft.ssh_jump];
            draft.use_ssh.then(|| fields.map(|field| field.trim().to_owned()))
        };
        let port = |draft: &ConnectionDraft| match draft.port.trim() {
            "" => draft
                .driver
                .default_port()
                .map(|port| port.to_string())
                .unwrap_or_default(),
            port => port.to_owned(),
        };
        let fields =
            |draft: &ConnectionDraft| [&draft.host, &draft.user, &draft.database].map(|field| field.trim().to_owned());
        self.driver == other.driver
            && fields(self) == fields(other)
            && port(self) == port(other)
            && ssh(self) == ssh(other)
    }

    pub fn text(&self, field: TextField) -> &str {
        match field {
            TextField::Name => &self.name,
            TextField::Host => &self.host,
            TextField::Port => &self.port,
            TextField::User => &self.user,
            TextField::Database => &self.database,
            TextField::CaCert => &self.ca_cert,
            TextField::ClientCert => &self.client_cert,
            TextField::ClientKey => &self.client_key,
            TextField::SshHost => &self.ssh_host,
            TextField::SshPort => &self.ssh_port,
            TextField::SshUser => &self.ssh_user,
            TextField::SshIdentity => &self.ssh_identity,
            TextField::SshJump => &self.ssh_jump,
        }
    }

    pub fn set_text(&mut self, field: TextField, value: impl Into<String>) {
        let slot = match field {
            TextField::Name => &mut self.name,
            TextField::Host => &mut self.host,
            TextField::Port => &mut self.port,
            TextField::User => &mut self.user,
            TextField::Database => &mut self.database,
            TextField::CaCert => &mut self.ca_cert,
            TextField::ClientCert => &mut self.client_cert,
            TextField::ClientKey => &mut self.client_key,
            TextField::SshHost => &mut self.ssh_host,
            TextField::SshPort => &mut self.ssh_port,
            TextField::SshUser => &mut self.ssh_user,
            TextField::SshIdentity => &mut self.ssh_identity,
            TextField::SshJump => &mut self.ssh_jump,
        };
        *slot = value.into();
    }

    /// Switches the database kind. A port left at the old kind's default, or blank, moves to the
    /// new kind's, and so does the host.
    pub fn set_driver(&mut self, driver: DriverKind) {
        let old = self.driver;
        if old == driver {
            return;
        }
        if self.port.trim().is_empty() || self.port.trim() == port_text(old.default_port()) {
            self.port = port_text(driver.default_port());
        }
        if self.host.trim().is_empty() || self.host.trim() == old.default_host() {
            self.host = driver.default_host().to_owned();
        }
        self.driver = driver;
    }

    /// Moves to another environment, and the safe mode with it while it is still the old
    /// environment's default.
    pub fn set_environment(&mut self, environment: Environment) {
        if self.safe_mode == SafeMode::default_for(self.environment) {
            self.safe_mode = SafeMode::default_for(environment);
        }
        self.environment = environment;
    }

    /// What stands between the draft and a connection that can be saved, field by field.
    pub fn problems(&self) -> Vec<Problem> {
        let mut found = Vec::new();
        let mut report = |field, message| found.push(Problem { field, message });
        if self.name.trim().is_empty() {
            report(TextField::Name, "Give the connection a name.");
        }
        let fields = self.driver.fields();
        if fields.server {
            if self.host.trim().chars().any(char::is_whitespace) {
                report(TextField::Host, "A host has no spaces.");
            }
            if parse_port(&self.port).is_err() {
                report(TextField::Port, "Use a port from 1 to 65535.");
            }
        }
        if fields.database == DatabaseField::File && self.database.trim().is_empty() {
            report(TextField::Database, "Choose the database file.");
        }
        if fields.tls {
            if self.tls_mode.needs_ca_file() && self.ca_cert.trim().is_empty() {
                report(
                    TextField::CaCert,
                    "Verify CA needs the CA certificate to check against.",
                );
            }
            match (self.client_cert.trim().is_empty(), self.client_key.trim().is_empty()) {
                (false, true) => report(TextField::ClientKey, "A client certificate needs its key."),
                (true, false) => report(TextField::ClientCert, "A client key needs its certificate."),
                _ => {}
            }
        }
        if fields.ssh && self.use_ssh {
            if self.ssh_host.trim().is_empty() {
                report(TextField::SshHost, "Give the SSH server to tunnel through.");
            } else if self.ssh_host.trim().chars().any(char::is_whitespace) {
                report(TextField::SshHost, "A host has no spaces.");
            }
            if parse_port(&self.ssh_port).is_err() {
                report(TextField::SshPort, "Use a port from 1 to 65535.");
            }
            if is_socket_host(&self.host) {
                report(
                    TextField::Host,
                    "A tunnel reaches a host and port, not a socket directory.",
                );
            }
        }
        found
    }

    /// The connection to save, or every problem in the way.
    pub fn to_config(&self) -> Result<ConnectionConfig, Vec<Problem>> {
        let problems = self.problems();
        if !problems.is_empty() {
            return Err(problems);
        }
        Ok(self.config())
    }

    /// The draft as a connection, with anything that does not parse left out.
    fn config(&self) -> ConnectionConfig {
        let mut config = self.base.clone();
        let fields = self.driver.fields();
        config.name = self.name.trim().to_owned();
        config.driver = self.driver;
        config.database = non_empty(&self.database);
        config.options = self.options.clone();
        config.colour = self.colour.clone();
        config.environment = self.environment;
        config.group_id = self.group.clone();
        config.safe_mode = self.safe_mode;
        if fields.server {
            config.host = non_empty(&self.host).unwrap_or_else(|| self.driver.default_host().to_owned());
            config.port = parse_port(&self.port).ok().flatten().or(self.driver.default_port());
            config.user = non_empty(&self.user);
        } else {
            config.host = String::new();
            config.port = None;
            config.user = None;
        }
        config.tls.mode = if fields.tls { self.tls_mode } else { TlsMode::default() };
        config.tls.ca_cert = path(&self.ca_cert).filter(|_| fields.tls);
        config.tls.client_cert = path(&self.client_cert).filter(|_| fields.tls);
        config.tls.client_key = path(&self.client_key).filter(|_| fields.tls);
        config.ssh = (fields.ssh && self.use_ssh).then(|| SshSettings {
            host: self.ssh_host.trim().to_owned(),
            port: parse_port(&self.ssh_port).ok().flatten(),
            user: non_empty(&self.ssh_user),
            identity_file: path(&self.ssh_identity),
            jump_host: non_empty(&self.ssh_jump),
            unknown: self.base.ssh.clone().map(|ssh| ssh.unknown).unwrap_or_default(),
        });
        config
    }

    /// The draft as a connection URL, never with a password.
    pub fn url(&self) -> String {
        format_connection_url(&self.config(), None)
    }

    /// Fills the connection fields from a URL, keeping the name, colour, environment, group,
    /// safe mode and tunnel. A name is taken from the URL only while the draft has none. The
    /// password the URL held comes back for the secure field. A client key passphrase
    /// (`sslpassword`) is refused: the TLS stack reads only unencrypted keys, so Quary would
    /// have to drop it silently.
    pub fn apply_url(&mut self, url: &str) -> Result<Option<Password>, UrlError> {
        let parsed = parse_connection_url(url)?;
        if parsed.client_key_passphrase.is_some() {
            return Err(UrlError {
                part: UrlPart::Options,
                offset: url.find("sslpassword="),
                message: KEY_PASSPHRASE_REFUSED.to_owned(),
            });
        }
        let config = parsed.config;
        if let Some(option) = config.overriding_option() {
            return Err(UrlError {
                part: UrlPart::Options,
                offset: None,
                message: format!(
                    "a saved connection cannot have the option {option}, which could send it elsewhere than its \
                     fields say"
                ),
            });
        }
        let keep = self.clone();
        let mut filled = ConnectionDraft::from_config(&config);
        filled.base = keep.base;
        filled.name = match keep.name.trim().is_empty() {
            true => config.name,
            false => keep.name,
        };
        filled.colour = keep.colour;
        filled.environment = keep.environment;
        filled.group = keep.group;
        filled.safe_mode = keep.safe_mode;
        filled.use_ssh = keep.use_ssh;
        filled.ssh_host = keep.ssh_host;
        filled.ssh_port = keep.ssh_port;
        filled.ssh_user = keep.ssh_user;
        filled.ssh_identity = keep.ssh_identity;
        filled.ssh_jump = keep.ssh_jump;
        *self = filled;
        Ok(parsed.password)
    }
}

#[cfg(test)]
#[path = "draft_tests.rs"]
mod tests;
