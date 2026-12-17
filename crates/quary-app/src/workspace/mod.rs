//! One open connection: its status, the objects it lists, its sidebar and its tabs.

mod tab;
mod view;

use quary_core::driver::ServerInfo;
use quary_core::error::DbError;
use quary_core::object::DbObject;
use rune::{AppHandle, TextEdit};

use crate::query_tab::{Link, QueryTab};
use crate::sidebar::Sidebar;
use crate::source::Source;
use crate::state::AppState;

pub use tab::{Tab, TabAt, TabId, TabKind};
pub use view::{on_key, view};

/// Names a workspace for as long as the app runs: never given to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceId(pub u64);

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    /// Connected, with the database's name.
    Ready(String),
    Failed(String),
}

pub struct Workspace {
    pub id: WorkspaceId,
    /// `None` in tests, where nothing runs off the UI thread.
    handle: Option<AppHandle<AppState>>,
    pub source: Source,
    pub conn: Conn,
    pub tables: Vec<DbObject>,
    pub sidebar: Sidebar,
    pub tabs: Vec<Tab>,
    pub active_tab: Option<TabId>,
    /// Counts tabs ever opened, so an id is never used twice.
    next_tab: u64,
}

impl Workspace {
    /// A workspace with one empty query tab, not yet connected.
    pub fn new(id: WorkspaceId, source: Source, handle: Option<AppHandle<AppState>>) -> Workspace {
        let mut workspace = Workspace {
            id,
            handle,
            source,
            conn: Conn::Connecting,
            tables: Vec::new(),
            sidebar: Sidebar::default(),
            tabs: Vec::new(),
            active_tab: None,
            next_tab: 0,
        };
        workspace.open_query_tab();
        workspace
    }

    /// Adds an empty query tab and shows it.
    pub fn open_query_tab(&mut self) -> TabId {
        let id = TabId(self.next_tab);
        self.next_tab += 1;
        self.tabs.push(Tab::query(id));
        self.active_tab = Some(id);
        id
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

    /// Connects and lists the tables. Runs after the first frame.
    pub fn connect(&mut self) {
        self.conn = Conn::Connecting;
        let source = self.source.clone();
        if source.immediate {
            self.connected(source.open());
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        let id = self.id;
        let started = rune::task::spawn("quary.connect", move || {
            let result = source.open();
            handle.update(move |s, _| {
                if let Some(workspace) = s.workspace_mut(id) {
                    workspace.connected(result);
                }
            });
        });
        if let (Err(err), Some(query)) = (started, self.active_query_mut()) {
            query.worker_failed(err);
        }
    }

    fn connected(&mut self, result: Result<(ServerInfo, Vec<DbObject>), DbError>) {
        match result {
            Ok((info, tables)) => {
                self.conn = Conn::Ready(info.database);
                self.tables = tables;
            }
            Err(err) => self.conn = Conn::Failed(err.message),
        }
    }

    /// Shows the table at `index` of the object list in the active tab.
    pub fn open_table(&mut self, index: usize) {
        let Some(table) = self.tables.get(index) else { return };
        let object = table.object.clone();
        let sql = self.source.driver.dialect().select_all(&object);
        let Some(id) = self.active_tab else { return };
        let Some(tab) = self.tab_mut(id) else { return };
        let Some(query) = tab.as_query_mut() else { return };
        query.sql = TextEdit::new(sql);
        tab.title = object.name.clone();
        self.sidebar.selected = Some(object);
        self.run(id);
    }

    /// Runs the SQL of the tab `id`, replacing whatever its grid shows.
    pub fn run(&mut self, id: TabId) {
        let link = Link {
            source: self.source.clone(),
            handle: self.handle.clone(),
            at: TabAt {
                workspace: self.id,
                tab: id,
            },
        };
        if let Some(query) = self.tab_mut(id).and_then(Tab::as_query_mut) {
            query.run(link);
        }
    }

    pub fn run_active(&mut self) {
        if let Some(id) = self.active_tab {
            self.run(id);
        }
    }

    /// Stops the active tab's run in flight, if any.
    pub fn cancel_active(&mut self) {
        if let Some(query) = self.active_query_mut() {
            query.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::grid::Status;
    use quary_core::object::ObjectRef;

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
        assert_eq!(w.conn, Conn::Connecting);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("Query"));
        assert_eq!(w.sidebar.selected, None);
        assert!(query(&w).grid.columns.is_empty());
    }

    #[test]
    fn a_tab_id_is_not_used_again_after_its_tab_closed() {
        let mut w = demo();
        let first = w.active_tab.expect("a workspace opens with a tab");
        w.tabs.clear();
        let second = w.open_query_tab();
        assert_ne!(first, second);
        assert!(w.tab(first).is_none());
        assert_eq!(w.active_tab, Some(second));
    }

    #[test]
    fn opening_a_demo_table_fills_the_grid_and_the_editor() {
        let mut w = demo();
        assert_eq!(w.conn, Conn::Ready("demo".into()));
        open(&mut w, "order_lines");
        let q = query(&w);
        assert_eq!(q.sql.text, "SELECT * FROM \"public\".\"order_lines\"");
        assert_eq!(q.grid.len(), 100_000);
        assert!(matches!(q.grid.status, Status::Done(_)));
        assert!(q.status_line().starts_with("100,000 rows · 14 columns"));
    }

    #[test]
    fn opening_a_table_names_the_tab_and_selects_it_in_the_sidebar() {
        let mut w = demo();
        open(&mut w, "products");
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("products"));
        assert_eq!(w.sidebar.selected, Some(ObjectRef::new(Some("public"), "products")));
        w.open_table(99);
        assert_eq!(w.active().map(|t| t.title.as_str()), Some("products"));
    }

    #[test]
    fn a_demo_table_shows_as_many_rows_as_it_holds() {
        let mut w = demo();
        open(&mut w, "products");
        let q = query(&w);
        assert_eq!(q.grid.len(), 480);
        assert!(q.grid.columns[0].is_numeric());
        assert!(!q.grid.columns[2].is_numeric());
    }

    #[test]
    fn stopping_and_running_reach_only_the_active_tab() {
        let mut w = demo();
        open(&mut w, "products");
        let first = w.active_tab.expect("a workspace opens with a tab");
        let second = w.open_query_tab();
        w.cancel_active();
        w.run_active();
        let loaded = |id| w.tab(id).and_then(Tab::as_query).map(|q| q.grid.len());
        assert_eq!(loaded(first), Some(480));
        assert_eq!(loaded(second), Some(0));
    }

    /// Needs a server: `QUARY_TEST_POSTGRES_URL=postgres://… cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a Postgres server"]
    fn the_window_connects_and_runs_against_postgres() {
        let Ok(url) = std::env::var("QUARY_TEST_POSTGRES_URL") else {
            eprintln!("QUARY_TEST_POSTGRES_URL is not set: skipped");
            return;
        };
        let source = Source {
            immediate: true,
            ..Source::postgres(url)
        };
        let mut w = Workspace::new(WorkspaceId(0), source, None);
        w.connect();
        assert!(matches!(w.conn, Conn::Ready(_)), "{:?}", w.conn);
        let mut run = |sql: &str| {
            w.active_query_mut().expect("a workspace opens with a query tab").sql = TextEdit::new(sql);
            w.run_active();
        };
        run("SELECT n, n::text AS label FROM generate_series(1, 1200) AS n;");
        let q = query(&w);
        assert_eq!(q.grid.len(), 1200);
        assert!(matches!(q.grid.status, Status::Done(_)));
        assert!(q.grid.columns[0].is_numeric());
        assert!(!q.grid.columns[1].is_numeric());
        let mut run = |sql: &str| {
            w.active_query_mut().expect("a workspace opens with a query tab").sql = TextEdit::new(sql);
            w.run_active();
        };
        run("SELECT * FROM quary_no_such_table");
        assert_eq!(
            query(&w).status_line(),
            "relation \"quary_no_such_table\" does not exist"
        );
    }
}
