//! Where a workspace's data comes from: a driver and the way its sessions reach the database,
//! straight to a target or through the connection's SSH tunnel.

use std::sync::Arc;

use quary_core::connection::{
    ConnectPlan, ConnectionConfig, ConnectionId, DriverKind, Password, format_connection_url, parse_connection_url,
};
use quary_core::diagnostics::Redactor;
use quary_core::driver::{ConnectionTarget, Driver, Session};
use quary_core::error::DbError;
use quary_core::ssh::{SharedTunnel, TunnelOptions};

use crate::demo::DemoDriver;

#[derive(Clone)]
pub struct Source {
    pub driver: Arc<dyn Driver>,
    route: Route,
    /// What the window showing it is called.
    pub name: String,
    /// The saved connection it came from, if it came from one.
    pub connection: Option<ConnectionId>,
    /// The database it asks for, known before the server says which it is.
    pub database: Option<String>,
}

#[derive(Clone)]
enum Route {
    Direct(ConnectionTarget),
    Tunnel(Arc<Tunnelled>),
}

/// A saved connection behind its tunnel, shared by every session of the workspace.
struct Tunnelled {
    tunnel: SharedTunnel,
    plan: ConnectPlan,
    password: Option<Password>,
}

/// The driver for each kind of database Quary can connect to.
fn drivers() -> [Arc<dyn Driver>; 1] {
    [Arc::new(quary_pg::PgDriver)]
}

fn driver_for(kind: DriverKind) -> Option<Arc<dyn Driver>> {
    drivers().into_iter().find(|driver| driver.kind() == kind)
}

/// Why connections of `kind` cannot open; `None` when Quary has a driver for them.
pub fn no_driver(kind: DriverKind) -> Option<String> {
    match driver_for(kind) {
        Some(_) => None,
        None => Some(format!("Quary cannot connect to {} databases yet.", kind.label())),
    }
}

impl Source {
    pub fn demo() -> Source {
        Source::direct(Arc::new(DemoDriver), ConnectionTarget::default(), "Demo")
    }

    pub fn direct(driver: Arc<dyn Driver>, target: ConnectionTarget, name: &str) -> Source {
        Source {
            driver,
            route: Route::Direct(target),
            name: name.to_owned(),
            connection: None,
            database: None,
        }
    }

    /// The server at `url`, named after its database, else its host.
    pub fn postgres(url: String) -> Source {
        let config = parse_connection_url(&url).ok().map(|parsed| parsed.config);
        let database = config.as_ref().and_then(asked_database);
        let name = config
            .and_then(|config| config.database.or(Some(config.host)))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Postgres".to_owned());
        Source {
            database,
            ..Source::direct(Arc::new(quary_pg::PgDriver), ConnectionTarget::new(url), &name)
        }
    }

    /// A saved connection with the password read from the Keychain, if it has one; `None` for a
    /// database Quary has no driver for. One with SSH connects only through its tunnel, which
    /// the first session to connect opens.
    pub fn saved(config: &ConnectionConfig, password: Option<&Password>) -> Option<Source> {
        Source::saved_with(config, password, TunnelOptions::default())
    }

    /// [`Source::saved`] with the tunnel run as `options` say.
    pub fn saved_with(
        config: &ConnectionConfig,
        password: Option<&Password>,
        options: TunnelOptions,
    ) -> Option<Source> {
        let driver = driver_for(config.driver)?;
        let plan = ConnectPlan::of(config);
        let route = match &plan {
            ConnectPlan::Direct(config) => {
                Route::Direct(ConnectionTarget::new(format_connection_url(config, password)))
            }
            ConnectPlan::Tunnel {
                ssh,
                remote_host,
                remote_port,
                ..
            } => Route::Tunnel(Arc::new(Tunnelled {
                tunnel: SharedTunnel::new(ssh.clone(), remote_host.clone(), *remote_port, options),
                plan: plan.clone(),
                password: password.cloned(),
            })),
        };
        Some(Source {
            driver,
            route,
            name: config.name.clone(),
            connection: Some(config.id.clone()),
            database: asked_database(config),
        })
    }

    /// Whether Quary has a driver for a saved connection's database.
    pub fn supports(config: &ConnectionConfig) -> bool {
        driver_for(config.driver).is_some()
    }

    /// Opens a session, through the tunnel when there is one, opening or restarting it first.
    /// Blocks: call it off the UI thread.
    pub fn connect(&self) -> Result<Box<dyn Session>, DbError> {
        match &self.route {
            Route::Direct(target) => self.driver.connect(target),
            Route::Tunnel(tunnelled) => tunnelled
                .tunnel
                .connect(|endpoint| {
                    let config = tunnelled
                        .plan
                        .through(Some(endpoint))
                        .ok_or_else(|| DbError::new("the SSH tunnel has no socket to connect to"))?;
                    let target = ConnectionTarget::new(format_connection_url(&config, tunnelled.password.as_ref()));
                    self.driver.connect(&target)
                })
                .map_err(|err| DbError::new(err.to_string()))?,
        }
    }

    /// What takes this source's password, and any other credential, out of a message about it.
    pub fn redactor(&self) -> Redactor {
        match &self.route {
            Route::Direct(target) => Redactor::for_target(target.as_str()),
            Route::Tunnel(tunnelled) => match &tunnelled.password {
                Some(password) => Redactor::default().password(password),
                None => Redactor::default(),
            },
        }
    }

    /// The target a direct source connects to; `None` behind a tunnel.
    #[cfg(test)]
    pub fn target(&self) -> Option<&ConnectionTarget> {
        match &self.route {
            Route::Direct(target) => Some(target),
            Route::Tunnel(_) => None,
        }
    }

    /// The process id of the tunnel's ssh while it runs.
    #[cfg(test)]
    pub fn tunnel_pid(&self) -> Option<u32> {
        match &self.route {
            Route::Direct(_) => None,
            Route::Tunnel(tunnelled) => tunnelled.tunnel.pid(),
        }
    }

    /// Stops the tunnel, if there is one, for good: its workspace closed.
    pub fn close(&self) {
        if let Route::Tunnel(tunnelled) = &self.route {
            tunnelled.tunnel.close();
        }
    }
}

/// The database Postgres opens for `config`: without one it is named after the user.
fn asked_database(config: &ConnectionConfig) -> Option<String> {
    let named = config.database.clone().filter(|name| !name.is_empty());
    named.or_else(|| config.user.clone()).filter(|name| !name.is_empty())
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
