mod demo;
mod source;
mod state;
mod view;

use quary_core::grid::Status;
use rune::{App, AppSpec, Chrome};

use source::Source;
use state::{Conn, State};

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

fn demo(s: &mut State) {
    s.source = Source::demo();
    s.connect();
    let lines = s
        .tables
        .iter()
        .position(|t| t.object.name == "order_lines")
        .unwrap_or(0);
    s.open_table(lines);
}

fn main() {
    rune::prewarm_gpu();
    let spec = AppSpec::<State> {
        families: ("System Font", "ui-monospace"),
        min_size: Some((720.0, 420.0)),
        on_key: Some(view::on_key),
        scenes: &[
            ("demo", demo),
            ("connecting", |_| {}),
            ("unreachable", |s| {
                s.conn = Conn::Failed("connection refused (os error 61)".into())
            }),
            ("failed", |s| {
                demo(s);
                s.grid.begin(Vec::new());
                s.grid.status = Status::Failed("relation \"order_line\" does not exist".into());
            }),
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
    let (handle, ready) = (app.handle(), app.handle());
    let source = source();
    app.init(move || State::new(source, Some(handle)))
        .on_ready(move |_| {
            ready.update(|s, tx| {
                tx.instant();
                s.connect();
            })
        })
        .run();
}
