use super::config::{ConnectionConfig, SshSettings};
use crate::ssh::TunnelEndpoint;

/// How a saved connection reaches its database. A tunnelled connection only ever connects through
/// the tunnel's endpoint, so a tunnel that fails never turns into a direct connection.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectPlan {
    /// Straight to the host and port in the config.
    Direct(ConnectionConfig),
    /// Through ssh to `remote_host:remote_port` as the SSH host sees them.
    Tunnel {
        ssh: SshSettings,
        remote_host: String,
        remote_port: u16,
        /// The config to connect with once the tunnel listens, before [`ConnectPlan::through`]
        /// points it at the tunnel's socket.
        config: ConnectionConfig,
    },
    /// Not at all: this extra option could send it elsewhere than its fields say.
    Refused { option: &'static str },
}

impl ConnectPlan {
    pub fn of(config: &ConnectionConfig) -> ConnectPlan {
        if let Some(option) = config.overriding_option() {
            return ConnectPlan::Refused { option };
        }
        match &config.ssh {
            Some(ssh) => ConnectPlan::Tunnel {
                ssh: ssh.clone(),
                remote_host: config.host.clone(),
                remote_port: config.effective_port().unwrap_or_default(),
                config: config.clone(),
            },
            None => ConnectPlan::Direct(config.clone()),
        }
    }

    pub fn is_tunnelled(&self) -> bool {
        matches!(self, ConnectPlan::Tunnel { .. })
    }

    /// The config to connect with: the direct one as it is, a tunnelled one pointed at the socket
    /// directory of `endpoint` and nowhere else. A tunnelled plan without an endpoint has none, and
    /// neither has a refused one.
    pub fn through(&self, endpoint: Option<&TunnelEndpoint>) -> Option<ConnectionConfig> {
        match (self, endpoint) {
            (ConnectPlan::Direct(config), _) => Some(config.clone()),
            (ConnectPlan::Tunnel { config, .. }, Some(endpoint)) => {
                let mut target = config.clone();
                target.host = endpoint.socket_dir.to_string_lossy().into_owned();
                target.port = Some(endpoint.port);
                target.ssh = None;
                Some(target)
            }
            (ConnectPlan::Tunnel { .. }, None) | (ConnectPlan::Refused { .. }, _) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::connection::TlsMode;
    use crate::connection::config::OVERRIDING_OPTIONS;
    use crate::driver::DriverKind;

    fn shop() -> ConnectionConfig {
        let mut config = ConnectionConfig::new("Shop", DriverKind::Postgres);
        config.host = "db.internal".into();
        config.database = Some("shop".into());
        config
    }

    fn bastion() -> SshSettings {
        SshSettings {
            host: "bastion".into(),
            ..SshSettings::default()
        }
    }

    #[test]
    fn a_connection_with_an_option_that_names_a_field_connects_nowhere() {
        let mut secured = shop();
        secured.tls.mode = TlsMode::VerifyFull;
        let mut tunnelled = shop();
        tunnelled.ssh = Some(bastion());
        for option in OVERRIDING_OPTIONS {
            for config in [&secured, &tunnelled] {
                let mut config = config.clone();
                config.options.insert(option.to_uppercase(), "elsewhere".into());
                let plan = ConnectPlan::of(&config);
                assert_eq!(plan, ConnectPlan::Refused { option });
                assert_eq!(plan.through(None), None);
                assert_eq!(plan.through(Some(&endpoint())), None);
            }
        }
    }

    fn endpoint() -> TunnelEndpoint {
        TunnelEndpoint {
            socket_dir: PathBuf::from("/tmp/quary-tunnel-1-0"),
            socket_path: PathBuf::from("/tmp/quary-tunnel-1-0/.s.PGSQL.5432"),
            port: 5432,
        }
    }

    #[test]
    fn a_connection_without_ssh_connects_directly() {
        let config = shop();
        let plan = ConnectPlan::of(&config);
        assert!(!plan.is_tunnelled());
        assert_eq!(plan.through(None), Some(config.clone()));
        assert_eq!(plan.through(Some(&endpoint())), Some(config));
    }

    #[test]
    fn a_connection_with_ssh_forwards_its_host_and_default_port() {
        let mut config = shop();
        config.ssh = Some(bastion());
        let plan = ConnectPlan::of(&config);
        assert!(plan.is_tunnelled());
        let ConnectPlan::Tunnel {
            ssh,
            remote_host,
            remote_port,
            ..
        } = &plan
        else {
            panic!("ssh settings make a tunnel: {plan:?}");
        };
        assert_eq!(
            (ssh, remote_host.as_str(), *remote_port),
            (&bastion(), "db.internal", 5432)
        );
        config.port = Some(6543);
        assert!(matches!(
            ConnectPlan::of(&config),
            ConnectPlan::Tunnel { remote_port: 6543, .. }
        ));
    }

    #[test]
    fn a_tunnelled_connection_reaches_only_the_tunnel_socket() {
        let mut config = shop();
        config.port = Some(6543);
        config.ssh = Some(bastion());
        let plan = ConnectPlan::of(&config);
        let target = plan.through(Some(&endpoint())).expect("an endpoint gives a target");
        assert_eq!(target.host, "/tmp/quary-tunnel-1-0");
        assert_eq!(target.port, Some(5432));
        assert_eq!(target.ssh, None);
        assert_eq!(target.database.as_deref(), Some("shop"));
    }

    #[test]
    fn a_tunnelled_connection_without_its_tunnel_never_falls_back_to_the_host() {
        let mut config = shop();
        config.ssh = Some(bastion());
        assert_eq!(ConnectPlan::of(&config).through(None), None);
    }
}
