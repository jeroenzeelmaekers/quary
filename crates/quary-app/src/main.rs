mod commands;
mod commit;
mod connection_form;
mod demo;
mod diagnostics;
mod grid;
mod help;
mod history;
mod keychain;
mod launch;
mod prefs;
mod query_tab;
mod session;
mod settings;
mod sidebar;
mod source;
mod sql_file;
mod state;
mod table_tab;
mod transfer;
mod ui;
mod unsaved;
mod view;
mod welcome;
mod windows;
mod workspace;

use std::sync::{Arc, mpsc};
use std::time::Duration;

use quary_core::connection::Password;
use quary_core::error::DbError;
use quary_core::grid::Status;
use quary_core::split::{Flavor, RunScope};
use rune::{App, AppHandle, AppSpec, QuitCleanup, TextEdit, Tx};

use prefs::{Files, Prefs, Problem};
use query_tab::Outcome;
use session::RunUpdate;
use source::Source;
use state::AppState;
use windows::{Host, MAIN, Role};
use workspace::{Workspace, connection_scenes};

/// The run time the `demo` scene shows, so its snapshot does not change with the machine.
const SCENE_RUN_TIME: Duration = Duration::from_millis(12);

/// What the scenes that show a workspace connect to unless they show the demo.
const SCENE_URL: &str = "postgres://postgres:postgres@localhost:5432/postgres";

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
        Role::Welcome | Role::Settings => None,
    }
}

fn demo(s: &mut AppState) {
    open_in_main(s, Source::demo());
    let Some(w) = main_workspace(s) else { return };
    w.connect();
    let lines = w.tables.iter().find(|t| t.object.name == "order_lines").cloned();
    if let Some(lines) = lines {
        w.open_object_in_new_tab(lines.kind, &lines.object);
    }
    freeze_run_time(w);
}

/// A table without a primary key, on its second page.
fn table(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        table_tab::scenes::paged(w);
        freeze_run_time(w);
    }
}

/// Part of a grid selected, through `scene`.
fn selected(s: &mut AppState, scene: fn(&mut AppState)) {
    demo(s);
    scene(s);
    if let Some(w) = main_workspace(s) {
        freeze_run_time(w);
    }
}

/// The next page of the order lines loading, the page before faded under it.
fn table_loading(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        table_tab::scenes::loading(w);
    }
}

/// The next page of the order lines failed on the server.
fn table_failed(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        table_tab::scenes::failed(w, "canceling statement due to statement timeout");
    }
}

/// A table that holds no rows.
fn table_empty(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        table_tab::scenes::empty(w);
        freeze_run_time(w);
    }
}

/// The order lines filtered or sorted as `scene` says.
fn filtered(s: &mut AppState, scene: fn(&mut Workspace)) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        scene(w);
        freeze_run_time(w);
    }
}

/// The sidebar with both demo schemas open.
fn sidebar(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        sidebar::scenes::populated(w);
    }
}

/// A schema of the sidebar opened while its objects load.
fn sidebar_loading(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        sidebar::scenes::loading(w);
    }
}

/// The sidebar narrowed to the objects whose names match `ord`.
fn sidebar_filtered(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        sidebar::scenes::filtered(w, "ord");
    }
}

/// A filter that matches nothing.
fn sidebar_no_match(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        sidebar::scenes::filtered(w, "invoices");
    }
}

/// A schema of five thousand tables.
fn sidebar_large(s: &mut AppState) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        sidebar::scenes::large(w);
    }
}

/// The demo's data on another connection, as `scene` marks it.
fn connection(s: &mut AppState, scene: fn(&mut Workspace)) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        scene(w);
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
    let running = w.open_query_tab();
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT * FROM events");
        q.mark_saved();
        q.start(running, RunScope::All, Flavor::Postgres);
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

/// Closing the window asks about its edited and its running tab.
fn close_window(s: &mut AppState) {
    tabs(s);
    if let Some(w) = main_workspace(s) {
        w.request_close_window();
    }
}

/// Quitting asks about the tabs of every window.
fn quit(s: &mut AppState) {
    tabs(s);
    let other = s.open(Source::demo());
    if let Some(w) = s.workspace_mut(other) {
        w.source.name = "Shop staging".to_owned();
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("SELECT * FROM products");
        }
    }
    if let Some(id) = main_workspace(s).map(|w| w.id) {
        workspace::ask_to_quit(s, id);
    }
}

/// A three-statement script, with the caret in the second statement.
const SCRIPT: &str = "SELECT count(*) FROM \"public\".\"orders\";\n\n\
SELECT * FROM \"public\".\"products\"\nWHERE note IS NULL;\n\n\
SELECT * FROM \"public\".\"customers\";";

/// Where the caret stands in [`SCRIPT`]: inside its second statement.
const SCRIPT_CARET: usize = 50;

/// A query tab whose editor holds [`SCRIPT`] with the caret in its second statement.
fn script(s: &mut AppState) -> Option<&mut Workspace> {
    demo(s);
    let w = main_workspace(s)?;
    w.open_query_tab();
    let q = w.active_query_mut()?;
    q.sql = TextEdit::new(SCRIPT);
    q.sql.set_caret(SCRIPT_CARET);
    Some(w)
}

/// The statement under the caret ran: its rows, with the NULLs it holds.
fn query(s: &mut AppState) {
    let Some(w) = script(s) else { return };
    w.run_active(RunScope::Current);
    freeze_run_time(w);
}

/// A new window on a database without tables.
fn no_tables(s: &mut AppState) {
    open_in_main(s, Source::demo());
    if let Some(w) = main_workspace(s) {
        w.connect();
        sidebar::scenes::no_tables(w);
    }
}

/// A query that returned no rows.
fn query_no_rows(s: &mut AppState) {
    let Some(w) = script(s) else { return };
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT * FROM products LIMIT 0");
    }
    w.run_active(RunScope::Current);
    freeze_run_time(w);
}

/// The statement under the caret is running, marked in the editor.
fn running(s: &mut AppState) {
    let Some(w) = script(s) else { return };
    let Some(id) = w.active_tab else { return };
    if let Some(q) = w.active_query_mut() {
        q.start(id, RunScope::Current, Flavor::Postgres);
    }
}

/// The row cap stopped reading a result set.
fn capped(s: &mut AppState) {
    let Some(w) = script(s) else { return };
    w.prefs.update(|settings| settings.query_row_cap = 1_000);
    if let Some(q) = w.active_query_mut() {
        q.sql.set_caret(SCRIPT.len());
    }
    w.run_active(RunScope::Current);
    freeze_run_time(w);
}

/// Saving the preferences failed, said above the tabs.
fn save_failed(s: &mut AppState) {
    demo(s);
    s.prefs_problems.push(Problem::saving(
        "settings.json",
        "could not write ~/Library/Application Support/Quary/settings.json: No space left on device (os error 28)",
    ));
}

fn freeze_run_time(w: &mut Workspace) {
    if let Some(table) = w.active_table_mut()
        && table.took.is_some()
    {
        table.took = Some(SCENE_RUN_TIME);
    }
    let Some(q) = w.active_query_mut() else { return };
    if let Some(grid) = q.grid_mut()
        && let Status::Done(took) | Status::Capped(took) = &mut grid.status
    {
        *took = SCENE_RUN_TIME;
    }
    for statement in &mut q.output.statements {
        if let Outcome::Rows { took, .. } | Outcome::Affected(_, took) | Outcome::Ok(took) | Outcome::RolledBack(took) =
            &mut statement.outcome
        {
            *took = SCENE_RUN_TIME;
        }
    }
}

/// The demo's workspace as `scene` leaves it.
fn script_run(s: &mut AppState, scene: fn(&mut Workspace)) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        scene(w);
    }
}

fn connecting(s: &mut AppState) {
    main_workspace(s);
}

/// A connection opened from a URL, with the offer to save it.
fn from_url(s: &mut AppState) {
    welcome::scenes::empty(s);
    if let Ok(source) = Source::from_url(&Password::new(SCENE_URL)) {
        open_in_main(s, source);
    }
}

fn unreachable(s: &mut AppState) {
    if let Some(w) = main_workspace(s) {
        connection_scenes::failed(w);
    }
}

/// A window whose connection is in the state `scene` sets, before it ever opened.
fn before_it_opened(s: &mut AppState, scene: fn(&mut Workspace)) {
    if let Some(w) = main_workspace(s) {
        scene(w);
    }
}

/// The demo, open with a table on screen, when its connection gets into the state `scene` sets.
fn dropped(s: &mut AppState, scene: fn(&mut Workspace)) {
    demo(s);
    if let Some(w) = main_workspace(s) {
        scene(w);
    }
}

fn failed(s: &mut AppState) {
    demo(s);
    let Some(w) = main_workspace(s) else { return };
    let error = DbError::new("relation \"order_line\" does not exist");
    let id = w.open_query_tab();
    let Some(q) = w.active_query_mut() else { return };
    q.sql = TextEdit::new("SELECT * FROM order_line");
    q.mark_saved();
    if let Some(job) = q.start(id, RunScope::All, Flavor::Postgres) {
        q.apply(job.job, RunUpdate::Ended(Err(error)));
    }
}

/// What the command line and `DATABASE_URL` ask for. A command line that asks for nothing Quary
/// can open ends the program, as any command would.
fn opening() -> launch::Opening {
    match launch::opening(rune::extra_args(), std::env::var("DATABASE_URL").ok()) {
        Ok(opening) => opening,
        Err(err) => {
            eprintln!("quary: {err}");
            std::process::exit(2);
        }
    }
}

/// How long quitting waits for what is not written yet.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// The same at a logout, restart or shutdown, which holds up the whole system.
const SESSION_END_WAIT: Duration = Duration::from_millis(500);

/// The files the preferences are kept in, none when this run renders a scene.
fn saved_files() -> Option<Files> {
    if ui::fonts::renders_scene(&std::env::args().collect::<Vec<_>>()) {
        return None;
    }
    prefs::folder().map(|folder| Files::in_folder(&folder))
}

fn open_prefs(app: AppHandle<AppState>, files: Option<Files>) -> Prefs {
    let redraw = app.clone();
    Prefs::open(
        files,
        move || redraw.update(|_, _| {}),
        move |news| app.update(move |s, tx| s.prefs_news(news, tx)),
    )
}

/// Ends what still runs on the servers and writes everything that is not written yet, a number being
/// typed in the settings too. Each request and each kind of file holds a clone of `waiting` until it
/// is done, so the last one dropped says all are.
fn flush_all<T: Clone + Send + 'static>(s: &mut AppState, waiting: T) {
    for workspace in &mut s.workspaces {
        workspace.end_runs();
    }
    s.farewells.hold(waiting.clone());
    s.settings.commit(&s.prefs);
    let (prefs, histories) = (waiting.clone(), waiting.clone());
    s.prefs.flush_then(move || drop(prefs));
    s.histories.flush(move || drop(histories));
    welcome::flush_then(s, move || drop(waiting));
}

/// The app quits, and waits for the servers and the files.
fn on_quit(s: &mut AppState, cleanup: QuitCleanup, _: &mut Tx) {
    flush_all(s, Arc::new(cleanup));
}

/// A logout, restart or shutdown, for which [`on_quit`] is not called and the app ends as soon as
/// this returns: the same, waiting here, and not for long.
fn on_session_end(s: &mut AppState, _: &mut Tx) {
    if rune::session_ending() {
        let (waiting, done) = mpsc::channel::<()>();
        flush_all(s, waiting);
        let _ = done.recv_timeout(SESSION_END_WAIT);
    }
}

/// The app with the hooks its windows and files need. Rune keeps only the last hook of each kind,
/// so whatever else has to be written at quit is added to [`flush_all`].
fn hooked(app: App<AppState>) -> App<AppState> {
    app.on_focus(windows::on_focus)
        .on_close(windows::on_close)
        .on_reopen(windows::on_reopen)
        .on_quit(on_session_end)
        .on_quit_cleanup(QUIT_WAIT, on_quit)
}

/// The app as it starts, on what `opening` asks for, with its preferences in `files`.
fn started(app: App<AppState>, host: Host, opening: launch::Opening, files: Option<Files>) -> App<AppState> {
    let (ready, saved) = (app.handle(), app.handle());
    hooked(app)
        .init(move || {
            let mut state = AppState::new(Some(host));
            state.prefs = open_prefs(saved, files);
            state.welcome.notice = opening.notice;
            match opening.source {
                Some(source) => open_in_main(&mut state, source),
                None => state.windows.opened(MAIN, Role::Welcome),
            }
            state
        })
        .on_ready(move |_| {
            ready.update(|s, tx| {
                tx.instant();
                diagnostics::look_for_crash(s);
                history::start(s);
                welcome::load(s);
                if let Some(Role::Workspace(id)) = s.windows.role(MAIN)
                    && let Some(w) = s.workspace_mut(id)
                {
                    w.connect();
                }
            })
        })
}

fn main() {
    let opening = opening();
    rune::prewarm_gpu();
    let args: Vec<String> = std::env::args().collect();
    diagnostics::start(&args);
    let faces = ui::fonts::for_args(&args);
    let spec = AppSpec::<AppState> {
        fonts: faces.files,
        families: faces.families,
        min_size: Some(windows::MIN_SIZE),
        on_key: Some(commands::on_key),
        scenes: &[
            ("demo", demo),
            ("table", table),
            ("table-loading", table_loading),
            ("table-failed", table_failed),
            ("table-empty", table_empty),
            ("structure", |s| script_run(s, table_tab::structure::scenes::table)),
            ("structure-triggers", |s| {
                script_run(s, table_tab::structure::scenes::triggers)
            }),
            ("structure-view", |s| script_run(s, table_tab::structure::scenes::view)),
            ("structure-loading", |s| {
                script_run(s, table_tab::structure::scenes::loading)
            }),
            ("structure-failed", |s| {
                script_run(s, table_tab::structure::scenes::failed)
            }),
            ("structure-stale", |s| {
                script_run(s, table_tab::structure::scenes::stale)
            }),
            ("structure-empty", |s| {
                script_run(s, table_tab::structure::scenes::empty)
            }),
            ("structure-long", |s| script_run(s, table_tab::structure::scenes::long)),
            ("filter", |s| filtered(s, table_tab::scenes::filtered)),
            ("filter-several", |s| {
                filtered(s, table_tab::scenes::filtered_by_several);
            }),
            ("filter-closed", |s| {
                filtered(s, table_tab::scenes::filtered_with_the_bar_closed);
            }),
            ("filter-sql", |s| filtered(s, table_tab::scenes::filtered_with_sql)),
            ("filter-error", |s| filtered(s, table_tab::scenes::filter_refused)),
            ("grid-range", |s| selected(s, grid::scenes::range)),
            ("grid-rows", |s| selected(s, grid::scenes::rows)),
            ("grid-column", |s| selected(s, grid::scenes::column)),
            ("table-sorted", |s| filtered(s, table_tab::scenes::sorted)),
            ("grid-header-menu", |s| selected(s, grid::scenes::header_menu)),
            ("grid-menu", |s| selected(s, grid::scenes::menu)),
            ("cell-editing", |s| selected(s, table_tab::edit::scenes::editing)),
            ("cell-edited", |s| selected(s, table_tab::edit::scenes::edited)),
            ("cell-read-only", |s| selected(s, table_tab::edit::scenes::read_only)),
            ("commit-preview", |s| selected(s, table_tab::commit::scenes::preview)),
            ("commit-discard", |s| selected(s, table_tab::commit::scenes::discard)),
            ("commit-running", |s| selected(s, table_tab::commit::scenes::running)),
            ("commit-refused", |s| selected(s, table_tab::commit::scenes::refused)),
            ("commit-conflict", |s| selected(s, table_tab::commit::scenes::conflict)),
            ("commit-unknown", |s| selected(s, table_tab::commit::scenes::unknown)),
            ("commit-close", |s| selected(s, table_tab::commit::scenes::close)),
            ("rows-added", |s| selected(s, table_tab::edit::scenes::rows_added)),
            ("rows-deleted", |s| selected(s, table_tab::edit::scenes::rows_deleted)),
            ("rows-mixed", |s| selected(s, table_tab::edit::scenes::rows_mixed)),
            ("cells-pasted", |s| selected(s, table_tab::edit::scenes::cells_pasted)),
            ("paste-refused", |s| selected(s, table_tab::edit::scenes::paste_refused)),
            ("paste-splitting", |s| {
                selected(s, table_tab::edit::scenes::paste_splitting)
            }),
            ("paste-adding", |s| selected(s, table_tab::edit::scenes::paste_adding)),
            ("cell-boolean", |s| selected(s, table_tab::edit::scenes::boolean)),
            ("cell-choosing", |s| selected(s, table_tab::edit::scenes::choosing)),
            ("cell-refused", |s| selected(s, table_tab::edit::scenes::refused)),
            ("cell-reference", |s| selected(s, table_tab::edit::orders::reference)),
            ("cell-large", |s| selected(s, table_tab::edit::orders::large)),
            ("tabs", tabs),
            ("tab-overflow", tab_overflow),
            ("close-tab", close_tab),
            ("close-window", close_window),
            ("quit", quit),
            ("close-tab-transaction", |s| {
                script_run(s, workspace::scenes::close_transaction)
            }),
            ("close-window-transactions", |s| {
                script_run(s, workspace::scenes::close_transactions)
            }),
            ("committing", |s| script_run(s, workspace::scenes::committing)),
            ("not-committed", |s| script_run(s, workspace::scenes::not_committed)),
            ("disconnect", |s| script_run(s, workspace::scenes::disconnect)),
            ("disconnect-unconfirmed", |s| {
                script_run(s, workspace::scenes::unconfirmed)
            }),
            ("sidebar", sidebar),
            ("sidebar-loading", sidebar_loading),
            ("sidebar-filtered", sidebar_filtered),
            ("sidebar-no-match", sidebar_no_match),
            ("sidebar-large", sidebar_large),
            ("workspace-local", |s| connection(s, workspace::scenes::local)),
            ("workspace-production", |s| connection(s, workspace::scenes::production)),
            ("workspace-long-name", |s| connection(s, workspace::scenes::long_name)),
            ("workspace-wide-sidebar", |s| {
                connection(s, workspace::scenes::wide_sidebar)
            }),
            ("connection-info", |s| connection(s, workspace::scenes::info)),
            ("no-tables", no_tables),
            ("connecting", connecting),
            ("from-url", from_url),
            ("unreachable", unreachable),
            ("connecting-tunnel", |s| before_it_opened(s, connection_scenes::tunnel)),
            ("connecting-schema", |s| before_it_opened(s, connection_scenes::schema)),
            ("connecting-cancelled", |s| {
                before_it_opened(s, connection_scenes::cancelled)
            }),
            ("unreachable-query", |s| {
                before_it_opened(s, connection_scenes::failed_with_query)
            }),
            ("reconnecting", |s| dropped(s, connection_scenes::reconnecting)),
            ("connection-lost", |s| dropped(s, connection_scenes::lost)),
            ("failed", failed),
            ("query", query),
            ("query-no-rows", query_no_rows),
            ("running", running),
            ("capped", capped),
            ("save-failed", save_failed),
            ("results", |s| script_run(s, query_tab::scenes::results)),
            ("messages", |s| script_run(s, query_tab::scenes::messages)),
            ("error-position", |s| script_run(s, query_tab::scenes::error_position)),
            ("transaction", |s| script_run(s, query_tab::scenes::transaction)),
            ("sql-file", |s| script_run(s, sql_file::scenes::chosen)),
            ("sql-file-production", |s| script_run(s, sql_file::scenes::production)),
            ("sql-file-running", |s| script_run(s, sql_file::scenes::running)),
            ("sql-file-hidden", |s| script_run(s, sql_file::scenes::hidden)),
            ("sql-file-errors", |s| script_run(s, sql_file::scenes::errors)),
            ("sql-file-copy", |s| script_run(s, sql_file::scenes::copy_failed)),
            ("sql-file-stopped", |s| script_run(s, sql_file::scenes::stopped)),
            ("history", |s| script_run(s, history::scenes::populated)),
            ("history-search", |s| script_run(s, history::scenes::searching)),
            ("history-empty", |s| script_run(s, history::scenes::empty)),
            ("history-clear", |s| script_run(s, history::scenes::clearing)),
            ("suggest-tables", |s| script_run(s, query_tab::scenes::suggest_tables)),
            ("suggest-columns", |s| script_run(s, query_tab::scenes::suggest_columns)),
            ("suggest-join", |s| script_run(s, query_tab::scenes::suggest_join)),
            ("definition", |s| script_run(s, query_tab::definition::scenes::opened)),
            ("definition-changed", |s| {
                script_run(s, query_tab::definition::scenes::changed)
            }),
            ("definition-reconnected", |s| {
                script_run(s, query_tab::definition::scenes::reconnected)
            }),
            ("definition-refused", |s| {
                script_run(s, query_tab::definition::scenes::refused)
            }),
            ("definition-new", |s| script_run(s, query_tab::definition::scenes::new)),
            ("gallery", |s| s.gallery = Some(ui::Gallery::Components)),
            ("cells", |s| s.gallery = Some(ui::Gallery::Cells)),
            ("welcome", welcome::scenes::welcome),
            ("welcome-empty", welcome::scenes::empty),
            ("welcome-first-run", welcome::scenes::first_run),
            ("welcome-search", welcome::scenes::searching),
            ("crash-report", diagnostics::scene),
            ("connection-new", connection_form::scenes::new),
            ("connection-edit", connection_form::scenes::edit),
            ("connection-details", connection_form::scenes::details),
            ("connection-invalid", connection_form::scenes::invalid),
            ("connection-testing", connection_form::scenes::testing),
            ("connection-passed", connection_form::scenes::passed),
            ("connection-failed", connection_form::scenes::failed),
            ("connection-ssh", connection_form::scenes::ssh),
            ("connection-url", connection_form::scenes::from_url),
            ("transfer-export", transfer::scenes::export),
            ("transfer-conflict", transfer::scenes::conflict),
            ("transfer-conflicts", transfer::scenes::many_conflicts),
            ("transfer-imported", transfer::scenes::imported),
            ("transfer-refused", transfer::scenes::refused),
            ("settings-appearance", settings::scenes::appearance),
            ("settings-editor", settings::scenes::editor),
            ("settings-data", settings::scenes::data),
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
        .on_close_request(windows::on_close_request)
        .on_quit_request(windows::on_quit_request);
    let host = Host::new(app.handle());
    let menus = host.clone();
    let app = app.on_frame_drawn(move |rt| menus.frame_drawn(rt));
    started(app, host, opening, saved_files()).run();
}

#[cfg(test)]
mod launch_tests;
