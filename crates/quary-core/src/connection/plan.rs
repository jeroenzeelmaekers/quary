use super::config::{ConnectionConfig, Environment, SshSettings};
use super::{Password, format_connection_url};
use crate::driver::{ConnectionTarget, TunnelEnd};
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

impl ConnectionConfig {
    /// Whether `other` reaches the same database as the same user, by the same way: the driver,
    /// host, `hostaddr`, port, user, database and SSH servers are written as they were. How it is
    /// called, marked or secured does not matter. An SSH port left empty is not 22: ssh then
    /// reads it from `~/.ssh/config`.
    pub fn same_destination(&self, other: &ConnectionConfig) -> bool {
        self.destination() == other.destination()
    }

    /// Whether `other` reaches the same database the same way, also as another user: what was read
    /// or changed there means the same. Without a database a server opens the one named after the
    /// user.
    pub fn same_database(&self, other: &ConnectionConfig) -> bool {
        let database = |config: &ConnectionConfig| match &config.database {
            Some(database) => (Some(database.clone()), None),
            None => (None, config.user.clone()),
        };
        self.way() == other.way() && database(self) == database(other)
    }

    fn destination(&self) -> impl PartialEq + '_ {
        (self.way(), &self.user, &self.database)
    }

    fn way(&self) -> impl PartialEq + '_ {
        let tunnel = self
            .ssh
            .as_ref()
            .map(|ssh| (&ssh.host, ssh.port, &ssh.user, &ssh.jump_host));
        (
            self.driver,
            &self.host,
            self.options.get("hostaddr"),
            self.effective_port(),
            tunnel,
        )
    }

    /// The server as a person reads it: `host:port`, with the SSH server it is reached through.
    /// `None` for a file and when no host is named.
    pub fn server(&self) -> Option<String> {
        let port = self.effective_port().filter(|_| !self.host.is_empty())?;
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        let mut server = format!("{host}:{port}");
        if let Some(address) = self.options.get("hostaddr") {
            server.push_str(&format!(" at {address}"));
        }
        if let Some(ssh) = &self.ssh {
            server.push_str(&format!(" through {}", ssh.host));
            if let Some(port) = ssh.port {
                server.push_str(&format!(":{port}"));
            }
        }
        Some(server)
    }
}

/// The environment an open window shows once its saved connection was edited from `before` to
/// `after`, when it shows `shown` and was opened on `opened`.
///
/// A window may be marked stricter than its server deserves, never less strict. From least to
/// strictest: no environment, which claims nothing, then Local, Development, Staging and
/// Production.
///
/// - A stricter environment is taken over from any edit, wherever the connection now points:
///   the same server can be written in ways Quary cannot tell from another one.
/// - A less strict one only when the edit itself changed the environment and left the
///   destination alone, and that destination is the window's.
/// - Anything else changes nothing.
pub fn environment_after_edit(
    shown: Option<Environment>,
    opened: &ConnectionConfig,
    before: &ConnectionConfig,
    after: &ConnectionConfig,
) -> Option<Environment> {
    let edited = Some(after.environment);
    let said_of_the_window =
        before.environment != after.environment && before.same_destination(after) && opened.same_destination(after);
    match edited > shown || said_of_the_window {
        true => edited,
        false => shown,
    }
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

    /// What a driver connects to: the config of [`ConnectPlan::through`] with its password, which says
    /// of a tunnelled one that it is.
    pub fn target(&self, endpoint: Option<&TunnelEndpoint>, password: Option<&Password>) -> Option<ConnectionTarget> {
        let target = ConnectionTarget::new(format_connection_url(&self.through(endpoint)?, password));
        Some(match (self, endpoint) {
            (ConnectPlan::Tunnel { remote_host, .. }, Some(endpoint)) => target.through(TunnelEnd {
                socket: endpoint.socket_path.clone(),
                host: remote_host.clone(),
            }),
            _ => target,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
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
        let mut identity = tunnelled.clone();
        identity.ssh = Some(SshSettings {
            identity_file: Some(PathBuf::from("id_ed25519")),
            ..bastion()
        });
        assert!(tunnelled.same_destination(&identity));
    }

    #[test]
    fn each_part_of_where_it_connects_changes_the_destination() {
        type Edit = fn(&mut ConnectionConfig);
        let edits: [(&str, Edit); 11] = [
            ("driver", |c| c.driver = DriverKind::MySql),
            ("host", |c| c.host = "localhost".into()),
            ("port", |c| c.port = Some(6432)),
            ("user", |c| c.user = Some("app".into())),
            ("database", |c| c.database = Some("orders".into())),
            ("hostaddr", |c| {
                c.options.insert("hostaddr".into(), "127.0.0.1".into());
            }),
            ("no ssh", |c| c.ssh = None),
            ("ssh host", |c| edit_ssh(c, |ssh| ssh.host = "gateway".into())),
            ("ssh port 22", |c| edit_ssh(c, |ssh| ssh.port = Some(22))),
            ("ssh user", |c| edit_ssh(c, |ssh| ssh.user = Some("deploy".into()))),
            ("jump host", |c| {
                edit_ssh(c, |ssh| ssh.jump_host = Some("gateway".into()))
            }),
        ];
        let mut tunnelled = shop();
        tunnelled.ssh = Some(bastion());
        for (what, edit) in edits {
            let mut edited = tunnelled.clone();
            edit(&mut edited);
            assert!(!tunnelled.same_destination(&edited), "{what}");
        }
    }

    #[test]
    fn another_user_reaches_the_same_database_unless_the_user_names_it() {
        let mut shop = shop();
        shop.user = Some("app".into());
        shop.database = Some("shop".into());
        shop.ssh = Some(bastion());
        let changed = |edit: fn(&mut ConnectionConfig)| {
            let mut other = shop.clone();
            edit(&mut other);
            shop.same_database(&other)
        };
        assert!(changed(|c| c.user = Some("owner".into())));
        assert!(changed(|c| c.name = "Orders".into()));
        assert!(!changed(|c| c.host = "/var/run/postgresql".into()));
        assert!(!changed(|c| c.port = Some(6432)));
        assert!(!changed(|c| c.database = Some("orders".into())));
        assert!(!changed(|c| c.database = None));
        assert!(!changed(|c| c.ssh = None));
        assert!(!changed(|c| edit_ssh(c, |ssh| ssh.host = "gateway".into())));
        shop.database = None;
        let mut other = shop.clone();
        other.user = Some("owner".into());
        assert!(!shop.same_database(&other), "each user has a database of its own");
    }

    fn edit_ssh(config: &mut ConnectionConfig, edit: impl FnOnce(&mut SshSettings)) {
        if let Some(ssh) = &mut config.ssh {
            edit(ssh);
        }
    }

    #[test]
    fn a_server_reads_as_host_port_and_the_way_there() {
        let mut config = shop();
        assert_eq!(config.server().as_deref(), Some("db.internal:5432"));
        config.ssh = Some(SshSettings {
            port: Some(2222),
            ..bastion()
        });
        assert_eq!(
            config.server().as_deref(),
            Some("db.internal:5432 through bastion:2222")
        );
        config.ssh = None;
        config.host = "::1".into();
        assert_eq!(config.server().as_deref(), Some("[::1]:5432"));
        config.options.insert("hostaddr".into(), "127.0.0.1".into());
        assert_eq!(config.server().as_deref(), Some("[::1]:5432 at 127.0.0.1"));
        assert_eq!(ConnectionConfig::new("Notes", DriverKind::Sqlite).server(), None);
        config.host.clear();
        assert_eq!(config.server(), None);
    }

    #[test]
    fn an_open_window_is_never_marked_less_strictly_than_was_said_of_its_server() {
        const STRICTNESS: [Option<Environment>; 5] = [
            None,
            Some(Environment::Local),
            Some(Environment::Development),
            Some(Environment::Staging),
            Some(Environment::Production),
        ];
        let after = shop();
        let mut database = shop();
        database.database = Some("orders".into());
        let mut server = shop();
        server.host = "localhost".into();
        let table = [
            (&after, &after, true),
            (&after, &database, false),
            (&after, &server, false),
            (&database, &after, false),
            (&database, &database, false),
            (&database, &server, false),
            (&server, &after, false),
            (&server, &database, false),
            (&server, &server, false),
        ];
        for (row, (opened, before, may_lower)) in table.into_iter().enumerate() {
            for (shown_at, shown) in STRICTNESS.into_iter().enumerate() {
                for said_before in STRICTNESS.into_iter().flatten() {
                    for (edited_at, edited) in STRICTNESS.into_iter().enumerate() {
                        let Some(environment) = edited else { continue };
                        let mut before = before.clone();
                        before.environment = said_before;
                        let mut after = after.clone();
                        after.environment = environment;
                        let changed = said_before != environment;
                        let takes = match edited_at.cmp(&shown_at) {
                            Ordering::Greater => true,
                            Ordering::Less => may_lower && changed,
                            Ordering::Equal => false,
                        };
                        assert_eq!(
                            environment_after_edit(shown, opened, &before, &after),
                            if takes { edited } else { shown },
                            "row {row}: shows {shown:?}, {said_before:?} edited to {environment:?}"
                        );
                    }
                }
            }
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
        let plan = ConnectPlan::of(&config);
        assert_eq!(plan.through(None), None);
        assert_eq!(plan.target(None, None), None);
    }

    #[test]
    fn only_a_tunnelled_target_says_which_host_is_behind_its_socket() {
        let mut config = shop();
        let password = Password::new("generated");
        let direct = ConnectPlan::of(&config).target(Some(&endpoint()), Some(&password));
        let direct = direct.expect("a direct plan has a target");
        assert_eq!(direct.tunnel(), None);
        assert!(direct.as_str().contains("generated"));
        config.ssh = Some(bastion());
        let tunnelled = ConnectPlan::of(&config).target(Some(&endpoint()), None);
        let expected = TunnelEnd {
            socket: endpoint().socket_path,
            host: "db.internal".into(),
        };
        assert_eq!(tunnelled.expect("an endpoint gives a target").tunnel(), Some(&expected));
    }
}
