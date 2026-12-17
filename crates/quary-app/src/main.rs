mod commands;
mod demo;
mod keychain;
mod prefs;
mod query_tab;
mod session;
mod sidebar;
mod source;
mod state;
mod ui;
mod view;
mod welcome;
mod windows;
mod workspace;

use std::time::Duration;

use quary_core::connection::{ConnectionConfig, DriverKind};
use quary_core::grid::Status;
use rune::{App, AppSpec, TextEdit};

use source::Source;
use state::AppState;
use welcome::Saved;
use windows::{Host, MAIN, Role};
use workspace::{Conn, Workspace};

/// The run time the `demo` scene shows, so its snapshot does not change with the machine.
const SCENE_RUN_TIME: Duration = Duration::from_millis(12);

/// What the scenes that show a workspace connect to when no `--demo` or `--url` is given.
const SCENE_URL: &str = "postgres://postgres:postgres@localhost:5432/postgres";

/// The workspace the main window opens on: `--demo` for generated data, else `--url <url>` or
/// `DATABASE_URL`; without any, the main window is the welcome window.
fn source() -> Option<Source> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--demo") {
        return Some(Source::demo());
    }
    let flag = args
        .iter()
        .position(|a| a == "--url")
        .and_then(|at| args.get(at + 1))
        .cloned();
    flag.or_else(|| std::env::var("DATABASE_URL").ok())
        .map(Source::postgres)
}

/// Shows `source` in the main window, in place of what it showed.
fn open_in_main(s: &mut AppState, source: Source) {
    if let Some(Role::Workspace(id)) = s.windows.role(MAIN) {
        s.close_workspace(id);
    }
    let id = s.open(source);
    s.windows.opened(MAIN, Role::Workspace(id));
}

/// The workspace the main window shows, opening one on the scenes' server when it shows none.
fn main_workspace(s: &mut AppState) -> Option<&mut Workspace> {
    if !matches!(s.windows.role(MAIN), Some(Role::Workspace(_))) {
        open_in_main(s, Source::postgres(SCENE_URL.to_owned()));
    }
    match s.windows.role(MAIN)? {
        Role::Workspace(id) => s.workspace_mut(id),
        Role::Welcome => None,
    }
}

fn demo(s: &mut AppState) {
    open_in_main(s, Source::demo());
    let Some(w) = main_workspace(s) else { return };
    w.connect();
    let lines = w
        .tables
        .iter()
        .position(|t| t.object.name == "order_lines")
        .unwrap_or(0);
    w.open_table(lines);
    if let Some(q) = w.active_query_mut()
        && let Status::Done(took) = &mut q.grid.status
    {
        *took = SCENE_RUN_TIME;
    }
}

/// The demo with four tabs: a table, an edited query, a running one and an empty one.
fn tabs(s: &mut AppState) {
    demo(s);
    let Some(w) = main_workspace(s) else { return };
    let table = w.active_tab;
    w.open_query_tab();
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT status, count(*) FROM orders GROUP BY status");
    }
    w.open_query_tab();
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT * FROM events");
        q.mark_saved();
        q.grid.begin(Vec::new());
    }
    w.open_query_tab();
    if let Some(table) = table {
        w.select(table);
    }
}

/// More tabs than the strip fits, so it scrolls.
fn tab_overflow(s: &mut AppState) {
    demo(s);
    let Some(w) = main_workspace(s) else { return };
    let shown = w.active_tab;
    for _ in 0..24 {
        w.open_query_tab();
    }
    if let Some(shown) = shown {
        w.select(shown);
    }
}

/// Closing an edited tab asks first.
fn close_tab(s: &mut AppState) {
    tabs(s);
    let Some(w) = main_workspace(s) else { return };
    if let Some(edited) = w.tabs.get(1).map(|t| t.id) {
        w.request_close(edited);
    }
}

fn connecting(s: &mut AppState) {
    main_workspace(s);
}

fn unreachable(s: &mut AppState) {
    if let Some(w) = main_workspace(s) {
        w.conn = Conn::Failed("connection refused (os error 61)".into());
    }
}

fn failed(s: &mut AppState) {
    demo(s);
    if let Some(q) = main_workspace(s).and_then(|w| w.active_query_mut()) {
        q.grid.begin(Vec::new());
        q.grid.status = Status::Failed("relation \"order_line\" does not exist".into());
    }
}

fn welcome(s: &mut AppState) {
    if let Some(Role::Workspace(id)) = s.windows.role(MAIN) {
        s.close_workspace(id);
    }
    s.windows.opened(MAIN, Role::Welcome);
    let saved = [
        ("Local shop", "localhost", Some("shop")),
        ("Staging", "staging.example.com", Some("orders")),
        ("Analytics", "10.0.0.12", None),
    ];
    let list = saved
        .into_iter()
        .map(|(name, host, database)| {
            let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
            config.host = host.to_owned();
            config.database = database.map(str::to_owned);
            config
        })
        .collect();
    s.welcome.saved = Saved::Loaded(list);
}

fn main() {
    rune::prewarm_gpu();
    let faces = ui::fonts::for_args(&std::env::args().collect::<Vec<_>>());
    let spec = AppSpec::<AppState> {
        fonts: faces.files,
        families: faces.families,
        min_size: Some(windows::MIN_SIZE),
        on_key: Some(commands::on_key),
        scenes: &[
            ("demo", demo),
            ("tabs", tabs),
            ("tab-overflow", tab_overflow),
            ("close-tab", close_tab),
            ("connecting", connecting),
            ("unreachable", unreachable),
            ("failed", failed),
            ("gallery", |s| s.gallery = true),
            ("welcome", welcome),
        ],
        ..AppSpec::new(
            "Quary",
            windows::SIZE,
            || unreachable!("the state is built by App::init"),
            view::view,
        )
    };
    let app = App::new(spec)
        .srgb_blend(true)
        .chrome(windows::chrome())
        .standard_menus()
        .keep_running()
        .on_focus(windows::on_focus)
        .on_close(windows::on_close)
        .on_reopen(windows::on_reopen);
    let (host, ready) = (Host::new(app.handle()), app.handle());
    let menus = host.clone();
    let app = app.on_frame_drawn(move |rt| menus.sync_menu(&rt.state));
    let source = source();
    app.init(move || {
        let mut state = AppState::new(Some(host));
        match source {
            Some(source) => open_in_main(&mut state, source),
            None => state.windows.opened(MAIN, Role::Welcome),
        }
        state
    })
    .on_ready(move |_| {
        ready.update(|s, tx| {
            tx.instant();
            welcome::load(s);
            if let Some(Role::Workspace(id)) = s.windows.role(MAIN)
                && let Some(w) = s.workspace_mut(id)
            {
                w.connect();
            }
        })
    })
    .run();
}
