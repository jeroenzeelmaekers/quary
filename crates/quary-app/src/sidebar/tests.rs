use std::sync::Arc;
use std::time::{Duration, Instant};

use quary_core::capabilities::Capabilities;
use quary_core::dialect::Dialect;
use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{SchemaCache, SchemaInfo, SchemaObject};
use rune::{Env, Key, KeyEvent, Mods, Runtime, TextEdit, Tx};
use rune_kit::TreeKey;

use super::commands::{
    COPY_NAME, COPY_QUALIFIED, COPY_SELECT, EDIT_DEFINITION, OPEN, REFRESH, REFRESH_ALL, SEARCH, menu_for,
};
use super::outline::{Entry, Group, compact, fuzzy, group_id, object_id, outline, schema_id, signature};
use super::*;
use crate::commands::is_enabled;
use crate::demo::DemoDriver;
use crate::query_tab::definition::{NEW_FUNCTION, NEW_VIEW};
use crate::source::Source;
use crate::windows;
use crate::workspace::{Tab, Workspace};

fn schema(name: &str) -> SchemaInfo {
    SchemaInfo {
        name: name.to_owned(),
        owner: None,
        comment: None,
        search_order: None,
    }
}

fn object(schema: &str, name: &str, kind: ObjectKind) -> SchemaObject {
    SchemaObject {
        object: ObjectRef::new(Some(schema), name),
        kind,
        estimated_rows: None,
        comment: None,
        arguments: None,
        returns: None,
    }
}

fn cache(schemas: &[&str]) -> SchemaCache {
    let mut cache = SchemaCache::default();
    if let Some(ticket) = cache.load_schemas() {
        cache.store_schemas(ticket, Ok(schemas.iter().map(|s| schema(s)).collect()));
    }
    cache
}

fn store(cache: &mut SchemaCache, schema: &str, objects: Vec<SchemaObject>) {
    if let Some(ticket) = cache.load_objects(Some(schema)) {
        cache.store_objects(ticket, Some(schema), Ok(objects));
    }
}

fn ids(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.id.as_str()).collect()
}

fn demo() -> Workspace {
    let mut w = Workspace::new(crate::workspace::WorkspaceId(0), Source::demo(), None);
    w.connect();
    w
}

fn visible(w: &Workspace) -> Vec<String> {
    (0..w.sidebar.tree.visible_len())
        .filter_map(|row| w.sidebar.tree.visible_id(row))
        .map(str::to_owned)
        .collect()
}

fn press(w: &mut Workspace, key: Key) -> TreeKey {
    w.sidebar.tree.handle_key(
        &KeyEvent {
            key,
            mods: Mods::default(),
        },
        Node::label,
        &mut Tx::default(),
    )
}

#[test]
fn row_estimates_are_shortened() {
    assert_eq!(compact(480), "480");
    assert_eq!(compact(2_500), "2.5k");
    assert_eq!(compact(100_000), "100k");
    assert_eq!(compact(1_200_000), "1.2M");
}

#[test]
fn a_fuzzy_match_takes_the_query_s_letters_in_order_ignoring_case() {
    assert!(fuzzy("order_lines", "ordln"));
    assert!(fuzzy("order_lines", "ORDER"));
    assert!(fuzzy("order_lines", "lines"));
    assert!(fuzzy("order_lines", ""));
    assert!(fuzzy("Straße", "STRASSE") || fuzzy("Straße", "straße"));
    assert!(!fuzzy("order_lines", "lo d"));
    assert!(!fuzzy("orders", "orderz"));
}

#[test]
fn ids_tell_apart_names_that_only_differ_in_where_the_dot_falls() {
    let a = object("a.b", "c", ObjectKind::Table);
    let b = object("a", "b.c", ObjectKind::Table);
    assert_ne!(object_id(&a), object_id(&b));
    assert_eq!(
        object_id(&object("public", "orders", ObjectKind::Table)),
        "table/public.orders"
    );
    let mut overload = object("public", "total", ObjectKind::Function);
    overload.arguments = Some("bigint".into());
    assert_eq!(object_id(&overload), "function/public.total(bigint)");
    assert_ne!(schema_id("a/b"), group_id(Some("a"), Group::Tables));
}

#[test]
fn the_outline_shows_loading_until_the_schemas_arrive_and_why_they_did_not() {
    let mut cache = SchemaCache::default();
    assert_eq!(ids(&outline(&cache)), ["loading/"]);
    let ticket = cache.load_schemas().expect("nothing is loading yet");
    assert_eq!(outline(&cache)[0].node, Node::Loading);
    cache.store_schemas(ticket, Err(DbError::new("permission denied")));
    assert_eq!(outline(&cache)[0].node, Node::Failed("permission denied".into()));
    assert_eq!(outline(&self::cache(&[]))[0].node, Node::Empty);
}

#[test]
fn the_outline_groups_each_schema_s_objects_by_kind_in_a_fixed_order() {
    let mut cache = cache(&["audit", "public"]);
    store(
        &mut cache,
        "public",
        vec![
            object("public", "daily", ObjectKind::MaterializedView),
            object("public", "orders", ObjectKind::Table),
            object("public", "parts", ObjectKind::PartitionedTable),
            object("public", "status", ObjectKind::Enum),
            object("public", "totals", ObjectKind::View),
        ],
    );
    let entries = outline(&cache);
    assert_eq!(
        ids(&entries),
        [
            "schema/audit",
            "schema/public",
            "tables/public",
            "table/public.orders",
            "partitioned-table/public.parts",
            "views/public",
            "view/public.totals",
            "materialized-views/public",
            "materialized-view/public.daily",
            "types/public",
            "enum/public.status",
        ]
    );
    let tables = &entries[2];
    assert_eq!(tables.parent.as_deref(), Some("schema/public"));
    assert!(tables.branch && entries[0].branch && !entries[3].branch);
    assert!(matches!(
        tables.node,
        Node::Group {
            count: 2,
            group: Group::Tables,
            ..
        }
    ));
    assert_eq!(entries[3].parent.as_deref(), Some("tables/public"));
}

#[test]
fn a_schema_shows_its_load_as_a_child_row() {
    let mut cache = cache(&["audit", "public"]);
    let _in_flight = cache.load_objects(Some("audit"));
    store(&mut cache, "public", Vec::new());
    let entries = outline(&cache);
    let child = |schema: &str| {
        entries
            .iter()
            .find(|e| e.parent.as_deref() == Some(&schema_id(schema)))
            .map(|e| e.node.clone())
    };
    assert_eq!(child("audit"), Some(Node::Loading));
    assert_eq!(child("public"), Some(Node::Empty));
}

#[test]
fn a_database_with_one_schema_lists_its_groups_at_the_top() {
    let mut cache = cache(&["main"]);
    store(&mut cache, "main", vec![object("main", "t", ObjectKind::Table)]);
    let entries = outline(&cache);
    assert_eq!(ids(&entries), ["tables/main", "table/main.t"]);
    assert_eq!(entries[0].parent, None);
}

#[test]
fn a_rebuild_keeps_the_open_nodes_the_cursor_and_the_filter() {
    let mut cache = cache(&["audit", "public"]);
    store(
        &mut cache,
        "public",
        vec![object("public", "orders", ObjectKind::Table)],
    );
    let mut sidebar = Sidebar::default();
    sidebar.seed(&cache);
    sidebar.rebuild(&cache);
    assert!(sidebar.tree.is_expanded("schema/public") && sidebar.tree.is_expanded("tables/public"));
    sidebar.tree.select("table/public.orders");
    sidebar.toggled("schema/audit", true);
    store(&mut cache, "audit", vec![object("audit", "events", ObjectKind::Table)]);
    sidebar.rebuild(&cache);
    assert!(sidebar.tree.is_expanded("schema/audit"));
    assert_eq!(sidebar.tree.cursor(), Some("table/public.orders"));
    sidebar.filter = TextEdit::new("evt");
    sidebar.rebuild(&cache);
    assert!(sidebar.tree.is_filtering());
    assert_eq!(
        sidebar.tree.visible_id(sidebar.tree.visible_len() - 1),
        Some("table/audit.events")
    );
}

#[test]
fn a_filter_keeps_matching_objects_and_the_groups_above_them_open() {
    let mut w = demo();
    w.sidebar.filter = TextEdit::new("ord");
    w.sidebar_filtered();
    let shown = visible(&w);
    assert!(
        shown.contains(&"schema/audit".to_owned()),
        "audit was loaded for the filter: {shown:?}"
    );
    assert!(shown.contains(&"procedure/audit.record_event(text)".to_owned()));
    assert!(shown.contains(&"table/public.order_lines".to_owned()));
    assert!(!shown.contains(&"table/public.customers".to_owned()));
    assert!(!shown.contains(&"tables/audit".to_owned()));
    w.sidebar.filter = TextEdit::new("invoices");
    w.sidebar_filtered();
    assert!(w.sidebar.tree.is_filtering() && w.sidebar.tree.visible_len() == 0);
    w.sidebar.filter = TextEdit::new("");
    w.sidebar_filtered();
    assert!(!w.sidebar.tree.is_filtering());
}

#[test]
fn only_the_schemas_shown_open_load_until_a_filter_asks_for_all() {
    let mut cache = cache(&["audit", "public"]);
    let mut sidebar = Sidebar::default();
    sidebar.seed(&cache);
    assert_eq!(sidebar.wanted(&cache), [Some("public".to_owned())]);
    let _in_flight = cache.load_objects(Some("public"));
    assert!(sidebar.wanted(&cache).is_empty());
    sidebar.filter = TextEdit::new("x");
    assert_eq!(sidebar.wanted(&cache), [Some("audit".to_owned())]);
    assert_eq!(
        Sidebar::default().wanted(&self::cache(&["main"])),
        [Some("main".to_owned())]
    );
}

/// A database that is one flat list of tables, as a file can be. It does not list schemas, which
/// is an error to ask it for.
struct Flat;

struct FlatSession(Box<dyn Session>);

impl Driver for Flat {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        DemoDriver.dialect()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: false,
            ..DemoDriver.capabilities()
        }
    }

    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(FlatSession(DemoDriver.connect(target)?)))
    }
}

impl Session for FlatSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.0.server_info()
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        self.0.databases()
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        assert_eq!(schema, None);
        let mut notes = object("", "notes", ObjectKind::Table);
        notes.object.schema = None;
        Ok(vec![notes])
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.0.run(sql, options, sink)
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        self.0.canceller()
    }
}

#[test]
fn a_database_without_schemas_lists_its_tables_at_the_top_and_reads_them_again() {
    let source = Source::direct(Arc::new(Flat), ConnectionTarget::default(), "Flat");
    let mut w = Workspace::new(crate::workspace::WorkspaceId(0), source, None);
    w.connect();
    assert_eq!(visible(&w), ["tables/", "table/.notes"]);
    assert!(w.catalog.schemas().is_none(), "the schemas are never asked for");
    w.refresh_catalog();
    assert_eq!(visible(&w), ["tables/", "table/.notes"]);
    w.open_node("table/.notes");
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("notes"));
}

#[test]
fn a_connected_demo_opens_public_with_its_tables_and_loads_audit_when_opened() {
    let mut w = demo();
    let shown = visible(&w);
    assert_eq!(&shown[..3], ["schema/audit", "schema/public", "tables/public"]);
    assert!(shown.contains(&"table/public.products".to_owned()));
    assert!(
        w.catalog.objects(Some("audit")).is_none(),
        "audit stays unread while closed"
    );
    w.sidebar_toggled("schema/audit", true);
    assert!(w.catalog.objects(Some("audit")).is_some_and(|l| l.loaded().is_some()));
    assert!(visible(&w).contains(&"tables/audit".to_owned()));
}

#[test]
fn the_arrows_move_open_and_close_and_return_opens_a_table_in_a_new_tab() {
    let mut w = demo();
    w.sidebar.tree.select("schema/audit");
    assert_eq!(press(&mut w, Key::Right), TreeKey::Handled);
    assert!(w.sidebar.tree.is_expanded("schema/audit"));
    assert_eq!(press(&mut w, Key::Left), TreeKey::Handled);
    assert!(!w.sidebar.tree.is_expanded("schema/audit"));
    press(&mut w, Key::Down);
    assert_eq!(w.sidebar.tree.cursor(), Some("schema/public"));
    press(&mut w, Key::Down);
    press(&mut w, Key::Down);
    press(&mut w, Key::Down);
    assert_eq!(w.sidebar.tree.cursor(), Some("table/public.order_lines"));
    let edited = w.active_tab.expect("a workspace opens with a tab");
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT 1");
    }
    let TreeKey::Open(id) = press(&mut w, Key::Enter) else {
        panic!("return on a table opens it");
    };
    w.open_node(&id);
    assert_eq!(w.tabs.len(), 2);
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("order_lines"));
    let kept = w.tab(edited).and_then(Tab::as_query).map(|q| q.sql.text.clone());
    assert_eq!(kept.as_deref(), Some("SELECT 1"));
    assert_eq!(press(&mut w, Key::Left), TreeKey::Handled);
    assert_eq!(w.sidebar.tree.cursor(), Some("tables/public"));
}

#[test]
fn opening_reuses_an_untouched_query_tab_then_the_preview_tab() {
    let mut w = demo();
    w.open_object(ObjectKind::Table, &ObjectRef::new(Some("public"), "orders"));
    assert_eq!(w.tabs.len(), 1);
    assert!(w.active_query().is_none());
    w.open_object(ObjectKind::View, &ObjectRef::new(Some("public"), "order_totals"));
    assert_eq!(w.tabs.len(), 1);
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("order_totals"));
    assert_eq!(w.sidebar.tree.cursor(), Some("view/public.order_totals"));
}

#[test]
fn refreshing_reads_a_schema_or_everything_again() {
    let mut w = demo();
    w.sidebar.tree.select("table/public.orders");
    w.refresh_schema("public");
    assert!(w.catalog.objects(Some("public")).is_some_and(|l| l.loaded().is_some()));
    assert_eq!(w.sidebar.tree.cursor(), Some("table/public.orders"));
    w.refresh_catalog();
    assert!(visible(&w).contains(&"table/public.orders".to_owned()));
}

#[test]
fn each_kind_of_row_has_its_own_context_menu() {
    let table = Node::Object(object("public", "orders", ObjectKind::Table));
    let function = Node::Object(object("public", "total", ObjectKind::Function));
    assert_eq!(
        menu_for(&table),
        [
            Some(OPEN),
            None,
            Some(COPY_NAME),
            Some(COPY_QUALIFIED),
            Some(COPY_SELECT),
            None,
            Some(REFRESH),
            Some(REFRESH_ALL)
        ]
    );
    assert_eq!(
        menu_for(&function),
        [
            Some(EDIT_DEFINITION),
            None,
            Some(COPY_NAME),
            Some(COPY_QUALIFIED),
            None,
            Some(REFRESH),
            Some(REFRESH_ALL)
        ]
    );
    let view = Node::Object(object("public", "totals", ObjectKind::View));
    assert_eq!(menu_for(&view)[..3], [Some(OPEN), Some(EDIT_DEFINITION), None]);
    let sequence = Node::Object(object("public", "ids", ObjectKind::Sequence));
    assert_eq!(menu_for(&sequence)[0], Some(COPY_NAME));
    assert_eq!(
        menu_for(&Node::Schema("public".into()))[..4],
        [Some(NEW_VIEW), Some(NEW_FUNCTION), None, Some(COPY_NAME)]
    );
    assert_eq!(menu_for(&Node::Loading), [Some(REFRESH), Some(REFRESH_ALL)]);
}

#[test]
fn a_routine_s_row_says_what_it_takes_and_returns() {
    let mut total = object("public", "total", ObjectKind::Function);
    assert_eq!(signature(&total), None);
    total.arguments = Some("wanted bigint".into());
    assert_eq!(signature(&total).as_deref(), Some("(wanted bigint)"));
    total.returns = Some("numeric".into());
    assert_eq!(signature(&total).as_deref(), Some("(wanted bigint) → numeric"));
}

#[test]
fn opening_a_function_shows_its_definition_and_a_view_s_menu_edits_it() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        w.connect();
        w.sidebar_toggled("functions/public", true);
        w.open_node("function/public.order_total(bigint)");
    }
    let text = |s: &AppState| {
        s.current()
            .and_then(Workspace::active_query)
            .map(|q| q.sql.text.clone())
            .unwrap_or_default()
    };
    assert!(text(&s).starts_with("CREATE OR REPLACE FUNCTION public.order_total(bigint)"));
    if let Some(w) = s.current_mut() {
        w.sidebar.tree.select("table/public.orders");
    }
    assert!(!is_enabled(&s, EDIT_DEFINITION));
    if let Some(w) = s.current_mut() {
        w.sidebar.tree.select("view/public.order_totals");
    }
    assert!(crate::commands::invoke(&mut s, EDIT_DEFINITION, &mut Tx::default()));
    assert!(text(&s).starts_with("CREATE OR REPLACE VIEW public.order_totals"));
    assert_eq!(s.current().map(|w| w.tabs.len()), Some(2));
}

#[test]
fn the_sidebar_s_commands_act_on_the_row_under_the_cursor() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        w.connect();
        w.sidebar.tree.select("schema/public");
    }
    assert!(is_enabled(&s, COPY_NAME) && !is_enabled(&s, COPY_QUALIFIED) && !is_enabled(&s, OPEN));
    if let Some(w) = s.current_mut() {
        w.sidebar.tree.select("function/public.order_total(bigint)");
    }
    assert!(is_enabled(&s, COPY_QUALIFIED) && !is_enabled(&s, COPY_SELECT));
    if let Some(w) = s.current_mut() {
        w.sidebar.tree.select("table/public.products");
    }
    assert!(crate::commands::invoke(&mut s, OPEN, &mut Tx::default()));
    let title = s.current().and_then(Workspace::active).map(|t| t.title.clone());
    assert_eq!(title.as_deref(), Some("products"));
    assert!(crate::commands::invoke(&mut s, REFRESH, &mut Tx::default()));
}

#[test]
fn the_pane_lens_reaches_its_workspace_and_no_other() {
    let mut s = AppState::new(None);
    let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
    pane_mut(&mut s, b).toggle();
    let pane = |s: &AppState, id| s.workspace(id).map(|w| w.sidebar.pane);
    assert_ne!(pane(&s, a), pane(&s, b));
    assert_eq!(pane(&s, a), Some(Sidebar::default().pane));
}

#[test]
fn the_pane_lens_of_a_closed_workspace_touches_no_open_one() {
    let mut s = AppState::new(None);
    let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
    s.workspaces.retain(|w| w.id == a);
    pane_mut(&mut s, b).toggle();
    assert_eq!(s.workspace(a).map(|w| w.sidebar.pane), Some(Sidebar::default().pane));
}

/// Draws a workspace whose sidebar lists five thousand tables and scrolls through them, timing
/// each frame. Only the rows on screen are built, so a frame costs the same as a short list's.
#[test]
fn five_thousand_tables_draw_only_the_rows_on_screen_and_scroll_quickly() {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    if let Some(w) = s.workspace_mut(id) {
        w.connect();
        scenes::large(w);
    }
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    rt.frame(0.0);
    let rows = |rt: &Runtime<AppState>| rt.elements().iter().filter(|e| e.role == "treeitem").count();
    assert!(rows(&rt) > 10 && rows(&rt) < 120, "{} rows were built", rows(&rt));
    let mut frames = Vec::new();
    for _ in 0..120 {
        rt.wheel_xy(100.0, 400.0, 0.0, 240.0);
        let started = Instant::now();
        rt.frame(1.0 / 60.0);
        frames.push(started.elapsed());
    }
    frames.sort();
    let median = frames[frames.len() / 2];
    let worst = frames[frames.len() * 95 / 100];
    eprintln!("5,000 tables: scrolling frame p50 {median:?}, p95 {worst:?}");
    assert!(rows(&rt) < 120, "{} rows are built after scrolling", rows(&rt));
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("sidebar-tree-item-table/public.table_00000")),
        "the first row scrolled away"
    );
    assert!(median < Duration::from_millis(250), "a scrolling frame took {median:?}");
    let started = Instant::now();
    if let Some(w) = rt.state.workspace_mut(id) {
        w.sidebar.filter = TextEdit::new("table_0499");
        w.sidebar_filtered();
        assert!(w.sidebar.tree.visible_row("table/public.table_04999").is_some());
        assert!(w.sidebar.tree.visible_row("table/public.table_00001").is_none());
    }
    rt.frame(1.0 / 60.0);
    let filtered = started.elapsed();
    eprintln!("5,000 tables: filtering and drawing took {filtered:?}");
    assert!(filtered < Duration::from_secs(1), "filtering took {filtered:?}");
}

#[test]
fn finding_in_the_sidebar_focuses_the_filter_of_the_window_in_front() {
    let mut s = AppState::new(None);
    let behind = windows::open_workspace(&mut s, Source::demo());
    let front = windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        w.sidebar.pane.set_open(false);
    }
    assert!(crate::commands::invoke(&mut s, SEARCH, &mut Tx::default()));
    let filter = |id| {
        s.workspace(id)
            .map(|w| (w.sidebar.pane.is_open(), w.sidebar.filter.focused))
    };
    assert_eq!(filter(front), Some((true, true)));
    assert_eq!(filter(behind), Some((true, false)));
}

#[test]
fn command_r_over_a_row_s_menu_refreshes_the_row_and_never_runs_the_query() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        w.connect();
        store(
            &mut w.catalog,
            "public",
            vec![object("public", "stale", ObjectKind::Table)],
        );
        w.sidebar.rebuild(&w.catalog);
        w.sidebar.tree.select("table/public.stale");
        w.sidebar.menu = Some(("table/public.stale".into(), rune::PointerPress { x: 0.0, y: 0.0 }));
    }
    let cmd = |key| KeyEvent {
        key,
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert!(crate::commands::on_key(
        &mut s,
        &cmd(Key::Command('r')),
        &mut Tx::default()
    ));
    let w = s.current().expect("the workspace is open");
    assert!(w.sidebar.menu.is_none(), "the menu closed");
    assert!(
        visible(w).contains(&"table/public.orders".to_owned()),
        "public was read again"
    );
    assert_eq!(w.active_query().map(|q| q.output.has_messages()), Some(false));

    if let Some(w) = s.current_mut() {
        w.sidebar.menu = Some(("table/public.orders".into(), rune::PointerPress { x: 0.0, y: 0.0 }));
    }
    assert!(crate::commands::on_key(&mut s, &cmd(Key::Enter), &mut Tx::default()));
    let w = s.current().expect("the workspace is open");
    assert!(w.sidebar.menu.is_some(), "an editor's key behind the menu does nothing");
    assert!(!w.active().is_some_and(|t| t.is_running()));
}

#[test]
fn a_context_menu_goes_with_its_row_and_holds_no_command_back_after() {
    let mut w = demo();
    let menu_on = |row: &str| Some((row.to_owned(), rune::PointerPress { x: 0.0, y: 0.0 }));
    w.catalog.refresh_schema(Some("public"));
    store(
        &mut w.catalog,
        "public",
        vec![object("public", "dropped", ObjectKind::Table)],
    );
    w.sidebar.rebuild(&w.catalog);
    w.sidebar.menu = menu_on("table/public.dropped");
    w.sidebar.rebuild(&w.catalog);
    assert!(w.has_overlay(), "the row is still there");
    w.refresh_schema("public");
    assert!(visible(&w).contains(&"table/public.orders".to_owned()));
    assert!(w.sidebar.menu.is_none() && !w.has_overlay());
}
