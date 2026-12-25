//! One open connection: its status, the objects it lists, its sidebar and its tabs.

mod asking;
mod catalog;
mod commands;
mod commits;
mod confirm;
mod connection;
mod pill;
pub mod scenes;
mod strip;
mod structure;
mod tab;
mod table;
mod tabs;
mod view;

#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
pub mod disconnect_tests;
#[cfg(test)]
mod rune_exit_tests;

use std::sync::Arc;

use quary_core::capabilities::Capabilities;
use quary_core::changes::CommitError;
use quary_core::connection::Environment;
use quary_core::dialect::Dialect;
use quary_core::driver::{OnDisconnected, ServerInfo};
use quary_core::history::Entry;
use quary_core::object::DbObject;
use quary_core::schema::SchemaCache;
use quary_core::split::RunScope;
use rune::{AppHandle, LiveRegion, Tx};
use rune_kit::shell::TabDragState;

use crate::diagnostics;
use crate::history::{Journal, Panel};
use crate::prefs::Prefs;
use crate::query_tab::QueryTab;
use crate::row_detail::RowDetail;
use crate::session::{Farewell, Farewells, Report, Sessions, TabJob};
use crate::sidebar::Sidebar;
use crate::source::Source;
use crate::sql_file::SqlFile;
use crate::state::AppState;
use crate::table_tab::TableTab;

use asking::Asking;

pub use commands::COMMANDS;
pub use commits::Commits;
pub use confirm::{Question, Risk, ask_to_quit, settle};
pub use connection::{
    Again, COMMANDS as CONNECTION_COMMANDS, Conn, announce_return, connection_key, missing, scenes as connection_scenes,
};
pub use tab::{Tab, TabAt, TabId, TabKind};
pub use tabs::Closing;
pub use view::view;

/// Names a workspace for as long as the app runs: never given to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceId(pub u64);

/// A connection, the database it opened and how the user marked it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub connection: String,
    /// As the server reports it, or what the connection asks for before that.
    pub database: Option<String>,
    /// `None` for a connection that is not saved.
    pub environment: Option<Environment>,
}

/// What became of a commit that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requested {
    /// The server has it, and the tab hears how it ends.
    Sent,
    /// The user is asked first, so nothing has been sent.
    #[expect(
        dead_code,
        reason = "the confirmation of commits by safe mode is the first to use it"
    )]
    Asks,
}

pub struct Workspace {
    pub id: WorkspaceId,
    /// `None` in tests, where nothing runs off the UI thread.
    handle: Option<AppHandle<AppState>>,
    pub source: Source,
    sessions: Sessions,
    /// Closes the source's tunnel with the window, or once every request to end a connection went
    /// through it.
    tunnel: Arc<Tunnel>,
    /// Counts its requests to end connections, which quitting waits for.
    pub farewells: Farewells,
    pub conn: Conn,
    /// What the metadata session reported of the server, once it has.
    server: Option<ServerInfo>,
    /// Whether the connection pill's popover is open.
    pub info_open: bool,
    /// The note about the server the user put away, which stays away until there is another one.
    dismissed_note: Option<&'static str>,
    pub tables: Vec<DbObject>,
    /// What the database's catalog holds, as far as the sidebar has read it.
    pub catalog: SchemaCache,
    pub sidebar: Sidebar,
    pub history: Panel,
    pub row_detail: RowDetail,
    pub tabs: Vec<Tab>,
    pub active_tab: Option<TabId>,
    /// Counts tabs ever opened, so an id is never used twice.
    next_tab: u64,
    /// What the window asks the user to confirm before it is done, and the commits it waits for.
    pub confirm: Option<Asking>,
    /// The tabs closed most recently, the last closed last, for reopening.
    closed: Vec<tabs::Closed>,
    pub tab_drag: TabDragState,
    /// The SQL file picked, running or just run.
    pub sql_file: SqlFile,
    /// The app's settings; the defaults until the app hands them over.
    pub prefs: Prefs,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.end_runs();
    }
}

/// Stops the connection's SSH tunnel once nothing holds this, rather than when the last session
/// lets go of it.
pub struct Tunnel(Source);

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Workspace {
    /// A workspace with one empty query tab, not yet connected.
    pub fn new(id: WorkspaceId, source: Source, handle: Option<AppHandle<AppState>>) -> Workspace {
        let sessions = Sessions::new(source.clone(), handle.clone(), id);
        let conn = Conn::starting(source.has_tunnel());
        let mut workspace = Workspace {
            id,
            handle,
            tunnel: Arc::new(Tunnel(source.clone())),
            farewells: Farewells::default(),
            source,
            sessions,
            conn,
            server: None,
            info_open: false,
            dismissed_note: None,
            tables: Vec::new(),
            catalog: SchemaCache::default(),
            sidebar: Sidebar::default(),
            history: Panel::new(Journal::in_memory()),
            row_detail: RowDetail::default(),
            tabs: Vec::new(),
            active_tab: None,
            next_tab: 0,
            confirm: None,
            closed: Vec::new(),
            tab_drag: TabDragState::new(),
            sql_file: SqlFile::default(),
            prefs: Prefs::memory(),
        };
        workspace.open_query_tab();
        workspace
    }

    /// The database the server says this is, else the one the connection asks for.
    pub fn database(&self) -> Option<&str> {
        let reported = self.server.as_ref().map(|server| server.database.as_str());
        reported
            .or(self.source.database.as_deref())
            .filter(|database| !database.is_empty())
    }

    /// The window's title: the connection and its database.
    pub fn title(&self) -> String {
        match self.database() {
            Some(database) => format!("{} — {database}", self.source.name),
            None => self.source.name.clone(),
        }
    }

    /// Whether a dialog or a menu is open over the workspace.
    pub fn has_overlay(&self) -> bool {
        self.confirm.is_some()
            || self.sql_file.is_shown
            || self.history.is_clearing()
            || self.sidebar.menu.is_some()
            || self
                .active_table()
                .is_some_and(|table| table.page_sizes.is_open() || table.has_sheet())
            || crate::grid::has_menu(self)
    }

    /// What the window works on, to name it where something is about to change it.
    pub fn place(&self) -> Place {
        Place {
            connection: self.source.name.clone(),
            database: self.database().map(str::to_owned),
            environment: self.source.environment,
        }
    }

    /// The app a worker thread reports to, if one runs.
    pub fn app_handle(&self) -> Option<AppHandle<AppState>> {
        self.handle.clone()
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tab(self.active_tab?)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tab_mut(self.active_tab?)
    }

    pub fn active_query(&self) -> Option<&QueryTab> {
        self.active()?.as_query()
    }

    pub fn active_query_mut(&mut self) -> Option<&mut QueryTab> {
        self.active_mut()?.as_query_mut()
    }

    /// Takes what a session sent back.
    pub fn receive(&mut self, report: Report) {
        match report {
            Report::Health { generation, health } if generation == self.sessions.generation() => self.health(health),
            Report::Opened { generation, result } if generation == self.sessions.generation() => self.opened(result),
            Report::TunnelOpened { generation } if generation == self.sessions.generation() => self.tunnel_opened(),
            Report::Described { generation, answer } if generation == self.sessions.generation() => {
                self.described(answer)
            }
            Report::Health { .. } | Report::TunnelOpened { .. } | Report::Opened { .. } | Report::Described { .. } => {}
            Report::Committed { tab, job, result } => {
                if let Some(query) = self.tab_mut(tab).and_then(Tab::as_query_mut) {
                    query.committed(job, result);
                }
                self.drop_moot_question();
            }
            Report::Applied { tab, job, result } => {
                self.applied(tab, job, result);
                self.drop_moot_question();
            }
            Report::Compared { tab, job, result } => {
                if let Some(table) = self.tab_mut(tab).and_then(Tab::as_table_mut) {
                    let jobs = table.compared(tab, job, result);
                    self.submit(tab, jobs);
                }
                self.drop_moot_question();
            }
            Report::Looked { tab, job, result } => {
                if let Some(table) = self.tab_mut(tab).and_then(Tab::as_table_mut) {
                    table.looked(job, result);
                }
            }
            Report::Disconnected { tab, asked, what } => {
                let query = self.tab_mut(tab).and_then(Tab::as_query_mut);
                if !query.is_some_and(|query| query.disconnected(asked, what)) {
                    diagnostics::disconnected(what);
                }
            }
            Report::Run { tab, job, update } => match self.tab_mut(tab).map(|t| &mut t.kind) {
                Some(TabKind::Query(query)) => {
                    query.apply(job, update);
                    self.record_runs(tab);
                    self.drop_moot_question();
                }
                Some(TabKind::Table(table)) => {
                    let jobs = table.apply(tab, job, update);
                    self.submit(tab, jobs);
                }
                None => {}
            },
            Report::TransactionLost { tab, may_be_saved } => {
                if let Some(query) = self.tab_mut(tab).and_then(Tab::as_query_mut) {
                    query.lose_transaction(may_be_saved);
                }
            }
            Report::Structure { tab, job, result } => {
                if let Some(table) = self.tab_mut(tab).and_then(Tab::as_table_mut) {
                    let jobs = table.described(tab, job, result);
                    self.submit(tab, jobs);
                }
            }
            Report::Details { tab, job, result } => {
                if let Some(table) = self.tab_mut(tab).and_then(Tab::as_table_mut) {
                    table.detailed(job, result);
                }
            }
        }
    }

    fn drain(&mut self) {
        loop {
            let reports = self.sessions.drain();
            if reports.is_empty() {
                return;
            }
            for report in reports {
                self.receive(report);
            }
        }
    }

    /// Opens the table at `index` of the object list, as the sidebar opens an object.
    #[cfg(test)]
    pub fn open_table(&mut self, index: usize) {
        if let Some(table) = self.tables.get(index) {
            let (kind, object) = (table.kind, table.object.clone());
            self.open_object(kind, &object);
        }
    }

    /// Runs what `scope` takes from the SQL of the tab `id` on the tab's own session, replacing
    /// whatever its grid shows.
    pub fn run(&mut self, id: TabId, scope: RunScope) {
        let flavor = self.dialect().flavor();
        let row_cap = self.prefs.get().query_row_cap as usize;
        let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut) else {
            return;
        };
        query.row_cap = row_cap;
        let Some(job) = query.start(id, scope, flavor) else {
            return;
        };
        if let Err(err) = self.sessions.run(job)
            && let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut)
        {
            query.worker_failed(err);
        }
        self.record_runs(id);
        self.drain();
    }

    pub fn run_active(&mut self, scope: RunScope) {
        if let Some(id) = self.active_tab {
            self.run(id, scope);
        }
    }

    /// What the connected database supports. Everything in the window asks here rather than the
    /// driver, so that what a session learns of its server can narrow the driver's answer.
    pub fn capabilities(&self) -> Capabilities {
        let driver = &*self.source.driver;
        self.server
            .as_ref()
            .map_or_else(|| driver.capabilities(), |server| server.capabilities(driver))
    }

    /// How the connected server spells SQL.
    pub fn dialect(&self) -> &'static dyn Dialect {
        let driver = &*self.source.driver;
        self.server
            .as_ref()
            .map_or_else(|| driver.dialect(), |server| server.dialect(driver))
    }

    /// What does not work on this connection, until the user puts it away.
    pub fn server_note(&self) -> Option<&'static str> {
        let note = self.server.as_ref()?.note()?;
        (self.dismissed_note != Some(note)).then_some(note)
    }

    /// Puts the note about the server away, also for when the window connects again.
    pub fn dismiss_note(&mut self) {
        self.dismissed_note = self.server_note().or(self.dismissed_note);
    }

    /// Why a run cannot be stopped, for a database that cannot interrupt one.
    pub fn cannot_stop(&self) -> Option<String> {
        let label = self.source.driver.kind().label();
        (!self.capabilities().cancel).then(|| format!("{label} cannot stop a query that is running."))
    }

    /// Stops the active tab's run in flight, if any. When the server has not answered the last
    /// stop, or a commit, only dropping the connection is left, which asks first.
    pub fn cancel_active(&mut self) {
        let Some(id) = self.active_tab else { return };
        let Some(query) = self.active_query_mut() else { return };
        let is_unanswered = query.is_stopping() || query.is_committing();
        query.cancel();
        self.record_runs(id);
        if is_unanswered && self.confirm.is_none() {
            self.ask(Question::Disconnect(id));
        }
    }

    /// Stops the commit of the table tab `id`, or its comparison. When the server has not answered the
    /// last stop, only dropping the connection is left, which asks first.
    pub fn stop_commit(&mut self, id: TabId) {
        let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) else {
            return;
        };
        let is_unanswered = table.is_stopping_commit();
        table.stop_commit();
        if is_unanswered && self.confirm.is_none() {
            self.ask(Question::Disconnect(id));
        }
    }

    /// Commits what the tab `id` holds: the edits staged in a table, or the transaction a query left
    /// open. Every commit starts here, and the tab says how it ended. The error says why nothing was
    /// sent.
    pub fn request_commit(&mut self, id: TabId) -> Result<Requested, String> {
        let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) else {
            self.commit_transaction(id);
            return Ok(Requested::Sent);
        };
        let jobs = table.start_commit(id)?;
        self.submit(id, jobs);
        self.drain();
        Ok(Requested::Sent)
    }

    /// Hears how a commit of staged edits ended.
    fn applied(&mut self, id: TabId, job: u64, result: Result<(), CommitError>) {
        if let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) {
            let jobs = table.applied(id, job, result);
            self.submit(id, jobs);
        }
    }

    /// Commits the transaction the tab `id` holds open. The tab says how it ended.
    fn commit_transaction(&mut self, id: TabId) {
        let Some(job) = self
            .tab_mut(id)
            .and_then(Tab::as_query_mut)
            .and_then(|q| q.start_commit(id))
        else {
            return;
        };
        if let Err(err) = self.sessions.submit(TabJob::Commit(job))
            && let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut)
        {
            query.worker_failed(err);
        }
        self.drain();
    }

    /// Ends the connection of the tab `id` without waiting for the server, which rolls back the
    /// transaction it holds, and shows in the tab what became of it. The tab's next run opens a new
    /// one.
    fn disconnect(&mut self, id: TabId) {
        self.note_stopped(id);
        if let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) {
            table.let_commit_go();
            let was_loading = table.is_loading();
            self.leave(id);
            if was_loading {
                self.table_do(id, TableTab::refresh);
            }
            return;
        }
        let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut) else {
            return;
        };
        let asked = query.disconnect();
        let deliver = self.sessions.deliver();
        let farewell = self.farewell();
        let heard = OnDisconnected::new(move |what| {
            deliver(Report::Disconnected { tab: id, asked, what });
            drop(farewell);
        });
        self.sessions.disconnect_tab(id, heard);
        self.drain();
    }

    /// Ends the connection of the tab `id`, which goes, and only logs when nobody knows whether that
    /// worked.
    fn leave(&mut self, id: TabId) {
        let farewell = self.farewell();
        let heard = OnDisconnected::new(move |what| {
            diagnostics::disconnected(what);
            drop(farewell);
        });
        self.sessions.disconnect_tab(id, heard);
    }

    /// What keeps the tunnel open, and the app from quitting, while the server is being asked.
    pub fn farewell(&self) -> (Farewell, Arc<Tunnel>) {
        (self.farewells.begin(), self.tunnel.clone())
    }

    /// Ends what closing the window takes with it. The SQL file that runs is asked to stop, and every
    /// query in flight loses its connection: stopping only the statement may not reach a server that
    /// is busy, and a transaction the user let go of would keep its locks. Returns at once.
    pub fn end_runs(&mut self) {
        self.sql_file.cancel();
        let tabs: Vec<(TabId, bool)> = self.tabs.iter().map(|tab| (tab.id, tab.ends_with_the_tab())).collect();
        for (id, ends) in tabs {
            self.note_stopped(id);
            if ends {
                self.leave(id);
            }
        }
    }

    /// Notes the statement the query tab `id` is running as stopped, for the history, without
    /// asking the server anything: its connection is ended elsewhere.
    fn note_stopped(&mut self, id: TabId) {
        if let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut)
            && query.is_running()
        {
            query.output.cancel();
            self.record_runs(id);
        }
    }

    /// Adds what the query tab `id` ran since the last call to the connection's history, without
    /// the passwords in it.
    fn record_runs(&mut self, id: TabId) {
        let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut) else {
            return;
        };
        let ran = query.output.take_ran();
        if ran.is_empty() {
            return;
        }
        let flavor = self.dialect().flavor();
        let database = self.database().map(str::to_owned);
        for entry in ran.into_iter().filter_map(|entry| entry.without_passwords(flavor)) {
            self.history.journal.record(Entry {
                database: database.clone(),
                ..entry
            });
        }
    }

    /// Takes back the question whether to stop waiting for the server once it has answered.
    fn drop_moot_question(&mut self) {
        if let Some(Question::Disconnect(id)) = self.question()
            && !self.tab(id).is_some_and(Tab::waits_for_an_answer)
        {
            self.confirm = None;
        }
    }
}

/// Makes a change that can bring news of the server, and says a note that is new.
pub fn telling(w: &mut Workspace, tx: &mut Tx, change: impl FnOnce(&mut Workspace, &mut Tx)) {
    let before = w.server_note();
    change(w, tx);
    if let Some(note) = w.server_note().filter(|note| before != Some(*note)) {
        tx.announce(note, LiveRegion::Polite);
    }
}

#[cfg(test)]
mod tests {
    use super::connection::Stage;
    use super::*;
    use quary_core::error::DbError;
    use quary_core::grid::Status;
    use quary_core::object::ObjectRef;
    use quary_core::session::Health;
    use rune::TextEdit;

    fn grid(q: &QueryTab) -> &quary_core::grid::Grid {
        q.grid().expect("a result set is shown")
    }

    fn demo() -> Workspace {
        let mut w = Workspace::new(WorkspaceId(0), Source::demo(), None);
        w.connect();
        w
    }

    fn open(w: &mut Workspace, name: &str) {
        let index = w
            .tables
            .iter()
            .position(|t| t.object.name == name)
            .expect("the demo has the table");
        w.open_table(index);
    }

    fn query(w: &Workspace) -> &QueryTab {
        w.active_query().expect("a workspace opens with a query tab")
    }

    #[test]
    fn a_workspace_opens_connecting_with_one_query_tab() {
        let w = Workspace::new(WorkspaceId(3), Source::demo(), None);
        assert_eq!(w.conn, Conn::Connecting(Stage::Server));
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("Query"));
        assert_eq!(w.sidebar.selected_object(), None);
        assert!(query(&w).grid().is_none());
    }

    #[test]
    fn a_connected_server_answers_for_itself_and_its_note_stays_away_once_dismissed() {
        let mut w = demo();
        assert_eq!(w.server_note(), None);
        let told = |note| {
            let capabilities = Capabilities {
                transactional_ddl: false,
                ..Source::demo().driver.capabilities()
            };
            ServerInfo {
                profile: Some(quary_core::driver::ServerProfile {
                    capabilities,
                    dialect: Source::demo().driver.dialect(),
                    note: Some(note),
                }),
                ..ServerInfo::default()
            }
        };
        assert!(w.capabilities().transactional_ddl);
        let mut tx = Tx::default();
        for _ in 0..2 {
            telling(&mut w, &mut tx, |w, _| {
                w.opened(Ok((told("shared"), Vec::new())));
            });
        }
        let said: Vec<_> = tx.requested().announcements().collect();
        assert_eq!(said, [("shared", LiveRegion::Polite)], "a reconnect does not repeat it");
        assert!(!w.capabilities().transactional_ddl);
        assert_eq!(w.server_note(), Some("shared"));
        w.dismiss_note();
        w.server = None;
        w.opened(Ok((told("shared"), Vec::new())));
        assert_eq!(w.server_note(), None, "connecting again does not bring it back");
        w.opened(Ok((told("other"), Vec::new())));
        assert_eq!(w.server_note(), Some("other"));
    }

    #[test]
    fn a_tab_id_is_not_used_again_after_its_tab_closed() {
        let mut w = demo();
        let first = w.active_tab.expect("a workspace opens with a tab");
        w.close_tab(first);
        let second = w.open_query_tab();
        assert_ne!(first, second);
        assert!(w.tab(first).is_none());
        assert_eq!(w.active_tab, Some(second));
    }

    #[test]
    fn closing_a_tab_lets_its_session_go_and_shows_its_neighbour() {
        let mut w = demo();
        open(&mut w, "products");
        let table = w.active_tab.expect("the table opened in a tab");
        let second = w.open_query_tab();
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("SELECT 1");
        }
        w.run(second, RunScope::All);
        assert_eq!(w.sessions.tab_count(), 2);
        w.close_tab(table);
        assert_eq!(w.sessions.tab_count(), 1);
        assert_eq!(w.active_tab, Some(second));
        w.close_tab(second);
        assert_eq!(w.sessions.tab_count(), 0);
        assert_eq!(w.active_tab, None);
        assert!(w.tabs.is_empty());
    }

    fn health(w: &Workspace, health: Health) -> Report {
        Report::Health {
            generation: w.sessions.generation(),
            health,
        }
    }

    #[test]
    fn the_title_names_the_connection_and_the_database_the_server_reports() {
        let mut source = Source::demo();
        source.name = "Shop production".into();
        let mut w = Workspace::new(WorkspaceId(0), source, None);
        assert_eq!(w.title(), "Shop production");
        w.source.database = Some("shop".into());
        assert_eq!(w.title(), "Shop production — shop");
        w.connect();
        assert_eq!(w.title(), "Shop production — demo");
        w.receive(health(&w, Health::Lost(DbError::new("connection refused"))));
        assert_eq!(w.title(), "Shop production — demo");
    }

    #[test]
    fn before_the_server_answers_a_place_names_the_database_asked_for() {
        let mut source = Source::demo();
        source.database = Some("shop".into());
        let mut w = Workspace::new(WorkspaceId(0), source, None);
        assert_eq!(w.place().database.as_deref(), Some("shop"));
        w.source.database = None;
        assert_eq!(w.place().database, None);
    }

    #[test]
    fn sessions_that_were_replaced_change_nothing() {
        let mut w = demo();
        let stale = w.sessions.generation();
        w.connect();
        assert_ne!(w.sessions.generation(), stale);
        w.receive(Report::Health {
            generation: stale,
            health: Health::Lost(DbError::new("connection refused")),
        });
        w.receive(Report::Opened {
            generation: stale,
            result: Err(DbError::new("connection refused")),
        });
        assert_eq!(w.conn, Conn::Ready("demo".into()));
    }

    #[test]
    fn the_sessions_health_shows_as_the_connection() {
        let mut w = demo();
        let database = "demo".to_owned();
        w.receive(health(&w, Health::Reconnecting));
        assert_eq!(
            w.conn,
            Conn::Reconnecting {
                database: database.clone()
            }
        );
        w.receive(health(&w, Health::Connected));
        assert_eq!(w.conn, Conn::Ready(database.clone()));
        let error = DbError::new("connection refused");
        w.receive(health(&w, Health::Lost(error.clone())));
        assert_eq!(w.conn, Conn::Lost { database, error });
    }

    #[test]
    fn opening_a_demo_table_shows_its_first_page_in_a_table_tab() {
        let mut w = demo();
        assert_eq!(w.conn, Conn::Ready("demo".into()));
        open(&mut w, "order_lines");
        assert!(w.active_query().is_none());
        let table = w.active_table().expect("the table opened in a table tab");
        assert_eq!(table.grid.len(), 1_000);
        assert_eq!(table.grid.columns.len(), 14);
        assert!(matches!(table.grid.status, Status::Done(_)));
    }

    #[test]
    fn opening_a_table_names_the_tab_and_selects_it_in_the_sidebar() {
        let mut w = demo();
        open(&mut w, "products");
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("products"));
        assert_eq!(
            w.sidebar.selected_object(),
            Some(&ObjectRef::new(Some("public"), "products"))
        );
        w.open_table(99);
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("products"));
    }

    #[test]
    fn a_demo_table_shows_as_many_rows_as_it_holds() {
        let mut w = demo();
        open(&mut w, "products");
        let grid = &w.active_table().expect("the table opened in a table tab").grid;
        assert_eq!(grid.len(), 480);
        assert!(grid.columns[0].is_numeric());
        assert!(!grid.columns[2].is_numeric());
    }

    #[test]
    fn a_run_and_a_new_table_tab_take_their_limits_from_the_settings() {
        let mut w = demo();
        w.prefs.update(|settings| {
            settings.query_row_cap = 200;
            settings.table_page_size = 50;
        });
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("SELECT * FROM products");
        }
        w.run_active(RunScope::All);
        assert_eq!(grid(query(&w)).len(), 200);
        assert!(matches!(grid(query(&w)).status, Status::Capped(_)));
        open(&mut w, "products");
        assert_eq!(w.active_table().map(|t| t.grid.len()), Some(50));
    }

    #[test]
    fn stopping_and_running_reach_only_the_active_tab() {
        let mut w = demo();
        open(&mut w, "products");
        let table = w.active_tab.expect("the table opened in a tab");
        let second = w.open_query_tab();
        w.cancel_active();
        w.run_active(RunScope::All);
        let rows = w.tab(table).and_then(Tab::as_table).map(|t| t.grid.len());
        assert_eq!(rows, Some(480));
        assert_eq!(
            w.tab(second)
                .and_then(Tab::as_query)
                .map(|q| q.grid().map_or(0, |g| g.len())),
            Some(0)
        );
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn the_window_connects_and_runs_against_postgres() {
        let Some(url) = quary_testkit::pg_url() else { return };
        let mut w = Workspace::new(WorkspaceId(0), Source::postgres(url), None);
        w.connect();
        assert!(matches!(w.conn, Conn::Ready(_)), "{:?}", w.conn);
        let mut run = |sql: &str| {
            w.active_query_mut().expect("a workspace opens with a query tab").sql = TextEdit::new(sql);
            w.run_active(RunScope::All);
        };
        run("SELECT n, n::text AS label FROM generate_series(1, 1200) AS n;");
        let q = query(&w);
        assert_eq!(grid(q).len(), 1200);
        assert!(matches!(grid(q).status, Status::Done(_)));
        assert!(grid(q).columns[0].is_numeric());
        assert!(!grid(q).columns[1].is_numeric());
        let mut run = |sql: &str| {
            w.active_query_mut().expect("a workspace opens with a query tab").sql = TextEdit::new(sql);
            w.run_active(RunScope::All);
        };
        run("SELECT * FROM quary_no_such_table");
        assert_eq!(
            query(&w).status_line(),
            "relation \"quary_no_such_table\" does not exist"
        );
    }
}
