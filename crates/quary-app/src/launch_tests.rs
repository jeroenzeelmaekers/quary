//! The app as `main` starts it, on Rune's headless runtime: the files it reads and what it
//! writes before it ends.

use std::path::PathBuf;

use quary_core::connection::ConnectionStore;
use quary_core::storage::{MemoryStorage, Storage, StorageError};
use rune::{Env, QuitCleanupStatus, QuitReason, Runtime};

use super::*;
use crate::welcome::Saved;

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
