//! Where a workspace's data comes from: a driver and the way its sessions reach the database,
//! straight to a target or through the connection's SSH tunnel.

use std::sync::Arc;

use quary_core::connection::{
    ConnectPlan, ConnectionConfig, DriverKind, Environment, Password, environment_after_edit, format_connection_url,
    parse_connection_url,
};
use quary_core::driver::{ConnectionTarget, Driver, Session};
use quary_core::error::DbError;
use quary_core::ssh::{SharedTunnel, TunnelOptions};

use crate::demo::DemoDriver;

/// Its name, colour and environment are the one place to read what marks a window's connection:
/// [`Source::follow`] keeps them in step with the saved connection.
#[derive(Clone)]
pub struct Source {
    pub driver: Arc<dyn Driver>,
    route: Route,
    /// The saved connection as it was opened; `None` for the demo and a bare URL.
    saved: Option<ConnectionConfig>,
    /// What the window showing it is called.
    pub name: String,
    /// The connection's own colour, as `#rrggbb`.
    pub colour: Option<String>,
    /// What the connection points at; `None` when nobody said, as for a bare URL.
    pub environment: Option<Environment>,
    /// The server the sessions connect to, as the user reads it; `None` for the demo.
    pub server: Option<String>,
    /// The database asked for, until the server says which one it is.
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

impl Source {
    pub fn demo() -> Source {
        Source::direct(Arc::new(DemoDriver), ConnectionTarget::default(), "Demo")
    }

    pub fn direct(driver: Arc<dyn Driver>, target: ConnectionTarget, name: &str) -> Source {
        Source {
            driver,
            route: Route::Direct(target),
            saved: None,
            name: name.to_owned(),
            colour: None,
            environment: None,
            server: None,
            database: None,
        }
    }

    /// The server at `url`, named after its database, else its host.
    pub fn postgres(url: String) -> Source {
        let config = parse_connection_url(&url).ok().map(|parsed| parsed.config);
        let server = config.as_ref().and_then(ConnectionConfig::server);
        let database = config.as_ref().and_then(|config| config.database.clone());
        let name = config
            .and_then(|config| config.database.or(Some(config.host)))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Postgres".to_owned());
        Source {
            server,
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
        if !Source::supports(config) {
            return None;
        }
        let driver: Arc<dyn Driver> = Arc::new(quary_pg::PgDriver);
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
            saved: Some(config.clone()),
            name: config.name.clone(),
            colour: config.colour.clone(),
            environment: Some(config.environment),
            server: config.server(),
            database: config.database.clone(),
        })
    }

    /// Marks this as the saved connection it was opened from says after an edit from `before` to
    /// `after`; another connection changes nothing. The name and colour are taken over while the
    /// connection still reaches what was opened, and [`environment_after_edit`] decides on the
    /// environment. Where the sessions connect never changes, a reconnect included.
    pub fn follow(&mut self, before: &ConnectionConfig, after: &ConnectionConfig) {
        let Some(opened) = self.saved.as_ref().filter(|opened| opened.id == after.id) else {
            return;
        };
        if opened.same_destination(after) {
            self.name = after.name.clone();
            self.colour = after.colour.clone();
        }
        self.environment = environment_after_edit(self.environment, opened, before, after);
    }

    /// Whether Quary has a driver for a saved connection's database.
    pub fn supports(config: &ConnectionConfig) -> bool {
        config.driver == DriverKind::Postgres
    }

    /// Opens a session, through the tunnel when there is one, opening or restarting it first.
    /// Blocks: call it off the UI thread.
    pub fn connect(&self) -> Result<Box<dyn Session>, DbError> {
        match &self.route {
            Route::Direct(target) => self.driver.connect(target),
            Route::Tunnel(tunnelled) => {
                let endpoint = tunnelled
                    .tunnel
                    .endpoint()
                    .map_err(|err| DbError::new(err.to_string()))?;
                let config = tunnelled
                    .plan
                    .through(Some(&endpoint))
                    .ok_or_else(|| DbError::new("the SSH tunnel has no socket to connect to"))?;
                let target = ConnectionTarget::new(format_connection_url(&config, tunnelled.password.as_ref()));
                self.driver.connect(&target)
            }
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

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
