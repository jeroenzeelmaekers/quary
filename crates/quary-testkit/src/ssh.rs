//! An sshd that reaches a Postgres fixture. Neither compose nor CI starts one, so the tests that
//! need it skip unless the environment names it.

use std::path::PathBuf;

use quary_core::connection::SshSettings;
use quary_core::ssh::TunnelOptions;

/// An ssh config with the key, user, port and known hosts file for the sshd.
pub const CONFIG_VAR: &str = "QUARY_TEST_SSH_CONFIG";
/// The host alias in that config.
pub const HOST_VAR: &str = "QUARY_TEST_SSH_HOST";
/// The database's `host:port` as the sshd sees it.
pub const DB_VAR: &str = "QUARY_TEST_SSH_DB";

#[derive(Debug, PartialEq, Eq)]
pub struct SshServer {
    pub config: PathBuf,
    pub host: String,
    pub db_host: String,
    pub db_port: u16,
}

impl SshServer {
    pub fn settings(&self) -> SshSettings {
        SshSettings {
            host: self.host.clone(),
            ..SshSettings::default()
        }
    }

    pub fn options(&self) -> TunnelOptions {
        TunnelOptions {
            config_file: Some(self.config.clone()),
            ..TunnelOptions::default()
        }
    }
}

/// The sshd the environment names, or `None` after printing why the test skips.
///
/// # Panics
/// When the database's address is not `host:port`.
pub fn ssh_server() -> Option<SshServer> {
    let given = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
    let (Some(config), Some(host), Some(db)) = (given(CONFIG_VAR), given(HOST_VAR), given(DB_VAR)) else {
        eprintln!("skipped: no sshd; name one in {CONFIG_VAR}, {HOST_VAR} and {DB_VAR}");
        return None;
    };
    let Some((db_host, db_port)) = host_and_port(&db) else {
        panic!("{DB_VAR} is not host:port: {db}");
    };
    Some(SshServer {
        config: PathBuf::from(config),
        host,
        db_host,
        db_port,
    })
}

fn host_and_port(address: &str) -> Option<(String, u16)> {
    let (host, port) = address.rsplit_once(':')?;
    Some((host.to_owned(), port.parse().ok()?)).filter(|(host, _)| !host.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_address_needs_a_host_and_a_port() {
        assert_eq!(host_and_port("postgres:5432"), Some(("postgres".to_owned(), 5432)));
        for refused in ["postgres", ":5432", "postgres:", "postgres:port"] {
            assert_eq!(host_and_port(refused), None, "{refused}");
        }
    }
}
