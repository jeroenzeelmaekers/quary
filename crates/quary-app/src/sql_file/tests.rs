use std::path::Path;

use quary_core::error::DbError;
use quary_core::sql_file::{Changes, End, Progress, Report};
use rune::{TextEdit, Tx};

use super::run::Seen;
use super::*;
use crate::commands::{can_run, invoke, is_enabled};
use crate::source::Source;
use crate::windows::{self, on_quit_request};
use crate::workspace::{Closing, Place, Question, Risk};

fn demo() -> AppState {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    s
}

fn workspace(s: &mut AppState) -> &mut Workspace {
    s.current_mut().expect("a workspace is open")
}

/// A file with `sql` in it that is gone after the test.
struct Script(PathBuf);

impl Script {
    fn new(name: &str, sql: &str) -> Script {
        let path = std::env::temp_dir().join(format!("quary-{}-{name}.sql", std::process::id()));
        std::fs::write(&path, sql).expect("the temporary folder is writable");
        Script(path)
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn ran(s: &mut AppState, path: &Path, tx: &mut Tx) -> Report {
    let w = workspace(s);
    w.sql_file.choose(path.to_path_buf());
    w.start_sql_file(tx);
    match &w.sql_file.phase {
        Phase::Ended { report, .. } => report.clone(),
        phase => panic!("the run did not end: {phase:?}"),
    }
}

#[test]
fn a_file_runs_to_its_report_and_leaves_the_tabs_alone() {
    let mut s = demo();
    let script = Script::new("ran", "SELECT 1;\n-- two\nSELECT 2;");
    let mut tx = Tx::default();
    let report = ran(&mut s, &script.0, &mut tx);
    assert_eq!((&report.end, report.statements), (&End::Completed, 2));
    let w = workspace(&mut s);
    assert!(
        w.active_query()
            .is_some_and(|q| q.sql.text.is_empty() && !q.is_running())
    );
    assert!(w.sql_file.stop.is_none());
    assert!(w.sql_file.is_shown);
    w.sql_file.dismiss();
    assert_eq!(w.sql_file.phase, Phase::Idle);
}

#[test]
fn a_file_that_cannot_be_opened_says_so() {
    let mut s = demo();
    let missing = std::env::temp_dir().join("quary-no-such-file.sql");
    let report = ran(&mut s, &missing, &mut Tx::default());
    let End::Stopped(fault) = &report.end else {
        panic!("the run did not stop: {report:?}");
    };
    assert!(fault.error.message.starts_with("The file could not be opened"));
    assert_eq!((report.changes, report.statements), (Changes::Kept, 0));
}

#[test]
fn a_single_transaction_is_left_out_for_a_database_that_cannot_take_it_back() {
    let mut s = demo();
    let script = Script::new("whole", "BEGIN; SELECT 1; COMMIT");
    workspace(&mut s).sql_file.mode = Mode::SingleTransaction;
    let report = ran(&mut s, &script.0, &mut Tx::default());
    assert_eq!(report.end, End::Completed, "the demo has no transactions");
}

#[test]
fn a_shown_sheet_holds_the_other_commands_back_and_a_hidden_run_none() {
    let mut s = demo();
    assert!(can_run(&s, RUN) && !is_enabled(&s, commands::CANCEL));
    scenes::running(workspace(&mut s));
    assert!(!can_run(&s, RUN) && !can_run(&s, "tab.new"));
    assert!(can_run(&s, commands::CANCEL));
    workspace(&mut s).sql_file.dismiss();
    assert!(
        workspace(&mut s).sql_file.is_running(),
        "putting the sheet away stops nothing"
    );
    assert!(can_run(&s, "tab.new"));
    assert!(invoke(&mut s, RUN, &mut Tx::default()));
    assert!(workspace(&mut s).sql_file.is_shown);
}

#[test]
fn cancelling_asks_the_run_to_stop_and_closing_the_workspace_does_too() {
    let mut s = demo();
    scenes::running(workspace(&mut s));
    let stop = Arc::new(Stop::default());
    workspace(&mut s).sql_file.stop = Some(stop.clone());
    assert!(invoke(&mut s, commands::CANCEL, &mut Tx::default()));
    assert!(stop.is_requested());
    assert!(!is_enabled(&s, commands::CANCEL), "it is asked once");
    assert!(workspace(&mut s).sql_file.is_running());

    let stop = Arc::new(Stop::default());
    workspace(&mut s).sql_file.stop = Some(stop.clone());
    s.workspaces.clear();
    assert!(stop.is_requested());
}

#[test]
fn quitting_asks_the_run_to_stop() {
    let mut s = demo();
    scenes::running(workspace(&mut s));
    let stop = Arc::new(Stop::default());
    workspace(&mut s).sql_file.stop = Some(stop.clone());
    workspace(&mut s).end_runs();
    assert!(stop.is_requested());
}

#[test]
fn closing_the_window_or_quitting_asks_while_a_file_runs() {
    let mut s = demo();
    scenes::hidden(workspace(&mut s));
    let mut tx = Tx::default();
    assert!(matches!(on_quit_request(&mut s, &mut tx), rune::QuitResponse::Defer));
    let w = workspace(&mut s);
    assert_eq!(w.cancel_close(), Some(Question::Quit));
    assert_eq!(w.request_close_window(), Closing::Asked);
    let asking = w.confirm.as_ref().expect("the window asks");
    assert_eq!(asking.shown.len(), 1);
    assert_eq!(asking.shown[0].risks, [Risk::FileRunning]);
    w.cancel_close();
    let attempt = match &w.sql_file.phase {
        Phase::Running { attempt, .. } => *attempt,
        phase => panic!("the file is not running: {phase:?}"),
    };
    let report = Report::not_started(DbError::new("connection refused"));
    w.sql_file.receive(attempt, Update::Ended(report));
    assert_eq!(w.request_close_window(), Closing::Window);
}

#[test]
fn closing_the_last_tab_asks_for_the_window_while_a_file_runs() {
    for is_edited in [false, true] {
        let mut s = demo();
        let w = workspace(&mut s);
        if is_edited && let Some(query) = w.active_query_mut() {
            query.sql = TextEdit::new("SELECT 1");
        }
        scenes::hidden(w);
        assert_eq!(w.close_active(), Closing::Asked);
        assert_eq!(w.question(), Some(Question::Window));
        assert_eq!(w.tabs.len(), 1);
        w.cancel_close();
        w.open_query_tab();
        assert_eq!(w.close_active(), Closing::Closed, "the window stays with another tab");
    }
}

#[test]
fn a_run_keeps_the_place_it_started_on() {
    let mut s = demo();
    let w = workspace(&mut s);
    scenes::hidden(w);
    w.source.name = "Elsewhere".into();
    let Phase::Running { place, .. } = &w.sql_file.phase else {
        panic!("the file is not running");
    };
    assert_eq!(place.connection, "Shop");
    assert_eq!(place.environment, Some(quary_core::connection::Environment::Production));
    assert_eq!(place.database.as_deref(), Some("demo"));
}

#[test]
fn progress_is_announced_a_quarter_at_a_time() {
    let mut s = demo();
    let w = workspace(&mut s);
    w.sql_file.choose(PathBuf::from("shop.sql"));
    w.sql_file.step(Event::Start(Place::default()));
    let Phase::Running { attempt, .. } = w.sql_file.phase else {
        panic!("the file is not running");
    };
    let said: Vec<String> = (0..=100)
        .filter_map(|bytes| {
            let seen = Seen {
                progress: Progress {
                    bytes,
                    ..Progress::default()
                },
                total: Some(100),
            };
            w.sql_file.receive(attempt, Update::Progress(seen))
        })
        .collect();
    assert_eq!(
        said,
        ["shop.sql: 25 percent", "shop.sql: 50 percent", "shop.sql: 75 percent"]
    );
}
