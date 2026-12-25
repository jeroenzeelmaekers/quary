use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::id::{ConnectionId, GroupId, Timestamp};
use super::percent;
use crate::driver::DriverKind;

/// JSON fields this version does not know, kept so that saving does not drop them.
pub type UnknownFields = BTreeMap<String, serde_json::Value>;

impl DriverKind {
    /// The kinds a saved connection can have.
    pub const SAVEABLE: [DriverKind; 5] = [Self::Postgres, Self::MySql, Self::MariaDb, Self::Sqlite, Self::DuckDb];

    /// The URL scheme written when formatting a connection URL.
    pub fn scheme(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
            Self::Sqlite => "sqlite",
            Self::DuckDb => "duckdb",
            Self::Demo => "demo",
        }
    }
}

/// How strictly a connection insists on TLS, after libpq's `sslmode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    Disable,
    #[default]
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
}

impl TlsMode {
    pub const ALL: [TlsMode; 5] = [
        Self::Disable,
        Self::Prefer,
        Self::Require,
        Self::VerifyCa,
        Self::VerifyFull,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disable => "disable",
            Self::Prefer => "prefer",
            Self::Require => "require",
            Self::VerifyCa => "verify-ca",
            Self::VerifyFull => "verify-full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TlsSettings {
    #[serde(default)]
    pub mode: TlsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_key: Option<PathBuf>,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

/// The SSH tunnel a connection goes through. Authentication is left to the system `ssh`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SshSettings {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_host: Option<String>,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

/// What a connection points at, from the least to the strictest marking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    #[default]
    Local,
    Development,
    Staging,
    Production,
}

/// How much a connection guards against changing data, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SafeMode {
    #[default]
    Off,
    /// Committing staged edits asks first.
    ConfirmCommits,
    /// Committing staged edits asks first, and so does any writing statement in a query tab.
    /// The default for a production connection.
    ConfirmWrites,
    /// Sessions open read-only and write actions are disabled.
    ReadOnly,
}

impl SafeMode {
    pub const ALL: [SafeMode; 4] = [Self::Off, Self::ConfirmCommits, Self::ConfirmWrites, Self::ReadOnly];

    /// The level a new connection in `environment` starts with.
    pub fn default_for(environment: Environment) -> Self {
        match environment {
            Environment::Production => Self::ConfirmWrites,
            Environment::Local | Environment::Development | Environment::Staging => Self::Off,
        }
    }
}

/// Everything needed to reach a database except its secrets, which live in the keychain
/// under the connection's id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub id: ConnectionId,
    pub name: String,
    pub driver: DriverKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The database name, or for SQLite the path of the database file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    #[serde(default)]
    pub tls: TlsSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<GroupId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub safe_mode: SafeMode,
    /// Whether the statements run on this connection are kept out of its query history.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_history: bool,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<Timestamp>,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

impl ConnectionConfig {
    /// A config with a fresh id, created now, and every other field at its default.
    pub fn new(name: impl Into<String>, driver: DriverKind) -> Self {
        Self {
            id: ConnectionId::generate(),
            name: name.into(),
            driver,
            host: String::new(),
            port: driver.default_port(),
            user: None,
            database: None,
            options: BTreeMap::new(),
            tls: TlsSettings::default(),
            ssh: None,
            group_id: None,
            colour: None,
            environment: Environment::default(),
            safe_mode: SafeMode::default(),
            no_history: false,
            created_at: Timestamp::now(),
            last_used_at: None,
            unknown: UnknownFields::new(),
        }
    }

    /// The port to connect to: the configured one, else the driver's default.
    pub fn effective_port(&self) -> Option<u16> {
        self.port.or(self.driver.default_port())
    }

    /// The first extra option that names something the connection has a field for, or that would
    /// send or secure it otherwise than its fields say; see [`OVERRIDING_OPTIONS`]. A connection
    /// with one is neither saved, imported nor opened. A name escaped too often to read could be
    /// any of them, and comes back as [`OVERESCAPED`].
    pub fn overriding_option(&self) -> Option<&'static str> {
        self.options.keys().find_map(|key| match canonical_name(key) {
            Some(name) => OVERRIDING_OPTIONS.into_iter().find(|option| *option == name),
            None => Some(OVERESCAPED),
        })
    }

    /// The first option or unknown field whose name says it carries a secret, which a config
    /// must not hold.
    pub fn secret_field(&self) -> Option<&str> {
        let ssh_unknown = self.ssh.iter().flat_map(|ssh| ssh.unknown.keys());
        self.options
            .keys()
            .chain(self.unknown.keys())
            .chain(self.tls.unknown.keys())
            .chain(ssh_unknown)
            .map(String::as_str)
            .find(|key| is_secret_option(key))
    }
}

/// A group of saved connections, shown in the order the store lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionGroup {
    pub id: GroupId,
    pub name: String,
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

/// What a secret's name contains, in the spelling of [`canonical_name`].
const SECRET_PARTS: [&str; 8] = [
    "pass",
    "pwd",
    "secret",
    "token",
    "credential",
    "bearer",
    "jwt",
    "privatekey",
];

/// Names that read like a secret's and hold none: a file's path, or a switch.
const HARMLESS_OPTIONS: [&str; 3] = ["allowcleartextpasswords", "passfile", "sslkey"];

/// Names that say where a connection goes, as whom, or how it is secured, in the spelling of
/// [`canonical_name`]. A connection has fields of its own for these, or Quary does not support
/// them, so as an extra option each could only contradict what the connection shows. They are
/// libpq's, with the other spellings that connection URLs use.
pub(super) const OVERRIDING_OPTIONS: [&str; 26] = [
    "host",
    "hostname",
    "hostaddr",
    "port",
    "socket",
    "unixsocket",
    "user",
    "username",
    "password",
    "passfile",
    "dbname",
    "database",
    "service",
    "servicefile",
    "ssl",
    "sslmode",
    "requiressl",
    "sslrootcert",
    "sslca",
    "sslcapath",
    "sslcert",
    "sslcertmode",
    "sslkey",
    "sslpassword",
    "sslcrl",
    "sslcrldir",
];

/// How many times over a name may be percent-escaped and still be read.
const MAX_ESCAPES: usize = 8;

/// What an error calls an option whose name is escaped more than [`MAX_ESCAPES`] times over.
pub(super) const OVERESCAPED: &str = "%25…";

/// An option name in the one spelling every reader of it could take it for: percent-escapes
/// undone, and only its letters and digits, in lower case. `None` when it is escaped more than
/// [`MAX_ESCAPES`] times over.
fn canonical_name(name: &str) -> Option<String> {
    let mut name = name.to_owned();
    for _ in 0..=MAX_ESCAPES {
        match percent::decode(&name) {
            Ok(decoded) if decoded != name => name = decoded,
            _ => {
                let plain = name.chars().filter(char::is_ascii_alphanumeric);
                return Some(plain.map(|c| c.to_ascii_lowercase()).collect());
            }
        }
    }
    None
}

/// Whether an option name could be a secret's: it contains a word that names one, or ends in
/// `key` or `pw`. A doubtful name counts as one, except the few known to hold none. One escaped
/// too often to read is left to [`ConnectionConfig::overriding_option`], which refuses it.
pub fn is_secret_option(key: &str) -> bool {
    let Some(name) = canonical_name(key) else {
        return false;
    };
    if HARMLESS_OPTIONS.contains(&name.as_str()) || name.ends_with("publickey") {
        return false;
    }
    SECRET_PARTS.iter().any(|part| name.contains(part)) || name.ends_with("key") || name.ends_with("pw")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ports_and_schemes_per_driver() {
        let cases = [
            (DriverKind::Postgres, Some(5432), "postgres"),
            (DriverKind::MySql, Some(3306), "mysql"),
            (DriverKind::MariaDb, Some(3306), "mariadb"),
            (DriverKind::Sqlite, None, "sqlite"),
            (DriverKind::DuckDb, None, "duckdb"),
        ];
        for (driver, port, scheme) in cases {
            assert_eq!(driver.default_port(), port);
            assert_eq!(driver.scheme(), scheme);
            assert_eq!(ConnectionConfig::new("x", driver).effective_port(), port);
        }
    }

    #[test]
    fn enums_serialise_as_the_documented_words() {
        let json = |value: serde_json::Result<String>| value.unwrap_or_default();
        assert_eq!(
            json(serde_json::to_string(&TlsMode::ALL)),
            r#"["disable","prefer","require","verify-ca","verify-full"]"#
        );
        assert_eq!(
            json(serde_json::to_string(&DriverKind::SAVEABLE)),
            r#"["postgres","mysql","mariadb","sqlite","duckdb"]"#
        );
        assert_eq!(
            json(serde_json::to_string(&[
                Environment::Local,
                Environment::Development,
                Environment::Staging,
                Environment::Production
            ])),
            r#"["local","development","staging","production"]"#
        );
        assert_eq!(
            json(serde_json::to_string(&SafeMode::ALL)),
            r#"["off","confirm-commits","confirm-writes","read-only"]"#
        );
        for mode in TlsMode::ALL {
            assert_eq!(json(serde_json::to_string(&mode)), format!("\"{}\"", mode.as_str()));
        }
    }

    #[test]
    fn the_demo_kind_has_no_serialised_form() {
        assert!(serde_json::to_string(&DriverKind::Demo).is_err());
        assert!(serde_json::from_str::<DriverKind>("\"demo\"").is_err());
        assert!(serde_json::from_str::<DriverKind>("\"Demo\"").is_err());
        assert!(serde_json::to_string(&ConnectionConfig::new("x", DriverKind::Demo)).is_err());
        assert!(!DriverKind::SAVEABLE.contains(&DriverKind::Demo));
    }

    #[test]
    fn a_minimal_json_object_fills_in_defaults() {
        let parsed: Result<ConnectionConfig, _> = serde_json::from_str(
            r#"{"id":"7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f","name":"n","driver":"sqlite","created_at":5}"#,
        );
        let config = parsed.unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(config.host, "");
        assert_eq!(config.port, None);
        assert_eq!(config.tls, TlsSettings::default());
        assert_eq!(config.tls.mode, TlsMode::Prefer);
        assert_eq!(config.environment, Environment::Local);
        assert_eq!(config.safe_mode, SafeMode::Off);
        assert_eq!(config.ssh, None);
        assert!(config.unknown.is_empty());
    }

    #[test]
    fn secret_option_names_are_told_by_what_they_contain() {
        let cases = [
            ("password", true),
            ("Password", true),
            ("sslpassword", true),
            ("ssl-password", true),
            ("ssh_passphrase", true),
            ("PWD", true),
            ("client_secret", true),
            ("key", true),
            ("hexkey", true),
            ("token", true),
            ("oauth_client_secret", true),
            ("db_password", true),
            ("DbPass", true),
            ("db_pw", true),
            ("awsSecretAccessKeyId", true),
            ("session-token-v2", true),
            ("pass%77ord", true),
            ("pass word", true),
            ("allowCleartextPasswords", false),
            ("passfile", false),
            ("sslkey", false),
            ("ssl-key", false),
            ("keepalives", false),
            ("get-server-public-key", false),
            ("sslmode", false),
            ("application_name", false),
            ("connect_timeout", false),
        ];
        for (key, secret) in cases {
            assert_eq!(is_secret_option(key), secret, "{key}");
        }
    }

    #[test]
    fn options_that_name_a_field_are_found_however_they_are_spelled() {
        let mut config = ConnectionConfig::new("x", DriverKind::Postgres);
        for (key, value) in [
            ("application_name", "quary"),
            ("options", "-c search_path=shop"),
            ("connect_timeout", "5"),
            ("keepalives", "1"),
            ("target_session_attrs", "any"),
        ] {
            config.options.insert(key.into(), value.into());
        }
        assert_eq!(config.overriding_option(), None);
        for name in OVERRIDING_OPTIONS {
            let escaped = format!("%{:02x}{}", name.as_bytes()[0], &name[1..]);
            let twice = escaped.replace('%', "%25");
            let split = format!("{}_{}", &name[..2], &name[2..]);
            for spelled in [
                name.to_owned(),
                name.to_uppercase(),
                escaped,
                twice,
                split,
                format!(" {name}"),
            ] {
                let mut config = config.clone();
                config.options.insert(spelled.clone(), "x".into());
                assert_eq!(config.overriding_option(), Some(name), "{spelled:?}");
            }
        }
    }

    #[test]
    fn a_name_escaped_too_often_is_refused_without_undoing_it_all() {
        let escaped = |times: usize| format!("%{}6Fptions", "25".repeat(times - 1));
        let refused = |name: String| {
            let mut config = ConnectionConfig::new("x", DriverKind::Postgres);
            config.options.insert(name, "x".into());
            config.overriding_option()
        };
        assert_eq!(refused(escaped(1)), None);
        assert_eq!(refused(escaped(MAX_ESCAPES)), None);
        assert_eq!(refused(escaped(MAX_ESCAPES + 1)), Some(OVERESCAPED));
        let started = std::time::Instant::now();
        assert_eq!(refused(escaped(400_000)), Some(OVERESCAPED));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn secret_names_are_found_in_options_and_unknown_fields() {
        let clean = ConnectionConfig::new("x", DriverKind::Postgres);
        assert_eq!(clean.secret_field(), None);

        let mut in_options = clean.clone();
        in_options.options.insert("Password".into(), "p".into());
        assert_eq!(in_options.secret_field(), Some("Password"));

        let mut in_unknown = clean.clone();
        in_unknown.unknown.insert("password".into(), "p".into());
        assert_eq!(in_unknown.secret_field(), Some("password"));

        let mut in_tls = clean.clone();
        in_tls.tls.unknown.insert("key_passphrase".into(), "p".into());
        assert_eq!(in_tls.secret_field(), Some("key_passphrase"));

        let mut in_ssh = clean.clone();
        in_ssh.ssh = Some(SshSettings::default());
        in_ssh
            .ssh
            .as_mut()
            .unwrap()
            .unknown
            .insert("passphrase".into(), "p".into());
        assert_eq!(in_ssh.secret_field(), Some("passphrase"));
    }

    #[test]
    fn production_defaults_to_confirming_writes() {
        let cases = [
            (Environment::Local, SafeMode::Off),
            (Environment::Development, SafeMode::Off),
            (Environment::Staging, SafeMode::Off),
            (Environment::Production, SafeMode::ConfirmWrites),
        ];
        for (environment, expected) in cases {
            assert_eq!(SafeMode::default_for(environment), expected);
        }
        assert!(SafeMode::ALL.is_sorted());
    }
}
