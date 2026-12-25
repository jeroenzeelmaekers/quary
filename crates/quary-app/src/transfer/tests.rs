use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use quary_core::connection::{ConnectionConfig, ConnectionStore, DriverKind, Environment, Password};
use quary_core::secrets::{MemorySecrets, SecretKind, Secrets};
use rune::{Color, ElementInfo, Env, Runtime};
use rune_kit::Kit;

use super::commands::{EXPORT, IMPORT};
use super::*;
use crate::commands as registry;
use crate::prefs::Problem;
use crate::source::Source;
use crate::ui::theme::{AA, tests::contrast};
use crate::welcome::{Saved, Welcome};
use crate::windows::{MAIN, MIN_SIZE, Role, SIZE};

const SECRET: &str = "generated-test-secret";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("quary-transfer-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("connections.json")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The welcome window on `store`, with a password in the Keychain for every connection.
fn app(store: ConnectionStore) -> AppState {
    let secrets = MemorySecrets::new();
    for config in store.connections() {
        let password = Password::new(SECRET);
        secrets
            .set(&config.id, SecretKind::DatabasePassword, &password)
            .unwrap();
    }
    let mut s = AppState::new(None);
    s.welcome = Welcome::with_secrets(Arc::new(secrets));
    s.windows.opened(MAIN, Role::Welcome);
    s.welcome.saved = Saved::Loaded(store);
    s.welcome.reselect();
    s
}

fn store() -> ConnectionStore {
    let mut store = ConnectionStore::new();
    for name in ["Orders", "Billing"] {
        let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
        config.host = "localhost".into();
        store.create(config).unwrap();
    }
    store
}

fn hosts(s: &AppState) -> Vec<(String, String)> {
    let store = s.welcome.store().unwrap();
    let pair = |c: &ConnectionConfig| (c.name.clone(), c.host.clone());
    store.connections().iter().map(pair).collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn said(s: &AppState) -> Note {
    s.welcome.transfer.note.clone().expect("it says how it ended")
}

fn export_all(store: ConnectionStore, scratch: &Scratch) {
    let mut s = app(store);
    start_export(&mut s);
    toggle_all(&mut s);
    export_to(&mut s, scratch.file(), None);
    assert!(!said(&s).failed, "{}", said(&s).text);
}

/// Exports two connections, moves the saved Orders to another host and imports the file.
fn import_over_an_edited_connection(scratch: &Scratch) -> AppState {
    let mut store = store();
    export_all(store.clone(), scratch);
    let mut orders = store.connections()[0].clone();
    orders.host = "db.example.com".into();
    store.update(orders).unwrap();
    let mut s = app(store);
    import_from(&mut s, scratch.file());
    s
}

#[test]
fn replacing_a_connection_marks_its_open_window_again() {
    let scratch = Scratch::new();
    let mut store = store();
    let mut orders = store.connections()[0].clone();
    orders.environment = Environment::Production;
    store.update(orders.clone()).unwrap();
    export_all(store.clone(), &scratch);
    orders.environment = Environment::Local;
    store.update(orders.clone()).unwrap();
    let mut s = app(store);
    let window = s.open(Source::saved(&orders, None).unwrap());
    let environment = |s: &AppState| s.workspace(window).and_then(|w| w.source.environment);
    import_from(&mut s, scratch.file());
    assert_eq!(environment(&s), Some(Environment::Local));
    settle(&mut s, OnConflict::Replace);
    assert_eq!(environment(&s), Some(Environment::Production));
}

#[test]
fn the_export_starts_with_the_selected_connection_and_can_take_all_or_none() {
    let mut s = app(store());
    assert!(registry::invoke(&mut s, EXPORT, &mut Tx::default()));
    let ticked = |s: &AppState| s.welcome.transfer.export.as_ref().map(BTreeSet::len);
    assert_eq!(ticked(&s), Some(1));
    toggle_all(&mut s);
    assert_eq!(ticked(&s), Some(2));
    toggle_all(&mut s);
    assert_eq!(ticked(&s), Some(0));
    let id = s.welcome.store().unwrap().connections()[1].id.clone();
    toggle(&mut s, &id);
    assert_eq!(ticked(&s), Some(1));
    for id in [EXPORT, IMPORT, welcome::DELETE, welcome::NEW] {
        assert!(!registry::is_enabled(&s, id), "{id} while the sheet is open");
    }
    close(&mut s);
    assert!(registry::is_enabled(&s, EXPORT) && registry::is_enabled(&s, IMPORT));
}

#[test]
fn an_exported_file_holds_the_ticked_connections_and_no_password() {
    let scratch = Scratch::new();
    let mut s = app(store());
    start_export(&mut s);
    export_to(&mut s, scratch.file(), None);
    let text = std::fs::read_to_string(scratch.file()).unwrap();
    assert!(text.contains("Orders") && !text.contains("Billing"), "{text}");
    assert!(!text.contains(SECRET) && !text.contains("password"), "{text}");
    assert_eq!(said(&s).text, "Exported 1 connection, without passwords.");
    assert!(!s.welcome.transfer.is_asking());
}

#[test]
fn importing_new_connections_adds_them_without_asking() {
    let scratch = Scratch::new();
    export_all(store(), &scratch);
    let mut s = app(ConnectionStore::new());
    import_from(&mut s, scratch.file());
    assert!(!s.welcome.transfer.is_asking());
    assert_eq!(hosts(&s), pairs(&[("Orders", "localhost"), ("Billing", "localhost")]));
    assert_eq!(said(&s).text, "2 connections added.");
    import_from(&mut s, scratch.file());
    assert_eq!(said(&s).text, "2 connections already saved.");
}

#[test]
fn an_import_never_overwrites_a_saved_connection_without_asking() {
    let scratch = Scratch::new();
    let mut s = import_over_an_edited_connection(&scratch);
    let before = pairs(&[("Orders", "db.example.com"), ("Billing", "localhost")]);
    assert!(s.welcome.transfer.import.is_some(), "it asks");
    assert_eq!(hosts(&s), before);
    close(&mut s);
    assert_eq!(hosts(&s), before, "cancelling changes nothing");
    import_from(&mut s, scratch.file());
    settle(&mut s, OnConflict::KeepSaved);
    assert_eq!(hosts(&s), before);
}

#[test]
fn an_import_replaces_or_keeps_both_once_told_to() {
    let scratch = Scratch::new();
    let mut s = import_over_an_edited_connection(&scratch);
    settle(&mut s, OnConflict::Replace);
    assert_eq!(hosts(&s), pairs(&[("Orders", "localhost"), ("Billing", "localhost")]));
    let mut s = import_over_an_edited_connection(&scratch);
    settle(&mut s, OnConflict::KeepBoth);
    let both = [
        ("Orders", "db.example.com"),
        ("Billing", "localhost"),
        ("Orders (imported)", "localhost"),
    ];
    assert_eq!(hosts(&s), pairs(&both));
    assert_eq!(said(&s).text, "1 connection added, 1 connection already saved.");
}

#[test]
fn a_file_that_does_not_read_says_so_and_changes_nothing() {
    let scratch = Scratch::new();
    std::fs::write(scratch.file(), "not json").unwrap();
    let mut s = app(store());
    for path in [scratch.file(), scratch.0.join("missing.json")] {
        import_from(&mut s, path);
        assert!(said(&s).failed);
        assert_eq!(hosts(&s), pairs(&[("Orders", "localhost"), ("Billing", "localhost")]));
    }
}

#[test]
fn an_export_is_not_written_over_the_store_itself() {
    let scratch = Scratch::new();
    std::fs::write(scratch.file(), "what is saved").unwrap();
    let link = scratch.0.join("link.json");
    std::os::unix::fs::symlink(scratch.file(), &link).unwrap();
    for path in [scratch.file(), link] {
        let mut s = app(store());
        start_export(&mut s);
        export_to(&mut s, path, Some(&scratch.file()));
        assert!(said(&s).failed, "{}", said(&s).text);
        assert_eq!(std::fs::read_to_string(scratch.file()).unwrap(), "what is saved");
    }
}

#[test]
fn only_a_regular_file_is_read_and_a_pipe_is_not_waited_for() {
    let scratch = Scratch::new();
    let pipe = scratch.0.join("pipe.json");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    for path in [pipe, PathBuf::from("/dev/zero"), scratch.0.clone()] {
        let (done, answer) = std::sync::mpsc::channel();
        let file = path.clone();
        std::thread::spawn(move || done.send(read(&file)));
        let answer = answer.recv_timeout(std::time::Duration::from_secs(10));
        let why = answer.expect("it answers at once").unwrap_err();
        assert_eq!(why, "it is not a regular file", "{}", path.display());
    }
}

#[test]
fn an_export_that_is_refused_names_the_connection() {
    let scratch = Scratch::new();
    let mut file: serde_json::Value = serde_json::from_slice(&store().to_bytes().unwrap()).unwrap();
    file["connections"][1]["options"] = serde_json::json!({ "hostaddr": "127.0.0.1" });
    let mut s = app(ConnectionStore::from_bytes(&serde_json::to_vec(&file).unwrap()).unwrap());
    start_export(&mut s);
    toggle_all(&mut s);
    export_to(&mut s, scratch.file(), None);
    let Note { text, failed } = said(&s);
    assert!(
        failed && text.contains("“Billing”") && text.contains("hostaddr"),
        "{text}"
    );
    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!scratch.file().exists());
}

#[test]
fn a_file_over_the_limit_is_not_imported() {
    let scratch = Scratch::new();
    let file = File::create(scratch.file()).unwrap();
    file.set_len(Import::MAX_BYTES as u64 + 1).unwrap();
    let mut s = app(store());
    import_from(&mut s, scratch.file());
    assert!(
        said(&s).failed && said(&s).text.contains("larger than 1 MB"),
        "{}",
        said(&s).text
    );
}

#[test]
fn an_answer_to_an_outdated_question_asks_again_and_loses_no_edit() {
    let scratch = Scratch::new();
    let mut s = import_over_an_edited_connection(&scratch);
    let store = s.welcome.store_mut().unwrap();
    let mut billing = store.connections()[1].clone();
    billing.host = "billing.example.com".into();
    store.update(billing).unwrap();
    settle(&mut s, OnConflict::Replace);
    let asked = s.welcome.transfer.import.as_ref().expect("it asks again");
    assert_eq!(asked.conflicts().len(), 2);
    let edited = [("Orders", "db.example.com"), ("Billing", "billing.example.com")];
    assert_eq!(hosts(&s), pairs(&edited));
}

type Scene = fn(&mut AppState);

/// The elements of the window `scene` prepares, once its sheet has finished opening.
fn drawn(scene: Scene, dark: bool, size: (f32, f32)) -> Vec<ElementInfo> {
    let mut s = AppState::new(None);
    scene(&mut s);
    let mut rt = Runtime::new(s, crate::view::view, size, Env::new(dark, 2.0));
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    rt.elements()
}

/// The element at `at` and those around it, from the inside out.
fn outwards(all: &[ElementInfo], at: usize) -> impl Iterator<Item = &ElementInfo> {
    std::iter::successors(Some(at), move |&at| all[at].parent).map(move |at| &all[at])
}

#[test]
fn every_text_of_an_export_or_an_import_is_readable_in_light_and_dark() {
    let scenes: [(Scene, &str); 5] = [
        (scenes::export, "All connections"),
        (scenes::conflict, "Local shop"),
        (scenes::many_conflicts, "Shop 2"),
        (scenes::imported, "2 connections added, 1 connection kept as saved."),
        (scenes::refused, "Nothing was imported"),
    ];
    for ((scene, expected), dark) in scenes.into_iter().flat_map(|scene| [(scene, false), (scene, true)]) {
        let all = drawn(scene, dark, SIZE);
        let page = Kit::neutral(dark).c.bg_base;
        let mut read = Vec::new();
        for (at, element) in all.iter().enumerate() {
            let shown = element.text.as_deref().unwrap_or_default();
            if shown.is_empty() || element.disabled || !element.path.contains("transfer%2F") {
                continue;
            }
            let colour: Color = element.text_color.unwrap_or_else(|| panic!("{shown} has no colour"));
            let mut fills = outwards(&all, at).filter_map(|element| element.effective_fill);
            let surface = fills.find(|fill| fill.a > 0.99).unwrap_or(page);
            let on_button = outwards(&all, at).any(|element| element.role == "button");
            let least = if on_button { 3.0 } else { AA };
            let ratio = contrast(colour, surface);
            assert!(ratio >= least, "dark {dark}: {ratio:.2} for {shown}");
            read.push(shown);
        }
        assert!(
            read.iter().any(|text| text.starts_with(expected)),
            "{expected} is not among {read:?}"
        );
    }
}

fn every_message(s: &mut AppState) {
    scenes::refused(s);
    s.welcome.notice = Some("The connections could not be saved, for a reason that takes a while. ".repeat(8));
    s.prefs_problems.push(Problem::saving("settings.json", "disk full"));
}

fn older_notice(s: &mut AppState) {
    crate::welcome::scenes::welcome(s);
    s.welcome.notice = Some("Quary cannot open SQLite databases yet. ".repeat(3));
}

#[test]
fn messages_above_the_list_leave_its_buttons_on_screen_and_line_up_with_the_search() {
    let cases: [(Scene, &str); 4] = [
        (scenes::imported, "transfer/note"),
        (scenes::refused, "transfer/note"),
        (older_notice, "welcome/notice"),
        (every_message, "welcome/prefs"),
    ];
    for ((scene, message), size) in cases.into_iter().flat_map(|case| [(case, SIZE), (case, MIN_SIZE)]) {
        let all = drawn(scene, false, size);
        let find = |key: &str| {
            let found = all.iter().find(|element| element.key.as_deref() == Some(key));
            found.unwrap_or_else(|| panic!("{key} is not drawn"))
        };
        for key in ["welcome/search", "welcome/new", "welcome/demo"] {
            let element = find(key);
            let [_, y, _, height] = element.rect;
            let bottom = y + height;
            assert!(height > 16.0 && bottom <= size.1, "{key} ends at {bottom} in {size:?}");
            let cut = element
                .rect
                .iter()
                .zip(element.visible)
                .any(|(a, b)| (a - b).abs() > 0.5);
            assert!(!cut, "{key} is cut in {size:?}");
        }
        let list = find("sidebar-scroll").rect;
        assert!(list[3] > 60.0, "the list is {} high in {size:?}", list[3]);
        let (message, search) = (find(message).rect, find("welcome/search").rect);
        assert!((message[0] - search[0]).abs() < 0.5, "{message:?} beside {search:?}");
        assert!(message[1] < search[1], "the message is above the search");
    }
}
