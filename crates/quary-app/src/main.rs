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
mod workspace;

use std::time::Duration;

use quary_core::grid::Status;
use rune::{App, AppSpec, Chrome};

use source::Source;
use state::AppState;
use workspace::Conn;

/// The run time the `demo` scene shows, so its snapshot does not change with the machine.
const SCENE_RUN_TIME: Duration = Duration::from_millis(12);

const DEFAULT_URL: &str = "postgres://postgres:postgres@localhost:5432/postgres";

/// `--demo` for generated data, else `--url <url>`, `DATABASE_URL`, or a local default.
fn source() -> Source {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--demo") {
        return Source::demo();
    }
    let flag = args
        .iter()
        .position(|a| a == "--url")
        .and_then(|at| args.get(at + 1))
        .cloned();
    Source::postgres(
        flag.or_else(|| std::env::var("DATABASE_URL").ok())
            .unwrap_or_else(|| DEFAULT_URL.to_owned()),
    )
}

fn demo(s: &mut AppState) {
    let Some(w) = s.front_mut() else { return };
    w.source = Source::demo();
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

fn unreachable(s: &mut AppState) {
    if let Some(w) = s.front_mut() {
        w.conn = Conn::Failed("connection refused (os error 61)".into());
    }
}

fn failed(s: &mut AppState) {
    demo(s);
    if let Some(q) = s.front_mut().and_then(|w| w.active_query_mut()) {
        q.grid.begin(Vec::new());
        q.grid.status = Status::Failed("relation \"order_line\" does not exist".into());
    }
}

fn main() {
    rune::prewarm_gpu();
    let faces = ui::fonts::for_args(&std::env::args().collect::<Vec<_>>());
    let spec = AppSpec::<AppState> {
        fonts: faces.files,
        families: faces.families,
        min_size: Some((720.0, 420.0)),
        on_key: Some(commands::on_key),
        scenes: &[
            ("demo", demo),
            ("connecting", |_| {}),
            ("unreachable", unreachable),
            ("failed", failed),
            ("gallery", |s| s.gallery = true),
        ],
        ..AppSpec::new(
            "Quary",
            (1180.0, 720.0),
            || unreachable!("the state is built by App::init"),
            view::view,
        )
    };
    let chrome = Chrome {
        full_size_content: true,
        traffic_lights: None,
        drag_regions: true,
    };
    let app = App::new(spec).srgb_blend(true).chrome(chrome).standard_menus();
    let (handle, ready, menus) = (app.handle(), app.handle(), app.handle());
    let mut menu = commands::MenuSync::default();
    let app = app.on_frame_drawn(move |rt| menu.sync(&rt.state, &menus));
    let source = source();
    app.init(move || {
        let mut state = AppState::new(Some(handle));
        state.open(source);
        state
    })
    .on_ready(move |_| {
        ready.update(|s, tx| {
            tx.instant();
            if let Some(w) = s.front_mut() {
                w.connect();
            }
        })
    })
    .run();
}
