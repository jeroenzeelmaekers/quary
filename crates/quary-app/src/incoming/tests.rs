use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use quary_core::connection::{ConnectionStore, DriverKind, Password};
use quary_core::secrets::{MemorySecrets, SecretKind, Secrets};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::*;
use crate::commands as registry;
use crate::welcome::Welcome;
use crate::windows::{MAIN, Role};
use crate::workspace::Workspace;

const SECRET: &str = "generated-test-secret";
const PLIST: &str = include_str!("../../../../packaging/macos/Info.plist");
const SIZE: (f32, f32) = (560.0, 520.0);

fn config(name: &str, database: &str) -> ConnectionConfig {
    let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
    config.host = "localhost".into();
    config.port = Some(1);
    config.user = Some("app".into());
    config.database = Some(database.into());
    config
}

fn store() -> ConnectionStore {
    let mut store = ConnectionStore::new();
    store.create(config("Orders", "orders")).unwrap();
    store.create(config("Billing", "billing")).unwrap();
    store
}

/// The app on its welcome window, with two saved connections and no wait before agreeing.
fn app() -> (AppState, Arc<MemorySecrets>) {
    let secrets = Arc::new(MemorySecrets::new());
    let mut s = AppState::new(None);
    s.welcome = Welcome::with_secrets(secrets.clone());
    s.welcome.saved = Saved::Loaded(store());
    s.windows.opened(MAIN, Role::Welcome);
    s.incoming.guard = Duration::ZERO;
    (s, secrets)
}

fn unknown_url() -> String {
    format!("postgres://app:{SECRET}@localhost:1/elsewhere")
}

fn number(s: &AppState) -> u64 {
    s.incoming.front().expect("a question is shown").number
}

fn refusals(s: &AppState) -> Vec<String> {
    let refused = s.incoming.waiting.iter().find_map(|asked| match &asked.item {
        Item::Refused { why, .. } => Some(why.clone()),
        _ => None,
    });
    refused.unwrap_or_default()
}

/// Whether no window opened on a database and the saved connections are as they were, never used.
fn is_untouched(s: &AppState) -> bool {
    let store = s.welcome.store().expect("the store is loaded");
    let unused = store.connections().iter().all(|config| config.last_used_at.is_none());
    s.workspaces.is_empty() && store.connections().len() == 2 && unused
}

fn active(w: &Workspace) -> (String, String) {
    let tab = w.active().expect("a tab is shown");
    let query = tab.as_query().expect("a query tab is shown");
    assert!(!query.is_running() && query.grid().is_none() && !query.output.has_messages());
    (tab.title.clone(), query.sql.text.clone())
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("quary-incoming-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_unknown_url_connects_only_once_the_user_agrees() {
    let (mut s, _) = app();
    open_link(&mut s, &unknown_url());
    assert!(is_untouched(&s));
    assert!(s.windows.incoming().is_some());
    let asked = number(&s);
    connect(&mut s, asked);
    let [w] = s.workspaces.as_slice() else {
        panic!("one workspace opens");
    };
    assert!(w.source.unsaved.is_some() && w.source.saved_id().is_none());
    assert_eq!(s.windows.current_workspace(), Some(w.id));
    assert!(s.windows.incoming().is_none(), "the last answer closes the window");
    assert_eq!(s.welcome.store().map(|store| store.connections().len()), Some(2));
}

#[test]
fn saying_no_or_closing_the_window_opens_nothing() {
    let (mut s, _) = app();
    open_link(&mut s, &unknown_url());
    let asked = number(&s);
    answered(&mut s, asked);
    assert!(is_untouched(&s) && s.windows.incoming().is_none());

    open_link(&mut s, &unknown_url());
    let again = number(&s);
    assert_ne!(again, asked);
    connect(&mut s, asked);
    assert!(is_untouched(&s), "an answer to a question that is gone does nothing");
    let key = s.windows.incoming().map(str::to_owned).expect("it asks again");
    windows::closed(&mut s, &key, &mut Tx::default());
    connect(&mut s, again);
    assert!(is_untouched(&s) && s.incoming.waiting.is_empty());
}

#[test]
fn a_question_cannot_be_agreed_to_before_it_was_on_screen_for_a_moment() {
    let (mut s, _) = app();
    s.incoming.guard = Duration::from_secs(3_600);
    open_link(&mut s, &unknown_url());
    let asked = number(&s);
    connect(&mut s, asked);
    drawn(&s);
    connect(&mut s, asked);
    assert!(is_untouched(&s) && s.incoming.item(asked).is_some());
    s.incoming.guard = Duration::from_nanos(1);
    std::thread::sleep(Duration::from_millis(1));
    connect(&mut s, asked);
    assert_eq!(s.workspaces.len(), 1);
}

#[test]
fn a_link_that_comes_while_the_app_starts_waits_for_the_saved_connections() {
    let (mut s, secrets) = app();
    let saved = std::mem::take(&mut s.welcome.saved);
    open_link(&mut s, "postgres://app@localhost:1/orders?sslmode=disable");
    let asked = number(&s);
    connect(&mut s, asked);
    assert!(s.workspaces.is_empty() && s.incoming.item(asked).is_some());

    s.welcome.saved = saved;
    let id = s.welcome.store().unwrap().connections()[0].id.clone();
    let secret = Password::new(SECRET);
    secrets.set(&id, SecretKind::DatabasePassword, &secret).unwrap();
    connect(&mut s, asked);
    let source = &s.workspaces[0].source;
    assert_eq!((source.name.as_str(), source.saved_id()), ("Orders", Some(&id)));
    let target = source.target().expect("it connects directly").as_str();
    assert!(target.contains(SECRET), "the saved password is used");
    assert!(!target.contains("sslmode=disable"), "the link's settings are not");
}

#[test]
fn a_link_of_the_app_s_own_opens_a_saved_connection_or_says_there_is_none() {
    let (mut s, _) = app();
    let id = s.welcome.store().unwrap().connections()[1].id.clone();
    open_link(&mut s, &format!("quary://connect?id={id}"));
    assert!(is_untouched(&s));
    let asked = number(&s);
    connect(&mut s, asked);
    assert_eq!(s.workspaces[0].source.saved_id(), Some(&id));

    open_link(&mut s, &format!("quary://connect?id={}", ConnectionId::generate()));
    let Some(Item::Link(link)) = s.incoming.front().map(|asked| &asked.item) else {
        panic!("the link has a question");
    };
    assert!(matches!(find(&s, link), Found::Nothing(_)));
    let asked = number(&s);
    connect(&mut s, asked);
    assert_eq!(s.workspaces.len(), 1);
}

#[test]
fn a_link_to_an_open_workspace_brings_its_window_forward() {
    let (mut s, _) = app();
    let id = s.welcome.store().unwrap().connections()[0].id.clone();
    welcome::connect(&mut s, &id);
    let orders = s.workspaces[0].id;
    let temporary = Source::from_url(&Password::new(unknown_url())).unwrap();
    let elsewhere = windows::open_workspace(&mut s, temporary);
    for (url, expected) in [
        ("postgres://app@localhost:1/orders".to_owned(), orders),
        ("postgres://app@localhost:1/elsewhere".to_owned(), elsewhere),
        (format!("quary://connect?id={id}"), orders),
    ] {
        s.windows.focus(MAIN);
        open_link(&mut s, &url);
        assert_eq!(s.windows.current_workspace(), Some(expected), "{url}");
    }
    assert!(s.incoming.waiting.is_empty() && s.workspaces.len() == 2);
}

#[test]
fn a_link_goes_by_where_a_window_is_connected_and_not_by_what_was_saved_since() {
    let (mut s, _) = app();
    let id = s.welcome.store().unwrap().connections()[0].id.clone();
    welcome::connect(&mut s, &id);
    let orders = s.workspaces[0].id;
    let mut moved = s.welcome.store().unwrap().connection(&id).unwrap().clone();
    moved.host = "staging.example.com".into();
    s.welcome.store_mut().unwrap().update(moved).unwrap();
    for url in [
        "postgres://app@staging.example.com:1/orders".to_owned(),
        format!("quary://connect?id={id}"),
    ] {
        open_link(&mut s, &url);
        assert_eq!(s.incoming.links(), 1, "{url} is another server than the window's");
        cancel_all(&mut s);
    }
    s.windows.focus(MAIN);
    open_link(&mut s, "postgres://app@localhost:1/orders");
    assert_eq!(s.windows.current_workspace(), Some(orders));
    assert!(s.incoming.waiting.is_empty());
}

#[test]
fn a_link_that_adds_no_question_does_not_bring_the_window_forward() {
    let (mut s, _) = app();
    for n in 0..WAITING {
        open_link(&mut s, &format!("postgres://localhost:1/db{n}"));
    }
    open_link(&mut s, "postgres://localhost:port/db");
    s.windows.focus(MAIN);
    for url in [
        "postgres://localhost:1/db0",
        "postgres://localhost:1/more",
        "postgres://localhost:port/db",
    ] {
        open_link(&mut s, url);
        assert_eq!(s.windows.focused(), Some(MAIN), "{url}");
    }
}

#[test]
fn a_question_that_changes_has_to_be_read_again() {
    let (mut s, _) = app();
    let saved = std::mem::take(&mut s.welcome.saved);
    s.incoming.guard = Duration::from_millis(40);
    open_link(&mut s, "postgres://app@localhost:1/orders");
    let asked = number(&s);
    drawn(&s);
    std::thread::sleep(Duration::from_millis(50));
    assert!(can_agree(&s, asked));
    s.welcome.saved = saved;
    assert!(!can_agree(&s, asked), "it asks for a saved connection now");
    s.incoming.guard = Duration::from_secs(3_600);
    drawn(&s);
    assert!(!can_agree(&s, asked));
}

#[test]
fn a_page_that_opens_many_links_gets_a_few_questions_and_one_no_ends_them() {
    let (mut s, _) = app();
    for n in 0..50 {
        open_link(&mut s, &format!("postgres://localhost:1/db{n}"));
        open_link(&mut s, &format!("postgres://localhost:1/db{n}"));
        open_link(&mut s, "postgres://localhost:port/db");
    }
    assert_eq!(s.incoming.links(), WAITING);
    assert_eq!(s.incoming.waiting.len(), WAITING + 1, "the refusals share a question");
    assert_eq!(refusals(&s).len(), 1);
    assert_eq!(s.incoming.ignored, 2 * (50 - WAITING));
    let windows = s.windows.incoming().map(str::to_owned);
    assert_eq!(windows.as_deref(), Some("incoming-1"));
    cancel_all(&mut s);
    assert!(is_untouched(&s) && s.windows.incoming().is_none());
    assert_eq!(s.incoming.ignored, 0);
}

#[test]
fn a_link_that_cannot_open_is_refused_without_repeating_it() {
    for url in [
        format!("postgres://app:{SECRET}@localhost:port/shop"),
        format!("postgres://app:{SECRET}@localhost/shop?hostaddr=192.0.2.1"),
        format!("postgres://app:{SECRET}@localhost/shop?unknown={SECRET}"),
        format!("mysql://app:{SECRET}@localhost/shop?schema={SECRET}"),
        format!("quary://run?sql={SECRET}"),
        format!("https://localhost/{SECRET}"),
        SECRET.to_owned(),
    ] {
        let (mut s, _) = app();
        open_link(&mut s, &url);
        let said = refusals(&s);
        assert!(said.len() == 1 && !said[0].contains(SECRET), "{said:?}");
        assert!(!said[0].contains(".."), "{said:?}");
        assert!(is_untouched(&s));
    }
}

fn press(rt: &mut Runtime<AppState>, key: Key) {
    let mods = Mods::default();
    rt.key(KeyEvent { key, mods });
    frames(rt);
}

fn frames(rt: &mut Runtime<AppState>) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
}

/// The question's window, drawn on the main one.
fn window(url: &str) -> Runtime<AppState> {
    let (mut s, _) = app();
    s.windows.opened(MAIN, Role::Incoming);
    open_link(&mut s, url);
    draw(s, SIZE)
}

fn draw(s: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut rt = Runtime::new(s, crate::view::view, size, Env::new(false, 2.0));
    frames(&mut rt);
    rt
}

/// Whether all of the text that starts with `start` is on screen, no line of it cut off.
fn is_whole(rt: &Runtime<AppState>, start: &str) -> bool {
    let elements = rt.elements();
    let found = elements
        .iter()
        .find(|e| e.text.as_ref().is_some_and(|text| text.starts_with(start)));
    let element = found.unwrap_or_else(|| panic!("nothing starts with {start:?}"));
    let [width, height] = element.text_size.expect("it is text");
    let [_, _, shown_width, shown_height] = element.visible;
    !element.text_cut && width <= shown_width + 1.0 && height <= shown_height + 1.0
}

fn shown(rt: &Runtime<AppState>) -> String {
    let text = rt.elements().into_iter().map(|element| format!("{element:?}"));
    text.collect::<Vec<_>>().join("\n")
}

#[test]
fn the_question_shows_where_a_link_goes_and_never_its_password() {
    let rt = window(&format!(
        "postgres://admin:{SECRET}@db.example.com:6543/shop?sslmode=disable"
    ));
    let shown = shown(&rt);
    for expected in ["db.example.com", "6543", "admin", "shop", "In the link", "TLS is off"] {
        assert!(shown.contains(expected), "{expected} is missing");
    }
    assert!(!shown.contains(SECRET));
    assert!(!format!("{:?}", rt.state.incoming.front().map(|asked| &asked.item)).contains(SECRET));
}

#[test]
fn nothing_the_link_says_can_push_its_own_end_out_of_sight() {
    let host = format!("db.example.com.{}.evil.example", "a".repeat(210));
    assert!(is_whole(&window(&format!("postgres://{host}/shop")), &host));
    let (user, database) = ("u".repeat(39), "d".repeat(39));
    let settings = format!("-c{}", "s".repeat(100));
    let rt = window(&format!("postgres://{user}@localhost/{database}?options={settings}"));
    for value in [user, database, settings] {
        assert!(is_whole(&rt, &value), "{value}");
    }
    let (mut s, _) = app();
    s.windows.opened(MAIN, Role::Incoming);
    let name = format!("{}.exe", "n".repeat(70));
    on_open_files(&mut s, &[PathBuf::from(&name)], &mut Tx::default());
    assert!(is_whole(&draw(s, SIZE), &format!("“{name}”")));
}

#[test]
fn every_warning_and_the_whole_host_are_in_sight_in_the_smallest_window() {
    let (mut s, _) = app();
    scenes::small(&mut s);
    let rt = draw(s, windows::INCOMING_MIN_SIZE);
    let Some(Item::Link(Link::Database(link))) = rt.state.incoming.front().map(|asked| &asked.item) else {
        panic!("the scene asks about a link");
    };
    let warnings = link.warnings();
    assert_eq!(warnings.len(), 4);
    let host = link.config().host.clone();
    for warning in warnings {
        assert!(is_whole(&rt, &warning), "{warning}");
    }
    assert!(is_whole(&rt, &host));
}

#[test]
fn return_and_escape_answer_a_fresh_question_with_no() {
    for key in [Key::Enter, Key::Escape] {
        let mut rt = window(&unknown_url());
        press(&mut rt, key);
        assert!(rt.state.incoming.waiting.is_empty() && is_untouched(&rt.state));
    }
}

#[test]
fn the_connect_button_connects_and_a_second_click_does_not_reach_the_next_question() {
    let mut rt = window(&unknown_url());
    rt.update(|s: &mut AppState, _: &mut Tx| open_link(s, "postgres://localhost:1/next"));
    frames(&mut rt);
    let first = number(&rt.state);
    rt.state.incoming.guard = GUARD;
    let (_, subject, _) = rt.state.incoming.shown.get().expect("it was drawn");
    rt.state
        .incoming
        .shown
        .set(Some((first, subject, Instant::now() - GUARD)));
    rt.click(&format!("incoming/{first}/connect"));
    assert_eq!(rt.state.workspaces.len(), 1);
    rt.state.incoming.guard = Duration::from_secs(3_600);
    frames(&mut rt);
    let next = number(&rt.state);
    rt.click(&format!("incoming/{next}/connect"));
    assert_eq!(rt.state.workspaces.len(), 1);
    assert!(rt.state.incoming.item(next).is_some());
}

#[test]
fn a_sql_file_opens_as_text_in_the_workspace_in_front() {
    let folder = Folder::new();
    let orders = folder.file("orders.sql", "\u{feff}DROP TABLE orders;".as_bytes());
    let report = folder.file("report.SQL", b"SELECT 1;");
    let (mut s, _) = app();
    let behind = windows::open_workspace(&mut s, Source::demo());
    let front = windows::open_workspace(&mut s, Source::demo());
    s.windows.focus(MAIN);
    let tabs = s.workspace(front).unwrap().tabs.len();
    on_open_files(&mut s, &[orders], &mut Tx::default());
    let w = s.workspace(front).unwrap();
    assert_eq!(active(w), ("orders.sql".to_owned(), "DROP TABLE orders;".to_owned()));
    assert_eq!(w.tabs.len(), tabs, "the untouched empty tab is used");
    assert!(!w.active().unwrap().asks_before_closing());
    on_open_files(&mut s, &[report], &mut Tx::default());
    let w = s.workspace(front).unwrap();
    assert_eq!(active(w), ("report.SQL".to_owned(), "SELECT 1;".to_owned()));
    assert_eq!(w.tabs.len(), tabs + 1);
    assert_eq!(s.windows.current_workspace(), Some(front));
    assert_ne!(s.workspace(behind).map(|w| active(w).0), Some("orders.sql".to_owned()));
    assert!(s.incoming.waiting.is_empty());
}

#[test]
fn a_sql_file_without_a_workspace_asks_which_connection_to_open_it_with() {
    let folder = Folder::new();
    let files = ["a.sql", "b.sql"].map(|name| folder.file(name, name.as_bytes()));
    let (mut s, _) = app();
    for file in files {
        on_open_files(&mut s, &[file], &mut Tx::default());
    }
    assert!(is_untouched(&s) && s.incoming.waiting.len() == 1);
    let id = s.welcome.store().unwrap().connections()[1].id.clone();
    let asked = number(&s);
    open_with(&mut s, asked, &id);
    let w = &s.workspaces[0];
    assert_eq!(w.source.saved_id(), Some(&id));
    let titles: Vec<&str> = w.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert!(titles.ends_with(&["a.sql", "b.sql"]), "{titles:?}");
    assert!(s.windows.incoming().is_none());
}

#[test]
fn files_that_wait_open_in_a_workspace_opened_meanwhile() {
    let folder = Folder::new();
    let (mut s, _) = app();
    on_open_files(&mut s, &[folder.file("a.sql", b"SELECT 1")], &mut Tx::default());
    let asked = number(&s);
    let id = windows::open_workspace(&mut s, Source::demo());
    open_in(&mut s, asked, id);
    assert_eq!(s.workspace(id).map(|w| active(w).0), Some("a.sql".to_owned()));
}

#[test]
fn a_file_that_cannot_open_is_named_with_the_reason() {
    let folder = Folder::new();
    let large = folder.0.join("large.sql");
    std::fs::File::create(&large).unwrap().set_len(5_000_001).unwrap();
    for (path, why) in [
        (folder.file("notes.txt", b""), ".sql files"),
        (folder.file("latin.sql", b"\xe9"), "UTF-8"),
        (large, "larger than 5 MB"),
        (folder.0.join("missing.sql"), "gone"),
    ] {
        let (mut s, _) = app();
        on_open_files(&mut s, std::slice::from_ref(&path), &mut Tx::default());
        let said = refusals(&s).join("\n");
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        assert!(said.contains(why) && said.contains(&name), "{said}");
        assert!(!said.contains(&*folder.0.to_string_lossy()), "{said}");
    }
}

#[test]
fn more_files_than_open_at_a_time_are_counted() {
    let folder = Folder::new();
    let name = |n: usize| folder.file(&format!("{n}.sql"), b"SELECT 1");
    let paths: Vec<PathBuf> = (0..FILES + 3).map(name).collect();
    let (mut s, _) = app();
    on_open_files(&mut s, &paths, &mut Tx::default());
    assert!(refusals(&s).join("").starts_with("3 more files"));
    let files = s.incoming.waiting.iter().find_map(|asked| match &asked.item {
        Item::Files(files) => Some(files.len()),
        _ => None,
    });
    assert_eq!(files, Some(FILES));
    on_open_files(&mut s, &[folder.file("late.sql", b"SELECT 2")], &mut Tx::default());
    assert_eq!(s.incoming.ignored, 1);
}

fn launched_again(s: &mut AppState, args: &[&str]) {
    let args = args.iter().map(OsString::from).collect();
    on_open_args(s, LaunchArgs::new(args, None), &mut Tx::default());
}

#[test]
fn a_second_launch_asks_like_a_link_and_brings_the_app_forward() {
    let (mut s, _) = app();
    launched_again(&mut s, &["--url", &unknown_url()]);
    assert!(is_untouched(&s) && s.incoming.links() == 1);
    cancel_all(&mut s);

    launched_again(&mut s, &["--password=generated-test-secret"]);
    let said = refusals(&s).join("\n");
    assert!(!said.contains(SECRET) && !said.contains("usage"), "{said}");
    cancel_all(&mut s);

    launched_again(&mut s, &["--demo"]);
    assert_eq!(s.workspaces.len(), 1);

    s.windows.closed(MAIN);
    let id = s.workspaces[0].id;
    let key = windows::workspace_key(id);
    windows::closed(&mut s, &key, &mut Tx::default());
    let welcome = s
        .windows
        .welcome()
        .map(str::to_owned)
        .expect("the last one brings it back");
    s.windows.closed(&welcome);
    launched_again(&mut s, &[]);
    assert!(s.windows.welcome().is_some());
}

#[test]
fn a_database_file_opens_at_once_and_one_a_second_launch_names_is_asked_about() {
    let folder = Folder::new();
    let (mut s, _) = app();
    let paths = [folder.file("shop.db", b""), folder.file("notes.txt", b"")];
    on_open_files(&mut s, &paths, &mut Tx::default());
    assert_eq!(s.workspaces.len(), 1);
    assert_eq!(s.workspaces[0].source.name, "shop.db");
    assert!(refusals(&s).join("").contains("notes.txt"));

    let (mut s, _) = app();
    let args = LaunchArgs::new(vec!["./shop.db".into()], Some(folder.0.clone()));
    on_open_args(&mut s, args, &mut Tx::default());
    assert!(is_untouched(&s));
    let Some(Item::Link(Link::Database(link))) = s.incoming.front().map(|asked| &asked.item) else {
        panic!("the path has a question");
    };
    let shop = folder.0.join("shop.db");
    assert_eq!(link.config().database.as_deref(), shop.to_str());
}

#[test]
fn close_tab_aims_at_the_question_s_window_and_leaves_the_workspace_s_tabs_alone() {
    let (mut s, _) = app();
    let id = windows::open_workspace(&mut s, Source::demo());
    let tabs = s.workspace(id).map(|w| w.tabs.len());
    open_link(&mut s, &unknown_url());
    let key = s.windows.incoming().map(str::to_owned).expect("it asks");
    assert_eq!(s.windows.current(), Some(key.as_str()));
    let mut tx = Tx::default();
    assert!(registry::invoke(&mut s, "tab.close", &mut tx));
    assert_eq!(s.workspace(id).map(|w| w.tabs.len()), tabs);
    windows::closed(&mut s, &key, &mut tx);
    assert!(s.incoming.waiting.is_empty() && s.windows.incoming().is_none());
    assert_eq!(s.windows.current_workspace(), Some(id));
}

/// The strings of each array under `key` in the bundle's `Info.plist`.
fn declared(key: &str) -> Vec<&'static str> {
    let arrays = PLIST.split(&format!("<key>{key}</key>")).skip(1);
    let inside = arrays.filter_map(|rest| rest.split("</array>").next());
    let strings = inside.flat_map(|array| array.split("<string>").skip(1));
    strings.filter_map(|rest| rest.split("</string>").next()).collect()
}

#[test]
fn every_link_and_file_type_the_bundle_declares_is_handled() {
    let schemes = declared("CFBundleURLSchemes");
    assert_eq!(schemes, ["quary", "postgres", "postgresql", "mysql", "mariadb"]);
    for scheme in schemes {
        let (mut s, _) = app();
        open_link(&mut s, &format!("{scheme}://localhost:1/shop"));
        let said = refusals(&s).join("\n");
        match scheme {
            "quary" => assert!(said.contains("quary://connect?id="), "{said}"),
            _ => assert_eq!((said.as_str(), s.incoming.links()), ("", 1)),
        }
    }
    let extensions = declared("public.filename-extension");
    assert_eq!(extensions, ["sql", "sqlite", "sqlite3", "db", "db3"]);
    for extension in extensions {
        let path = PathBuf::from(format!("shop.{extension}"));
        assert!(is_database(&path) || files::wrong_kind(&path).is_none(), "{extension}");
    }
}
