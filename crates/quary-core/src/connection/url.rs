use std::fmt;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

use super::config::{ConnectionConfig, TlsMode, is_secret_option};
use super::percent::{self, DecodeProblem};
use crate::driver::DriverKind;

const MAX_URL_BYTES: usize = 8192;
const SCHEMES: &str = "postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb:";
const STRAY_AT: &str =
    "'@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too";

/// A secret taken from a URL. It has no serialised form and does not print itself.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// A connection URL taken apart: what can be saved, and the secrets that cannot.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUrl {
    pub config: ConnectionConfig,
    pub password: Option<Password>,
    /// The passphrase of the client key, from libpq's `sslpassword` option.
    pub client_key_passphrase: Option<Password>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlPart {
    Url,
    Scheme,
    User,
    Password,
    Host,
    Port,
    Database,
    Path,
    Options,
}

impl UrlPart {
    fn name(self) -> &'static str {
        match self {
            Self::Url => "URL",
            Self::Scheme => "scheme",
            Self::User => "user",
            Self::Password => "password",
            Self::Host => "host",
            Self::Port => "port",
            Self::Database => "database",
            Self::Path => "path",
            Self::Options => "options",
        }
    }
}

/// What is wrong with a connection URL and where. The message never repeats a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlError {
    pub part: UrlPart,
    /// Byte offset into the text that was parsed.
    pub offset: Option<usize>,
    pub message: String,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid connection URL: {}", self.message)?;
        match (self.part, self.offset) {
            (UrlPart::Url, Some(offset)) => write!(f, " (at byte {offset})"),
            (UrlPart::Url, None) => Ok(()),
            (part, Some(offset)) => write!(f, " (in the {}, at byte {offset})", part.name()),
            (part, None) => write!(f, " (in the {})", part.name()),
        }
    }
}

impl std::error::Error for UrlError {}

fn fail<T>(part: UrlPart, offset: impl Into<Option<usize>>, message: impl Into<String>) -> Result<T, UrlError> {
    Err(UrlError {
        part,
        offset: offset.into(),
        message: message.into(),
    })
}

fn decode_part(text: &str, part: UrlPart, at: usize) -> Result<String, UrlError> {
    percent::decode(text).map_err(|error| UrlError {
        part,
        offset: Some(at + error.offset),
        message: match error.problem {
            DecodeProblem::BadEscape => "'%' must be followed by two hexadecimal digits; write a literal '%' as %25",
            DecodeProblem::ControlCharacter => "an escape decodes to a control character",
            DecodeProblem::NotUtf8 => "the escapes do not decode to valid UTF-8",
        }
        .to_string(),
    })
}

fn non_empty(text: String) -> Option<String> {
    Some(text).filter(|text| !text.is_empty())
}

fn is_plain_word(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

fn starts_like_a_path(text: &str) -> bool {
    text == ":memory:" || ["/", "./", "../", "~"].iter().any(|prefix| text.starts_with(prefix))
}

const SQLITE_EXTENSIONS: [&str; 4] = [".db", ".db3", ".sqlite", ".sqlite3"];
const DUCKDB_EXTENSIONS: [&str; 5] = [".duckdb", ".ddb", ".parquet", ".csv", ".tsv"];

fn has_extension(text: &str, extensions: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    extensions.iter().any(|extension| lower.ends_with(extension))
}

impl DriverKind {
    /// The database that reads the file at `path`, told from its name: DuckDB for its own files and
    /// for the data files it can query, SQLite for every other.
    pub fn of_file(path: &str) -> DriverKind {
        if has_extension(path, &DUCKDB_EXTENSIONS) {
            Self::DuckDb
        } else {
            Self::Sqlite
        }
    }
}

fn starts_with_ignoring_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Whether `text` starts as a connection URL with something after its `scheme://`, whether or
/// not the rest is right.
pub fn looks_like_connection_url(text: &str) -> bool {
    text.trim().split_once("://").is_some_and(|(scheme, rest)| {
        let known = ["postgres", "postgresql", "mysql", "mariadb", "sqlite", "duckdb"];
        !rest.is_empty() && known.iter().any(|name| scheme.eq_ignore_ascii_case(name))
    })
}

/// Reads a `postgres://`, `postgresql://`, `mysql://` or `mariadb://` URL, a `sqlite:` or
/// `duckdb:` URL, or a plain path: of a DuckDB, Parquet, CSV or TSV file by its extension, and of
/// a SQLite file otherwise. Secrets come back beside the config, never inside it.
pub fn parse_connection_url(input: &str) -> Result<ParsedUrl, UrlError> {
    let base = input.len() - input.trim_start().len();
    let text = input.trim();
    if text.is_empty() {
        return fail(UrlPart::Url, None, "the URL is empty");
    }
    if text.len() > MAX_URL_BYTES {
        return fail(
            UrlPart::Url,
            None,
            format!("the URL is longer than {MAX_URL_BYTES} bytes"),
        );
    }
    if let Some((offset, found)) = text.char_indices().find(|(_, c)| c.is_control()) {
        return fail(
            UrlPart::Url,
            base + offset,
            format!("control character U+{:04X} is not allowed", u32::from(found)),
        );
    }
    if starts_like_a_path(text) {
        return Ok(file(DriverKind::of_file(text), text.to_string()));
    }
    for kind in [DriverKind::Sqlite, DriverKind::DuckDb] {
        let scheme = kind.scheme().len() + 1;
        if starts_with_ignoring_case(text, kind.scheme()) && text[scheme - 1..].starts_with(':') {
            return file_url(kind, &text[scheme..], base + scheme);
        }
    }
    if let Some(split) = text.find("://") {
        let scheme = &text[..split];
        let driver = match scheme.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => DriverKind::Postgres,
            "mysql" => DriverKind::MySql,
            "mariadb" => DriverKind::MariaDb,
            _ if is_plain_word(scheme) => {
                return fail(
                    UrlPart::Scheme,
                    base,
                    format!("the scheme '{scheme}' is not supported; use {SCHEMES}"),
                );
            }
            _ => {
                return fail(
                    UrlPart::Scheme,
                    base,
                    format!("the text before '://' is not a scheme; use {SCHEMES}"),
                );
            }
        };
        return network(driver, &text[split + 3..], base + split + 3);
    }
    let names_a_file = has_extension(text, &SQLITE_EXTENSIONS) || has_extension(text, &DUCKDB_EXTENSIONS);
    if names_a_file && !text.contains('@') {
        return Ok(file(DriverKind::of_file(text), text.to_string()));
    }
    for scheme in ["postgresql", "postgres", "mysql", "mariadb"] {
        if starts_with_ignoring_case(text, scheme) && text[scheme.len()..].starts_with(':') {
            return fail(
                UrlPart::Scheme,
                base + scheme.len(),
                format!("expected '://' after '{scheme}'"),
            );
        }
    }
    fail(
        UrlPart::Scheme,
        base,
        format!("there is no scheme; start with {SCHEMES}, or give the path of a SQLite or DuckDB file"),
    )
}

fn file(kind: DriverKind, path: String) -> ParsedUrl {
    let mut config = ConnectionConfig::new(String::new(), kind);
    config.name = Path::new(&path)
        .file_name()
        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
    config.database = Some(path);
    ParsedUrl {
        config,
        password: None,
        client_key_passphrase: None,
    }
}

fn file_url(kind: DriverKind, rest: &str, at: usize) -> Result<ParsedUrl, UrlError> {
    let (raw_path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some((query, at + path.len() + 1))),
        None => (rest, None),
    };
    let (raw_path, path_at) = match raw_path.strip_prefix("//") {
        Some(stripped) => (stripped, at + 2),
        None => (raw_path, at),
    };
    let path = decode_part(raw_path, UrlPart::Path, path_at)?;
    if path.is_empty() {
        return fail(
            UrlPart::Path,
            path_at,
            format!(
                "the {} path is empty; write {scheme}:///path/to/file.{extension} or {scheme}::memory:",
                kind.label(),
                scheme = kind.scheme(),
                extension = if kind == DriverKind::DuckDb { "duckdb" } else { "db" },
            ),
        );
    }
    let path = match raw_path {
        "/:memory:" => ":memory:".to_string(),
        _ => path,
    };
    let mut parsed = file(kind, path);
    if let Some((query, query_at)) = query {
        apply_options(&mut parsed, query, query_at)?;
    }
    Ok(parsed)
}

fn network(driver: DriverKind, rest: &str, at: usize) -> Result<ParsedUrl, UrlError> {
    let (target, query) = match rest.split_once('?') {
        Some((target, query)) => (target, Some((query, at + target.len() + 1))),
        None => (rest, None),
    };
    let (authority, path) = match target.split_once('/') {
        Some((authority, path)) => (authority, Some((path, at + authority.len() + 1))),
        None => (target, None),
    };
    if let Some(stray) = rest[authority.len()..].find('@') {
        return fail(UrlPart::Url, at + authority.len() + stray, STRAY_AT);
    }
    let (userinfo, host_port, host_at) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => (Some(userinfo), host_port, at + userinfo.len() + 1),
        None => (None, authority, at),
    };
    let mut parsed = ParsedUrl {
        config: ConnectionConfig::new(String::new(), driver),
        password: None,
        client_key_passphrase: None,
    };
    if let Some(userinfo) = userinfo {
        let (raw_user, raw_password) = match userinfo.split_once(':') {
            Some((user, password)) => (user, Some(password)),
            None => (userinfo, None),
        };
        parsed.config.user = non_empty(decode_part(raw_user, UrlPart::User, at)?);
        if let Some(raw_password) = raw_password {
            let password_at = at + raw_user.len() + 1;
            parsed.password = non_empty(decode_part(raw_password, UrlPart::Password, password_at)?).map(Password);
        }
    }
    let (host, port) = host_and_port(host_port, host_at)?;
    parsed.config.host = host;
    parsed.config.port = port.or(driver.default_port());
    if let Some((raw_database, database_at)) = path {
        parsed.config.database = non_empty(decode_part(raw_database, UrlPart::Database, database_at)?);
    }
    if let Some((query, query_at)) = query {
        apply_options(&mut parsed, query, query_at)?;
    }
    parsed.config.name = match &parsed.config.database {
        Some(database) => format!("{database}@{}", parsed.config.host),
        None => parsed.config.host.clone(),
    };
    Ok(parsed)
}

fn host_and_port(text: &str, at: usize) -> Result<(String, Option<u16>), UrlError> {
    if let Some(comma) = text.find(',') {
        return fail(
            UrlPart::Host,
            at + comma,
            format!(
                "multiple hosts are not supported: found {} hosts, give exactly one",
                text.split(',').count()
            ),
        );
    }
    if let Some(bracketed) = text.strip_prefix('[') {
        let Some((inner, after)) = bracketed.split_once(']') else {
            return fail(UrlPart::Host, at, "'[' is never closed; write an IPv6 address as [::1]");
        };
        let Some(address) = ipv6_literal(inner) else {
            return fail(
                UrlPart::Host,
                at + 1,
                "the text in square brackets is not an IPv6 address",
            );
        };
        let after_at = at + inner.len() + 2;
        let port = match after.strip_prefix(':') {
            Some(port) => parse_port(port, after_at + 1)?,
            None if after.is_empty() => None,
            None => {
                return fail(
                    UrlPart::Host,
                    after_at,
                    "expected ':' and a port, or nothing, after ']'",
                );
            }
        };
        return Ok((address, port));
    }
    let (raw_host, port) = match text.matches(':').count() {
        0 => (text, None),
        1 => {
            let (host, port) = text.split_once(':').unwrap_or((text, ""));
            let port_at = at + host.len() + 1;
            (host, parse_port(port, port_at)?)
        }
        _ => {
            return fail(
                UrlPart::Host,
                at,
                "an IPv6 address must be wrapped in square brackets, like [::1]:5432",
            );
        }
    };
    if let Some(bracket) = raw_host.find(['[', ']']) {
        return fail(
            UrlPart::Host,
            at + bracket,
            "square brackets may only wrap a whole IPv6 address",
        );
    }
    let host = decode_part(raw_host, UrlPart::Host, at)?;
    if host.chars().any(char::is_whitespace) {
        return fail(UrlPart::Host, at, "the host contains a space");
    }
    Ok((non_empty(host).unwrap_or_else(|| "localhost".to_string()), port))
}

fn parse_port(text: &str, at: usize) -> Result<Option<u16>, UrlError> {
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return fail(UrlPart::Port, at, "the port is not a number");
    }
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(Some(port)),
        _ => fail(UrlPart::Port, at, "the port is out of range; use 1 to 65535"),
    }
}

fn ipv6_literal(text: &str) -> Option<String> {
    let (address, zone) = match text.split_once('%') {
        Some((address, zone)) => {
            let zone = zone.strip_prefix("25").filter(|rest| !rest.is_empty()).unwrap_or(zone);
            (address, Some(zone))
        }
        None => (text, None),
    };
    address.parse::<Ipv6Addr>().ok()?;
    match zone {
        Some(zone) if is_plain_word(zone) => Some(format!("{address}%{zone}")),
        Some(_) => None,
        None => Some(address.to_string()),
    }
}

fn host_option(value: String, at: usize) -> Result<String, UrlError> {
    if let Some(comma) = value.find(',') {
        return fail(
            UrlPart::Options,
            at + comma,
            format!(
                "multiple hosts are not supported: found {} hosts, give exactly one",
                value.split(',').count()
            ),
        );
    }
    if value.chars().any(char::is_whitespace) {
        return fail(UrlPart::Options, at, "the host contains a space");
    }
    Ok(value)
}

fn canonical_option(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn option_label(key: &str) -> String {
    match is_plain_word(key) {
        true => format!("option '{key}'"),
        false => "an option".to_string(),
    }
}

fn apply_options(parsed: &mut ParsedUrl, query: &str, at: usize) -> Result<(), UrlError> {
    let is_server = parsed.config.driver.form().server.is_some();
    let is_postgres = parsed.config.driver == DriverKind::Postgres;
    let mut explicit_mode = None;
    let mut system_trust = false;
    let mut pair_at = at;
    for pair in query.split('&') {
        let this_at = pair_at;
        pair_at += pair.len() + 1;
        if pair.is_empty() {
            continue;
        }
        let Some((raw_key, raw_value)) = pair.split_once('=') else {
            return fail(
                UrlPart::Options,
                this_at,
                "an option has no '='; write it as name=value",
            );
        };
        let key = decode_part(raw_key, UrlPart::Options, this_at)?;
        if key.is_empty() {
            return fail(UrlPart::Options, this_at, "an option has no name before '='");
        }
        let value_at = this_at + raw_key.len() + 1;
        let value = decode_part(raw_value, UrlPart::Options, value_at)?;
        let canonical = canonical_option(&key);
        let tls = &mut parsed.config.tls;
        match canonical.as_str() {
            "sslmode" if is_server => match TlsMode::parse(&value) {
                Some(mode) => explicit_mode = Some(mode),
                None => {
                    return fail(
                        UrlPart::Options,
                        value_at,
                        format!(
                            "{} has an unknown value; use disable, prefer, require, verify-ca \
                             or verify-full",
                            option_label(&key)
                        ),
                    );
                }
            },
            "sslrootcert" | "sslca" if is_server => {
                system_trust = value == "system";
                tls.ca_cert = non_empty(value).filter(|_| !system_trust).map(PathBuf::from);
            }
            "sslcert" if is_server => tls.client_cert = non_empty(value).map(PathBuf::from),
            "sslkey" if is_server => tls.client_key = non_empty(value).map(PathBuf::from),
            "user" if is_server && !value.is_empty() => parsed.config.user = Some(value),
            "password" if is_server && !value.is_empty() => parsed.password = Some(Password(value)),
            "user" | "password" if is_server => {}
            "host" if is_postgres && !value.is_empty() => parsed.config.host = host_option(value, value_at)?,
            "port" if is_postgres && !value.is_empty() => parsed.config.port = parse_port(&value, value_at)?,
            "dbname" if is_postgres && !value.is_empty() => parsed.config.database = Some(value),
            "host" | "port" | "dbname" if is_postgres => {}
            "sslpassword" if is_server => {
                parsed.client_key_passphrase = non_empty(value).map(Password);
            }
            _ if is_secret_option(&key) => {
                return fail(
                    UrlPart::Options,
                    this_at,
                    format!(
                        "{} holds a secret, which a connection cannot store; remove it from the \
                         URL",
                        option_label(&key)
                    ),
                );
            }
            _ => {
                parsed.config.options.insert(key, value);
            }
        }
    }
    let tls = &mut parsed.config.tls;
    match (system_trust, explicit_mode) {
        (true, None | Some(TlsMode::VerifyFull)) => tls.mode = TlsMode::VerifyFull,
        (true, Some(_)) => {
            return fail(
                UrlPart::Options,
                at,
                "sslrootcert=system verifies the server against the system's certificates, so sslmode must be \
                 verify-full or left out",
            );
        }
        (false, Some(mode)) => tls.mode = mode,
        (false, None) => {}
    }
    Ok(())
}

fn tls_option_names(driver: DriverKind) -> [&'static str; 4] {
    match driver {
        DriverKind::MySql | DriverKind::MariaDb => ["ssl-mode", "ssl-ca", "ssl-cert", "ssl-key"],
        DriverKind::Postgres | DriverKind::Sqlite | DriverKind::DuckDb | DriverKind::Demo => {
            ["sslmode", "sslrootcert", "sslcert", "sslkey"]
        }
    }
}

fn tls_mode_word(driver: DriverKind, mode: TlsMode) -> &'static str {
    match (driver, mode) {
        (DriverKind::MySql | DriverKind::MariaDb, TlsMode::Disable) => "DISABLED",
        (DriverKind::MySql | DriverKind::MariaDb, TlsMode::Prefer) => "PREFERRED",
        (DriverKind::MySql | DriverKind::MariaDb, TlsMode::Require) => "REQUIRED",
        (DriverKind::MySql | DriverKind::MariaDb, TlsMode::VerifyCa) => "VERIFY_CA",
        (DriverKind::MySql | DriverKind::MariaDb, TlsMode::VerifyFull) => "VERIFY_IDENTITY",
        (DriverKind::Postgres | DriverKind::Sqlite | DriverKind::DuckDb | DriverKind::Demo, mode) => mode.as_str(),
    }
}

fn push_query(url: &mut String, pairs: &[(String, String)]) {
    for (index, (key, value)) in pairs.iter().enumerate() {
        url.push(if index == 0 { '?' } else { '&' });
        url.push_str(&percent::encode(key, percent::USERINFO));
        url.push('=');
        url.push_str(&percent::encode(value, percent::PATH));
    }
}

/// Writes a config as a URL that [`parse_connection_url`] reads back. The password appears
/// only when one is passed in.
pub fn format_connection_url(config: &ConnectionConfig, password: Option<&Password>) -> String {
    let driver = config.driver;
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut url = format!("{}:", driver.scheme());
    if driver.form().database.is_file() {
        let path = config.database.as_deref().unwrap_or_default();
        if path.starts_with('/') {
            url.push_str("//");
        }
        let keep = match path {
            "/:memory:" => percent::PATH,
            _ => percent::FILE_PATH,
        };
        url.push_str(&percent::encode(path, keep));
    } else {
        url.push_str("//");
        let user = config.user.as_deref().unwrap_or_default();
        url.push_str(&percent::encode(user, percent::USERINFO));
        if let Some(password) = password {
            url.push(':');
            url.push_str(&percent::encode(password.expose(), percent::USERINFO));
        }
        if !user.is_empty() || password.is_some() {
            url.push('@');
        }
        if ipv6_literal(&config.host).is_some() {
            url.push_str(&format!("[{}]", config.host.replacen('%', "%25", 1)));
        } else {
            url.push_str(&percent::encode(&config.host, percent::USERINFO));
        }
        if let Some(port) = config.port.filter(|port| Some(*port) != driver.default_port()) {
            url.push_str(&format!(":{port}"));
        }
        if let Some(database) = config.database.as_deref().filter(|name| !name.is_empty()) {
            url.push('/');
            url.push_str(&percent::encode(database, percent::USERINFO));
        }
        let [mode, ca_cert, client_cert, client_key] = tls_option_names(driver);
        if config.tls.mode != TlsMode::default() {
            pairs.push((mode.to_string(), tls_mode_word(driver, config.tls.mode).to_string()));
        }
        for (name, path) in [
            (ca_cert, &config.tls.ca_cert),
            (client_cert, &config.tls.client_cert),
            (client_key, &config.tls.client_key),
        ] {
            if let Some(path) = path {
                pairs.push((name.to_string(), path.to_string_lossy().into_owned()));
            }
        }
    }
    pairs.extend(config.options.iter().map(|(key, value)| (key.clone(), value.clone())));
    push_query(&mut url, &pairs);
    url
}

#[cfg(test)]
#[path = "url_tests.rs"]
mod tests;
