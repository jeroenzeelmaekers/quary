//! Where a workspace's data comes from: a driver and the way its sessions reach the database,
//! straight to a target or through the connection's SSH tunnel.

use std::path::Path;
use std::sync::Arc;

use quary_core::connection::{
    ConnectPlan, ConnectionConfig, ConnectionDraft, ConnectionId, DriverKind, Environment, Password,
    environment_after_edit, format_connection_url, parse_connection_url,
};
use quary_core::diagnostics::Redactor;
use quary_core::driver::{ConnectionTarget, Driver, Session};
use quary_core::error::DbError;
use quary_core::ssh::{SharedTunnel, TunnelOptions};
use quary_mysql::MySqlDriver;

use crate::demo::DemoDriver;
use crate::duckdb;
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
fn drivers() -> Vec<Arc<dyn Driver>> {
    let postgres: Arc<dyn Driver> = Arc::new(quary_pg::PgDriver);
    let shipped = vec![
        postgres,
        Arc::new(MySqlDriver::MySql),
        Arc::new(MySqlDriver::MariaDb),
        sqlite_driver(),
    ];
    shipped.into_iter().chain(duckdb::driver()).collect()
}

/// The URL or path `text`, with a path that names no folder of its own counted from `folder`.
pub fn from_folder(text: &str, folder: &Path) -> String {
    let mut draft = ConnectionDraft::new(DriverKind::Sqlite);
    if !names_a_file(text) || draft.apply_url(text).is_err() || draft.database.starts_with([':', '~', '/']) {
        return text.to_owned();
    }
    let whole = std::path::absolute(folder.join(&draft.database));
    match whole.ok().and_then(|path| path.into_os_string().into_string().ok()) {
        Some(whole) => {
            draft.database = whole;
            draft.url()
        }
        None => text.to_owned(),
    }
}

fn sqlite_driver() -> Arc<dyn Driver> {
    Arc::new(quary_sqlite::SqliteDriver)
}

/// Whether `text` names a database in a file: a `sqlite:` or `duckdb:` URL, a path, or a file with a
/// name one has. A Postgres connection string can end in such a name too, and is told by its `=`.
fn names_a_file(text: &str) -> bool {
    let is_url = ["sqlite:", "duckdb:"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    is_url
        || text.starts_with(['/', '~', '.'])
        || (!text.contains('=')
            && parse_connection_url(text).is_ok_and(|parsed| parsed.config.driver.form().database.is_file()))
}

/// The kinds a new connection can have. One for DuckDB is only offered by a build that has it; the
/// connection that is being edited keeps its kind.
pub fn offered(current: DriverKind) -> impl Iterator<Item = DriverKind> {
    DriverKind::SAVEABLE
        .into_iter()
        .filter(move |kind| *kind != DriverKind::DuckDb || *kind == current || driver_for(*kind).is_some())
}

fn driver_for(kind: DriverKind) -> Option<Arc<dyn Driver>> {
    drivers().into_iter().find(|driver| driver.kind() == kind)
}

/// Why connections of `kind` cannot open; `None` when Quary has a driver for them.
pub fn no_driver(kind: DriverKind) -> Option<String> {
    match driver_for(kind) {
        Some(_) => None,
        None if kind == DriverKind::DuckDb => Some(duckdb::LEFT_OUT.to_owned()),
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

    /// The server or file a URL from outside the app names, as a temporary connection that can be saved.
    /// A `key=value` connection string opens as it is but can't be saved, and neither can a URL
    /// with an option that could send the connection elsewhere than its fields say. The error says
    /// what is wrong, also with an option the driver doesn't know, without repeating the URL.
    pub fn from_url(url: &Password) -> Result<Source, String> {
        let text = url.expose().trim();
        if names_a_file(text) {
            return Source::in_file(text);
        }
        let sends_elsewhere = |url: &str| {
            parse_connection_url(url).is_ok_and(|parsed| {
                parsed.config.driver == DriverKind::Postgres && parsed.config.overriding_option().is_some()
            })
        };
        let target = ConnectionTarget::new(text);
        if (!text.contains("://") && text.contains('=')) || sends_elsewhere(text) {
            quary_pg::check(&target).map_err(|err| err.message)?;
            return Ok(Source::postgres(text.to_owned()));
        }
        let mut draft = ConnectionDraft::new(DriverKind::Postgres);
        let password = draft.apply_url(text).map_err(|err| err.message)?;
        let Some(driver) = driver_for(draft.driver) else {
            return Err(format!("Quary cannot open {} databases yet", draft.driver.label()));
        };
        let checked = match draft.driver {
            DriverKind::MySql | DriverKind::MariaDb => quary_mysql::check(&target),
            _ => quary_pg::check(&target),
        };
        checked.map_err(|err| err.message)?;
        let mut source = Source::server(driver, text.to_owned());
        source.unsaved = Some(Unsaved {
            draft,
            password,
            dismissed: false,
        });
        Ok(source)
    }

    /// The database in the file at `path`, as a temporary connection that can be saved.
    pub fn file(path: &Path) -> Result<Source, String> {
        let text = path
            .to_str()
            .ok_or("its path is not UTF-8 text; rename the file or its folder")?;
        let mut config = ConnectionConfig::new(String::new(), DriverKind::of_file(text));
        config.database = Some(text.to_owned());
        Source::in_file(&format_connection_url(&config, None))
    }

    /// The database a `sqlite:` or `duckdb:` URL or a path names. A path from the current folder is made
    /// whole, since it would name another file once it is saved and Quary starts elsewhere.
    fn in_file(text: &str) -> Result<Source, String> {
        let mut draft = ConnectionDraft::new(DriverKind::Sqlite);
        draft.apply_url(text).map_err(|err| err.message)?;
        if let Some(reason) = no_driver(draft.driver) {
            return Err(reason);
        }
        if !draft.database.starts_with([':', '~']) {
            let whole = std::path::absolute(&draft.database).map_err(|err| err.to_string())?;
            draft.database = whole
                .into_os_string()
                .into_string()
                .map_err(|_| "the current folder's path is not UTF-8 text")?;
        }
        let target = ConnectionTarget::new(draft.url());
        let (checked, driver) = match duckdb::driver().filter(|_| draft.driver == DriverKind::DuckDb) {
            Some(driver) => (duckdb::check(&target), driver),
            None => (quary_sqlite::check(&target), sqlite_driver()),
        };
        checked.map_err(|err| err.message)?;
        let mut source = Source::direct(driver, target, &draft.name);
        source.unsaved = Some(Unsaved {
            draft,
            password: None,
            dismissed: false,
        });
        Ok(source)
    }

    /// The Postgres server at `url`.
    pub fn postgres(url: String) -> Source {
        Source::server(Arc::new(quary_pg::PgDriver), url)
    }

    /// The server at `url`, named after its database, else its host, else what kind it is.
    fn server(driver: Arc<dyn Driver>, url: String) -> Source {
        let config = parse_connection_url(&url).ok().map(|parsed| parsed.config);
        let server = config.as_ref().and_then(ConnectionConfig::server);
        let database = config.as_ref().and_then(|config| config.database.clone());
        let name = config
            .and_then(|config| config.database.or(Some(config.host)))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| driver.kind().label().to_owned());
        Source {
            server,
            database,
            ..Source::direct(driver, ConnectionTarget::new(url), &name)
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

    /// Whether this is connected to the server and database of `draft`, the same way and as the same
    /// user, whatever is saved since. `false` for the demo and what is no plain URL.
    pub fn goes_where(&self, draft: &ConnectionDraft) -> bool {
        match (&self.saved, &self.unsaved) {
            (Some(opened), _) => ConnectionDraft::from_config(opened).goes_where(draft),
            (None, Some(unsaved)) => unsaved.draft.goes_where(draft),
            (None, None) => false,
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
                    let target = tunnelled
                        .plan
                        .target(Some(endpoint), tunnelled.password.as_ref())
                        .ok_or_else(|| DbError::new("the SSH tunnel has no socket to connect to"))?;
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
