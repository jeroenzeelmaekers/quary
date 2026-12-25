//! A connection target taken apart into what the client connects with.

use std::path::PathBuf;
use std::time::Duration;

use quary_core::connection::{ConnectionConfig, DriverKind, Password, parse_connection_url};
use quary_core::driver::{ConnectionTarget, TunnelEnd};
use quary_core::error::DbError;

use crate::wire::{Endpoint, Options, Tls};

/// How long connecting may take, signing in included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_PORT: u16 = 3306;
const DEFAULT_HOST: &str = "localhost";

/// Reads `target` without connecting, and without reading the files its TLS settings name.
pub(crate) fn check(target: &ConnectionTarget) -> Result<(), DbError> {
    parse(target).map(drop)
}

pub(crate) fn options(target: &ConnectionTarget) -> Result<Options, DbError> {
    let parsed = parse(target)?;
    Ok(Options {
        endpoint: endpoint(&parsed.config, target.tunnel()),
        address: None,
        tls: Tls::new(&parsed.config.tls, parsed.has_key_passphrase)?,
        user: parsed.config.user.unwrap_or_default(),
        password: parsed.password,
        database: parsed.config.database.filter(|name| !name.is_empty()),
        timeout: CONNECT_TIMEOUT,
    })
}

struct Parsed {
    config: ConnectionConfig,
    password: Password,
    has_key_passphrase: bool,
}

fn parse(target: &ConnectionTarget) -> Result<Parsed, DbError> {
    let parsed = parse_connection_url(target.as_str()).map_err(|err| DbError::new(err.message))?;
    if !matches!(parsed.config.driver, DriverKind::MySql | DriverKind::MariaDb) {
        return Err(DbError::new(
            "this is not a MySQL or MariaDB URL; start it with mysql:// or mariadb://",
        ));
    }
    if !parsed.config.options.is_empty() {
        return Err(DbError::new(
            "the URL has an option Quary does not know; for MySQL and MariaDB it knows ssl-mode, ssl-ca, ssl-cert \
             and ssl-key",
        ));
    }
    Ok(Parsed {
        config: parsed.config,
        password: parsed.password.unwrap_or_else(|| Password::new("")),
        has_key_passphrase: parsed.client_key_passphrase.is_some(),
    })
}

/// A tunnel comes first: its target has the folder of the tunnel's socket for a host, which would pass
/// for a server's own socket.
fn endpoint(config: &ConnectionConfig, tunnel: Option<&TunnelEnd>) -> Endpoint {
    if let Some(tunnel) = tunnel {
        return Endpoint::Tunnel {
            socket: tunnel.socket.clone(),
            host: tunnel.host.clone(),
        };
    }
    match config.host.as_str() {
        path if path.starts_with('/') => Endpoint::Unix(PathBuf::from(path)),
        host => Endpoint::Tcp {
            host: if host.is_empty() { DEFAULT_HOST } else { host }.to_owned(),
            port: config.port.unwrap_or(DEFAULT_PORT),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(url: &str) -> Options {
        options(&ConnectionTarget::new(url)).unwrap_or_else(|err| panic!("{url}: {err}"))
    }

    fn tcp(host: &str, port: u16) -> Endpoint {
        Endpoint::Tcp {
            host: host.to_owned(),
            port,
        }
    }

    #[test]
    fn a_url_says_where_to_connect_and_as_whom() {
        let options = read("mysql://app:p%40ss@db.example.com:3307/shop?ssl-mode=DISABLED");
        assert_eq!(options.endpoint, tcp("db.example.com", 3307));
        assert_eq!(options.user, "app");
        assert_eq!(options.password.expose(), "p@ss");
        assert_eq!(options.database.as_deref(), Some("shop"));
        assert!(options.tls.is_none());
    }

    #[test]
    fn what_a_url_leaves_out_has_a_default() {
        let options = read("mariadb://app@localhost");
        assert_eq!(options.endpoint, tcp("localhost", 3306));
        assert_eq!(options.password.expose(), "");
        assert_eq!(options.database, None);
        assert!(options.tls.is_some(), "TLS is used when the server has it");
    }

    #[test]
    fn a_tunnel_is_never_taken_for_the_servers_own_socket() {
        let url = "mysql://app@%2Ftmp%2Fquary/shop";
        assert_eq!(read(url).endpoint, Endpoint::Unix(PathBuf::from("/tmp/quary")));
        let tunnel = TunnelEnd {
            socket: PathBuf::from("/tmp/quary/.s.PGSQL.3306"),
            host: "db.internal".to_owned(),
        };
        let through = options(&ConnectionTarget::new(url).through(tunnel.clone()));
        let expected = Endpoint::Tunnel {
            socket: tunnel.socket,
            host: tunnel.host,
        };
        assert_eq!(through.map(|options| options.endpoint), Ok(expected));
    }

    #[test]
    fn a_target_that_cannot_be_used_is_refused_without_repeating_it() {
        for url in [
            "postgres://app:hunter2@localhost/shop",
            "mysql://app:hunter2@localhost/shop?hunter2=hunter2",
            "mysql://app:hunter2@localhost:port/shop",
            "app:hunter2@localhost",
        ] {
            let Err(err) = check(&ConnectionTarget::new(url)) else {
                panic!("{url} was read");
            };
            assert!(!err.message.contains("hunter2"), "{err}");
        }
    }
}
