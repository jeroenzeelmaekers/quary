//! Where a workspace's data comes from: a driver and the way its sessions reach the database,
//! straight to a target or through the connection's SSH tunnel.

use std::sync::Arc;

use quary_core::connection::{
    ConnectPlan, ConnectionConfig, ConnectionDraft, ConnectionId, DriverKind, Environment, Password,
    environment_after_edit, format_connection_url, parse_connection_url,
};
use quary_core::diagnostics::Redactor;
use quary_core::driver::{ConnectionTarget, Driver, Session};
use quary_core::error::DbError;
use quary_core::ssh::{SharedTunnel, TunnelOptions};

use crate::demo::DemoDriver;
use crate::unsaved::Unsaved;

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
    /// What to save it from, while a URL is all there is of it.
    pub unsaved: Option<Unsaved>,
    /// Why the saved password could not be read, when that is why there is none.
    password_unread: Option<String>,
}

#[derive(Clone)]
enum Route {
    Direct(ConnectionTarget),
    Tunnel(Arc<Tunnelled>),
    /// Nowhere, and why.
    Refused(String),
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
            saved: None,
            name: name.to_owned(),
            colour: None,
            environment: None,
            server: None,
            database: None,
            unsaved: None,
            password_unread: None,
        }
    }

    /// The server a URL from outside the app names, as a temporary connection that can be saved.
    /// A `key=value` connection string opens as it is but can't be saved, and neither can a URL
    /// with an option that could send the connection elsewhere than its fields say. The error says
    /// what is wrong, also with an option the driver doesn't know, without repeating the URL.
    pub fn from_url(url: &Password) -> Result<Source, String> {
        let text = url.expose().trim();
        let sends_elsewhere = |url: &str| {
            parse_connection_url(url).is_ok_and(|parsed| {
                parsed.config.driver == DriverKind::Postgres && parsed.config.overriding_option().is_some()
            })
        };
        let check = || quary_pg::check(&ConnectionTarget::new(text)).map_err(|err| err.message);
        if (!text.contains("://") && text.contains('=')) || sends_elsewhere(text) {
            check()?;
            return Ok(Source::postgres(text.to_owned()));
        }
        let mut draft = ConnectionDraft::new(DriverKind::Postgres);
        let password = draft.apply_url(text).map_err(|err| err.message)?;
        if draft.driver != DriverKind::Postgres {
            return Err(format!("Quary cannot open {} databases yet", draft.driver.label()));
        }
        check()?;
        let mut source = Source::postgres(text.to_owned());
        source.unsaved = Some(Unsaved {
            draft,
            password,
            dismissed: false,
        });
        Ok(source)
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
            ConnectPlan::Refused { option } => Route::Refused(format!(
                "Quary did not connect: this connection has the option {option}, which could send it elsewhere \
                 than its fields say. Edit the connection and remove the option from its URL."
            )),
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
            unsaved: None,
            password_unread: None,
        })
    }

    /// Marks this as the saved connection it was opened from says after an edit from `before` to
    /// `after`; another connection changes nothing. The name and colour are taken over while the
    /// connection still reaches what was opened, and [`environment_after_edit`] decides on the
    /// environment. Where the sessions connect never changes, a reconnect included: only
    /// Edit Connection in a window that is not connected gives it another source.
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

    /// Makes this the saved connection `config`, which goes where this does.
    pub fn become_saved(&mut self, config: &ConnectionConfig) {
        self.unsaved = None;
        self.saved = Some(config.clone());
        self.name = config.name.clone();
        self.colour = config.colour.clone();
        self.environment = Some(config.environment);
    }

    /// The same source, which connects without its saved password because reading it failed for
    /// `reason`.
    pub fn with_unread_password(self, reason: String) -> Source {
        Source {
            password_unread: Some(reason),
            ..self
        }
    }

    /// Whether Quary has a driver for a saved connection's database.
    pub fn supports(config: &ConnectionConfig) -> bool {
        driver_for(config.driver).is_some()
    }

    /// [`Source::connect_noting`] with nothing to call.
    pub fn connect(&self) -> Result<Box<dyn Session>, DbError> {
        self.connect_noting(&|| {})
    }

    /// Opens a session, through the tunnel when there is one, opening or restarting it first and
    /// calling `tunnel_open` once it is. Blocks: call it off the UI thread.
    pub fn connect_noting(&self, tunnel_open: &dyn Fn()) -> Result<Box<dyn Session>, DbError> {
        let session = match &self.route {
            Route::Direct(target) => self.driver.connect(target),
            Route::Tunnel(tunnelled) => tunnelled
                .tunnel
                .connect(|endpoint| {
                    tunnel_open();
                    let config = tunnelled
                        .plan
                        .through(Some(endpoint))
                        .ok_or_else(|| DbError::new("the SSH tunnel has no socket to connect to"))?;
                    let target = ConnectionTarget::new(format_connection_url(&config, tunnelled.password.as_ref()));
                    self.driver.connect(&target)
                })
                .map_err(|err| DbError::new(err.to_string()))?,
            Route::Refused(why) => Err(DbError::new(why.clone())),
        };
        session.map_err(|err| self.explained(err))
    }

    /// Says why no password was sent, when the server asked for one.
    fn explained(&self, err: DbError) -> DbError {
        if !err.is_password_not_sent() {
            return err;
        }
        let why = match &self.password_unread {
            Some(reason) => format!(
                "the saved one could not be read from the Keychain ({})",
                reason.trim_end_matches('.')
            ),
            None => "this connection has none".to_owned(),
        };
        DbError {
            message: format!("{err}: {why}."),
            ..err
        }
    }

    pub fn has_tunnel(&self) -> bool {
        matches!(self.route, Route::Tunnel(_))
    }

    /// The saved connection it was opened from.
    pub fn saved_id(&self) -> Option<&ConnectionId> {
        self.saved.as_ref().map(|config| &config.id)
    }

    /// The saved connection as it was when this was opened from it.
    pub fn saved_config(&self) -> Option<&ConnectionConfig> {
        self.saved.as_ref()
    }

    /// Whether `other` goes through this source's own tunnel, or neither has one.
    pub fn shares_tunnel(&self, other: &Source) -> bool {
        match (&self.route, &other.route) {
            (Route::Tunnel(own), Route::Tunnel(other)) => Arc::ptr_eq(own, other),
            (own, other) => !matches!(own, Route::Tunnel(_)) && !matches!(other, Route::Tunnel(_)),
        }
    }

    /// The same source with a tunnel not opened yet, for after [`Source::close`].
    pub fn renewed(&self) -> Source {
        let route = match &self.route {
            Route::Direct(target) => Route::Direct(target.clone()),
            Route::Refused(why) => Route::Refused(why.clone()),
            Route::Tunnel(tunnelled) => Route::Tunnel(Arc::new(Tunnelled {
                tunnel: tunnelled.tunnel.renewed(),
                plan: tunnelled.plan.clone(),
                password: tunnelled.password.clone(),
            })),
        };
        Source { route, ..self.clone() }
    }

    /// What takes this source's password, and any other credential, out of a message about it.
    pub fn redactor(&self) -> Redactor {
        match &self.route {
            Route::Direct(target) => Redactor::for_target(target.as_str()),
            Route::Tunnel(tunnelled) => match &tunnelled.password {
                Some(password) => Redactor::default().password(password),
                None => Redactor::default(),
            },
            Route::Refused(_) => Redactor::default(),
        }
    }

    /// Why the saved password could not be read.
    pub fn password_unread(&self) -> Option<&str> {
        self.password_unread.as_deref()
    }

    /// The target a direct source connects to; `None` behind a tunnel.
    #[cfg(test)]
    pub fn target(&self) -> Option<&ConnectionTarget> {
        match &self.route {
            Route::Direct(target) => Some(target),
            Route::Tunnel(_) | Route::Refused(_) => None,
        }
    }

    /// The process id of the tunnel's ssh while it runs.
    #[cfg(test)]
    pub fn tunnel_pid(&self) -> Option<u32> {
        match &self.route {
            Route::Direct(_) | Route::Refused(_) => None,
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
