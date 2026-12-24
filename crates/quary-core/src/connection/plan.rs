use super::config::{ConnectionConfig, SshSettings};
use crate::ssh::TunnelEndpoint;

const SSH_PORT: u16 = 22;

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
}

impl ConnectionConfig {
    /// Whether `other` reaches the same database as the same user, by the same way: the driver,
    /// host, port, user, database and SSH servers are what they were. How it is called, marked
    /// or secured does not matter.
    pub fn same_destination(&self, other: &ConnectionConfig) -> bool {
        self.destination() == other.destination()
    }

    fn destination(&self) -> impl PartialEq + '_ {
        let tunnel = self
            .ssh
            .as_ref()
            .map(|ssh| (&ssh.host, ssh.port.unwrap_or(SSH_PORT), &ssh.user, &ssh.jump_host));
        (
            self.driver,
            &self.host,
            self.effective_port(),
            &self.user,
            &self.database,
            self.options.get("hostaddr"),
            tunnel,
        )
    }
}

impl ConnectPlan {
    pub fn of(config: &ConnectionConfig) -> ConnectPlan {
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
    /// directory of `endpoint` and nowhere else. A tunnelled plan without an endpoint has none.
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
            (ConnectPlan::Tunnel { .. }, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::connection::Environment;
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

    fn endpoint() -> TunnelEndpoint {
        TunnelEndpoint {
            socket_dir: PathBuf::from("/tmp/quary-tunnel-1-0"),
            socket_path: PathBuf::from("/tmp/quary-tunnel-1-0/.s.PGSQL.5432"),
            port: 5432,
        }
    }

    #[test]
    fn a_new_name_or_marking_keeps_the_destination() {
        let shop = shop();
        let mut edited = shop.clone();
        edited.name = "Orders".into();
        edited.colour = Some("#ff3b30".into());
        edited.environment = Environment::Production;
        edited.port = None;
        edited.options.insert("application_name".into(), "quary".into());
        assert!(shop.same_destination(&edited));
        let mut tunnelled = shop.clone();
        tunnelled.ssh = Some(bastion());
        let mut default_port = tunnelled.clone();
        default_port.ssh = Some(SshSettings {
            port: Some(22),
            identity_file: Some(PathBuf::from("id_ed25519")),
            ..bastion()
        });
        assert!(tunnelled.same_destination(&default_port));
    }

    #[test]
    fn each_part_of_where_it_connects_changes_the_destination() {
        let edits: [fn(&mut ConnectionConfig); 8] = [
            |c| c.driver = DriverKind::MySql,
            |c| c.host = "localhost".into(),
            |c| c.port = Some(6432),
            |c| c.user = Some("app".into()),
            |c| c.database = Some("orders".into()),
            |c| {
                c.options.insert("hostaddr".into(), "127.0.0.1".into());
            },
            |c| c.ssh = None,
            |c| {
                c.ssh = Some(SshSettings {
                    jump_host: Some("gateway".into()),
                    ..bastion()
                })
            },
        ];
        let mut tunnelled = shop();
        tunnelled.ssh = Some(bastion());
        for (at, edit) in edits.into_iter().enumerate() {
            let mut edited = tunnelled.clone();
            edit(&mut edited);
            assert!(!tunnelled.same_destination(&edited), "edit {at}");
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
