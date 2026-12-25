//! The app as `main` starts it, on Rune's headless runtime: the files it reads and what it
//! writes before it ends.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use quary_core::connection::ConnectionStore;
use quary_core::driver::{DISCONNECT_LIMIT, Disconnected};
use quary_core::storage::{MemoryStorage, Storage, StorageError};
use rune::{Env, QuitCleanupStatus, QuitReason, Runtime};

use super::*;
use crate::session::Report;
use crate::session::fake::Server;
use crate::welcome::Saved;
use crate::workspace::Workspace;
use crate::workspace::disconnect_tests::{silent, wait_before_commit, wait_in_transaction};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("quary-app-launch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("{error}"));
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn launch(files: Option<Files>) -> Runtime<AppState> {
    let spec = AppSpec::new("Quary", windows::SIZE, || AppState::new(None), view::view);
    let app = App::new(spec).keep_running();
    let host = Host::new(app.handle());
    started(app, host, launch::Opening::default(), files).headless_runtime(windows::SIZE, Env::new(false, 2.0))
}

/// Lets worker threads run until `done`, moving the app's own clock too little for quitting to
/// time out.
fn wait(rt: &mut Runtime<AppState>, done: impl Fn(&Runtime<AppState>) -> bool) {
    for _ in 0..2_000 {
        if done(rt) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.001);
    }
    panic!("nothing happened in ten seconds");
}

fn quit(rt: &mut Runtime<AppState>, reason: QuitReason) {
    rt.request_quit(reason);
    if reason == QuitReason::User {
        wait(rt, |rt| rt.quit_cleanup_status() != QuitCleanupStatus::Waiting);
        assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::Completed);
    }
}

fn settings_survive(name: &str, reason: QuitReason) {
    let folder = Folder::new(name);
    let settings = r#"{"version": 1, "table_page_size": 250}"#;
    std::fs::write(folder.0.join("settings.json"), settings).unwrap_or_else(|error| panic!("{error}"));

    let mut first = launch(Some(Files::in_folder(&folder.0)));
    wait(&mut first, |rt| rt.state.prefs.is_loaded());
    assert_eq!(first.state.prefs.get().table_page_size, 250);
    first.state.prefs.update(|settings| settings.query_row_cap = 5_000);
    quit(&mut first, reason);

    let mut second = launch(Some(Files::in_folder(&folder.0)));
    wait(&mut second, |rt| rt.state.prefs.is_loaded());
    let settings = second.state.prefs.get();
    assert_eq!((settings.table_page_size, settings.query_row_cap), (250, 5_000));
}

#[test]
fn settings_changed_just_before_quitting_are_there_after_a_restart() {
    settings_survive("quit", QuitReason::User);
}

#[test]
fn settings_changed_just_before_a_logout_are_there_after_a_restart() {
    settings_survive("logout", QuitReason::SessionEnd);
}

/// A disk that takes a while.
#[derive(Default)]
struct Slow(MemoryStorage);

impl Storage for Slow {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        self.0.read()
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        std::thread::sleep(Duration::from_millis(50));
        self.0.write(bytes)
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        self.0.set_aside()
    }
}

#[test]
fn ending_the_app_waits_for_the_connections_being_written() {
    for reason in [QuitReason::User, QuitReason::SessionEnd] {
        let mut rt = launch(None);
        let storage = Arc::new(Slow::default());
        let mut store = ConnectionStore::new();
        store.create_group("Team");
        rt.state.welcome.storage = Some(storage.clone());
        rt.state.welcome.saved = Saved::Loaded(store.clone());
        welcome::persist(&mut rt.state);
        quit(&mut rt, reason);
        assert_eq!(storage.0.writes(), 1);
        assert_eq!(ConnectionStore::load(storage.as_ref()), Ok(store));
    }
}

type Waits = fn(&mut Workspace, &Arc<Server>) -> Receiver<Report>;

/// The app with a statement waiting inside a transaction on `server`, as `waits` leaves it.
fn waiting_on(server: &Arc<Server>, waits: Waits) -> Runtime<AppState> {
    let mut rt = launch(None);
    let id = rt.state.open(server.source());
    let w = rt.state.workspace_mut(id).expect("it was just opened");
    waits(w, server);
    rt
}

#[test]
fn quitting_waits_until_the_server_was_told_to_end_a_transaction() {
    assert!(DISCONNECT_LIMIT < QUIT_WAIT, "what is not confirmed is logged first");
    for waits in [wait_in_transaction as Waits, wait_before_commit] {
        let server = silent();
        let mut rt = waiting_on(&server, waits);
        rt.request_quit(QuitReason::User);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(5));
            rt.frame(0.001);
        }
        assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::Waiting);
        server.answer_disconnects(Disconnected::Ended);
        wait(&mut rt, |rt| rt.quit_cleanup_status() != QuitCleanupStatus::Waiting);
        assert_eq!(rt.quit_cleanup_status(), QuitCleanupStatus::Completed);
    }
}

#[test]
fn a_logout_waits_only_briefly_for_a_server_that_does_not_answer() {
    let server = silent();
    let mut rt = waiting_on(&server, wait_in_transaction);
    let asked = Instant::now();
    rt.request_quit(QuitReason::SessionEnd);
    let took = asked.elapsed();
    assert_eq!(server.state().unanswered.len(), 1);
    assert!(took >= SESSION_END_WAIT && took < SESSION_END_WAIT * 4, "{took:?}");
}

/// The app as it starts with all its files in `folder`, once it has read them.
fn started_in(folder: &Folder) -> Runtime<AppState> {
    let mut rt = launch(Some(Files::in_folder(&folder.0)));
    wait(&mut rt, |rt| {
        rt.state.prefs.is_loaded() && rt.state.welcome.saved != Saved::Loading
    });
    let path = folder.0.clone();
    rt.update(move |s, _| {
        s.welcome.saved = Saved::Loading;
        welcome::load_from(s, Some(path));
    });
    wait(&mut rt, |rt| rt.state.welcome.saved != Saved::Loading);
    rt
}

fn files_in(folder: &Folder) -> Vec<String> {
    let entries = std::fs::read_dir(&folder.0).unwrap_or_else(|error| panic!("{error}"));
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_first_run_without_an_answer_writes_no_file() {
    let folder = Folder::new("first-run");
    let mut rt = started_in(&folder);
    assert!(rt.state.welcome.first_run && rt.state.prefs.shows_intro());
    quit(&mut rt, QuitReason::User);
    assert_eq!(files_in(&folder), Vec::<String>::new());
}

#[test]
fn opening_the_demo_is_remembered_as_the_answer_after_a_restart() {
    let folder = Folder::new("demo-opened");
    let mut first = started_in(&folder);
    first.update(|s, tx| {
        s.diagnostics.crash = None;
        assert!(commands::invoke(s, welcome::DEMO, tx));
    });
    quit(&mut first, QuitReason::User);
    assert_eq!(files_in(&folder), ["ui-state.json"]);

    let second = started_in(&folder);
    assert!(second.state.welcome.first_run, "no connection was saved");
    assert!(!second.state.prefs.shows_intro());
}
