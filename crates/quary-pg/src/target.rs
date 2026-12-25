//! A connection target taken apart into what `postgres` connects with and the TLS settings it
//! does not understand: `sslmode` beyond `require`, the CA file and the client certificate.

use std::path::PathBuf;

use postgres::Config;
use postgres::config::SslMode;
use quary_core::connection::{DriverKind, TlsMode, TlsSettings, format_connection_url, parse_connection_url};
use quary_core::error::DbError;

use crate::pooler;

/// Why any value but [`pooler::KEEPS_SESSION`] is refused.
const UNKNOWN_POOLER: &str = "pooler has an unknown value; use pooler=session for one that keeps a server session for \
    each connection, or leave it out";

/// The options a `key=value` string may give, which an error may name: anything else could be
/// part of an unquoted password.
const CONNINFO_OPTIONS: [&str; 23] = [
    "host",
    "hostaddr",
    "port",
    "user",
    "password",
    "dbname",
    "options",
    "application_name",
    "connect_timeout",
    "tcp_user_timeout",
    "keepalives",
    "keepalives_idle",
    "keepalives_interval",
    "keepalives_retries",
    "target_session_attrs",
    "channel_binding",
    "load_balance_hosts",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "sslcert",
    "sslkey",
    "sslpassword",
];

const UNKNOWN_URL_OPTION: &str = "the URL has an option Quary does not know, or one with a value it cannot read";

pub(crate) struct Target {
    pub config: Config,
    pub tls: TlsSettings,
    /// Whether the target gave a passphrase for the client key.
    pub key_passphrase: bool,
    /// Whether the target says that its pooler keeps one server session for each connection.
    pub keeps_session: bool,
}

/// Reads a `postgres://` URL or a libpq `key=value` connection string.
pub(crate) fn parse(target: &str) -> Result<Target, DbError> {
    let (config, tls, key_passphrase, keeps_session) = if target.contains("://") {
        from_url(target)?
    } else {
        from_conninfo(target)?
    };
    let mut config: Config = config;
    config.ssl_mode(match tls.mode {
        TlsMode::Disable => SslMode::Disable,
        TlsMode::Prefer => SslMode::Prefer,
        TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => SslMode::Require,
    });
    Ok(Target {
        config,
        tls,
        key_passphrase,
        keeps_session,
    })
}

fn keeps_session(value: &str) -> Result<bool, DbError> {
    match value {
        "" => Ok(false),
        pooler::KEEPS_SESSION => Ok(true),
        _ => Err(DbError::new(UNKNOWN_POOLER)),
    }
}

fn from_url(target: &str) -> Result<(Config, TlsSettings, bool, bool), DbError> {
    let parsed = parse_connection_url(target).map_err(|err| DbError::new(err.message))?;
    if parsed.config.driver != DriverKind::Postgres {
        return Err(DbError::new("this is not a Postgres URL; start it with postgres://"));
    }
    let mut plain = parsed.config.clone();
    plain.tls = TlsSettings::default();
    let given = plain.options.remove(pooler::OPTION).unwrap_or_default();
    let config = format_connection_url(&plain, parsed.password.as_ref())
        .parse()
        .map_err(|_: postgres::Error| DbError::new(UNKNOWN_URL_OPTION))?;
    let key_passphrase = parsed.client_key_passphrase.is_some();
    Ok((config, parsed.config.tls, key_passphrase, keeps_session(&given)?))
}

fn from_conninfo(target: &str) -> Result<(Config, TlsSettings, bool, bool), DbError> {
    let mut tls = TlsSettings::default();
    let mut mode = None;
    let mut system_trust = false;
    let mut key_passphrase = false;
    let mut one_session = false;
    let mut rest = Vec::new();
    for (key, value) in conninfo_pairs(target)? {
        let path = || (!value.is_empty()).then(|| PathBuf::from(&value));
        match key.as_str() {
            "sslmode" => {
                mode = Some(TlsMode::parse(&value).ok_or_else(|| {
                    DbError::new("sslmode has an unknown value; use disable, prefer, require, verify-ca or verify-full")
                })?);
            }
            "sslrootcert" => {
                system_trust = value == "system";
                tls.ca_cert = path().filter(|_| !system_trust);
            }
            "sslcert" => tls.client_cert = path(),
            "sslkey" => tls.client_key = path(),
            "sslpassword" => key_passphrase = !value.is_empty(),
            pooler::OPTION => one_session = keeps_session(&value)?,
            key if !CONNINFO_OPTIONS.contains(&key) => {
                return Err(DbError::new(
                    "the connection string has an option Quary does not know; write it as key=value pairs, with \
                     single quotes around a value with spaces",
                ));
            }
            _ => rest.push(format!("{key}='{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))),
        }
    }
    tls.mode = match (system_trust, mode) {
        (true, None | Some(TlsMode::VerifyFull)) => TlsMode::VerifyFull,
        (true, Some(_)) => {
            return Err(DbError::new(
                "sslrootcert=system verifies the server against the system's certificates, so sslmode must be \
                 verify-full or left out",
            ));
        }
        (false, mode) => mode.unwrap_or_default(),
    };
    let config = rest
        .join(" ")
        .parse()
        .map_err(|err: postgres::Error| DbError::new(err.to_string()))?;
    Ok((config, tls, key_passphrase, one_session))
}

/// The `key=value` pairs of a libpq connection string. Values may be single-quoted, and a
/// backslash escapes the character after it.
fn conninfo_pairs(text: &str) -> Result<Vec<(String, String)>, DbError> {
    let mut chars = text.chars().peekable();
    let mut pairs = Vec::new();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            return Ok(pairs);
        }
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && !c.is_whitespace()) {
            key.push(c);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.next() != Some('=') {
            return Err(DbError::new(
                "the connection string has a word without '='; write it as key=value pairs, with single quotes \
                 around a value with spaces",
            ));
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let quoted = chars.next_if_eq(&'\'').is_some();
        let mut value = String::new();
        loop {
            match chars.next() {
                Some('\\') => value.extend(chars.next()),
                Some('\'') if quoted => break,
                Some(c) if !quoted && c.is_whitespace() => break,
                Some(c) => value.push(c),
                None if quoted => {
                    return Err(DbError::new("a value in the connection string has no closing quote"));
                }
                None => break,
            }
        }
        pairs.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(text: &str) -> Vec<(String, String)> {
        conninfo_pairs(text).unwrap_or_else(|err| panic!("{err}"))
    }

    fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn target(text: &str) -> Target {
        parse(text).unwrap_or_else(|err| panic!("{text}: {err}"))
    }

    #[test]
    fn conninfo_values_may_be_quoted_escaped_or_spaced() {
        assert_eq!(
            pairs(r"  host=localhost port = 5433 password='it\'s a \\ secret' user=a\ b application_name=''"),
            owned(&[
                ("host", "localhost"),
                ("port", "5433"),
                ("password", r"it's a \ secret"),
                ("user", "a b"),
                ("application_name", ""),
            ])
        );
        assert_eq!(pairs("   "), owned(&[]));
    }

    #[test]
    fn malformed_conninfo_is_an_error_that_does_not_repeat_values() {
        for text in ["host", "host localhost", "password='hunter2"] {
            let err = conninfo_pairs(text).err().unwrap_or_else(|| panic!("{text} parsed"));
            assert!(!err.message.contains("hunter2"), "{}", err.message);
        }
    }

    #[test]
    fn an_unknown_option_in_a_url_is_an_error_that_does_not_repeat_it() {
        for url in [
            "postgres://app:secret@localhost/shop?schema=public",
            "postgres://app:secret@localhost/shop?connect_timeout=soon",
        ] {
            let err = parse(url).err().unwrap_or_else(|| panic!("{url} parsed"));
            assert_eq!(err.message, UNKNOWN_URL_OPTION);
        }
    }

    #[test]
    fn tls_options_are_taken_out_of_a_url() {
        let parsed = target(
            "postgres://app:secret@db.example.com:5433/app?sslmode=verify-ca&sslrootcert=ca.pem\
             &sslcert=client.pem&sslkey=client.key&application_name=quary",
        );
        assert_eq!(parsed.tls.mode, TlsMode::VerifyCa);
        assert_eq!(parsed.tls.ca_cert, Some(PathBuf::from("ca.pem")));
        assert_eq!(parsed.tls.client_cert, Some(PathBuf::from("client.pem")));
        assert_eq!(parsed.tls.client_key, Some(PathBuf::from("client.key")));
        assert!(!parsed.key_passphrase);
        assert_eq!(parsed.config.get_ssl_mode(), SslMode::Require);
        assert_eq!(parsed.config.get_user(), Some("app"));
        assert_eq!(parsed.config.get_password(), Some(&b"secret"[..]));
        assert_eq!(parsed.config.get_dbname(), Some("app"));
        assert_eq!(parsed.config.get_ports(), [5433]);
        assert_eq!(parsed.config.get_application_name(), Some("quary"));
    }

    #[test]
    fn tls_options_are_taken_out_of_a_conninfo_string() {
        let parsed = target(
            "host=localhost user=app password='p w' sslmode=verify-full sslrootcert=ca.pem sslcert=c.pem \
             sslkey=c.key sslpassword=x dbname=app",
        );
        assert_eq!(parsed.tls.mode, TlsMode::VerifyFull);
        assert_eq!(parsed.tls.ca_cert, Some(PathBuf::from("ca.pem")));
        assert_eq!(parsed.tls.client_cert, Some(PathBuf::from("c.pem")));
        assert_eq!(parsed.tls.client_key, Some(PathBuf::from("c.key")));
        assert!(parsed.key_passphrase);
        assert_eq!(parsed.config.get_password(), Some(&b"p w"[..]));
        assert_eq!(parsed.config.get_dbname(), Some("app"));
    }

    #[test]
    fn a_target_can_say_that_its_pooler_keeps_the_session() {
        for (text, keeps_session) in [
            ("postgres://localhost/app", false),
            ("postgres://localhost/app?pooler=session&connect_timeout=5", true),
            ("host=localhost", false),
            ("host=localhost pooler=session", true),
        ] {
            assert_eq!(target(text).keeps_session, keeps_session, "{text}");
        }
        for text in ["postgres://localhost/app?pooler=transaction", "host=localhost pooler=1"] {
            let err = parse(text).err().unwrap_or_else(|| panic!("{text} parsed"));
            assert!(err.message.contains("pooler=session"), "{}", err.message);
        }
    }

    #[test]
    fn each_mode_maps_onto_what_postgres_negotiates() {
        let cases = [
            ("disable", SslMode::Disable),
            ("prefer", SslMode::Prefer),
            ("require", SslMode::Require),
            ("verify-ca", SslMode::Require),
            ("verify-full", SslMode::Require),
        ];
        for (word, ssl_mode) in cases {
            for text in [
                format!("postgres://localhost/app?sslmode={word}"),
                format!("host=localhost sslmode={word}"),
            ] {
                assert_eq!(target(&text).config.get_ssl_mode(), ssl_mode, "{text}");
            }
        }
        assert_eq!(target("postgres://localhost/app").tls.mode, TlsMode::Prefer);
        assert_eq!(target("host=localhost").config.get_ssl_mode(), SslMode::Prefer);
    }

    #[test]
    fn system_trust_means_verify_full_in_both_forms() {
        for text in [
            "postgres://localhost/app?sslrootcert=system",
            "host=localhost sslrootcert=system",
        ] {
            let parsed = target(text);
            assert_eq!(parsed.tls.mode, TlsMode::VerifyFull, "{text}");
            assert_eq!(parsed.tls.ca_cert, None, "{text}");
        }
        for text in [
            "postgres://localhost/app?sslrootcert=system&sslmode=require",
            "host=localhost sslrootcert=system sslmode=require",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn bad_targets_are_errors_without_the_password() {
        for text in [
            "postgres://app:hunter2@localhost/app?sslmode=sometimes",
            "host=localhost password=hunter2 sslmode=sometimes",
            "mysql://app:hunter2@localhost/app",
            "host=localhost password=hunter2 nonsense=1",
            "host=localhost password=correct hunter2",
            "host=localhost password=correct hunter2=horse",
            "host=localhost password=correct hunter2='horse",
            "host=localhost password=correct hunter2 = horse",
            "app:hunter2@tcp(localhost:3306)/shop?parseTime=true",
        ] {
            let err = parse(text).err().unwrap_or_else(|| panic!("{text} parsed"));
            assert!(!err.message.contains("hunter2"), "{}", err.message);
        }
    }
}
