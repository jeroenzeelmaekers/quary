use std::fs;
use std::path::PathBuf;

use quary_core::connection::{ConnectionConfig, ConnectionId, ConnectionStore, DriverKind, Timestamp};
use quary_core::driver::{Finish, Transaction};
use quary_core::error::DbError;
use quary_core::history::{Entry, LEFT_OUT};
use quary_core::split::{Flavor, RunScope};
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, QuitReason};

use super::commands::{CLEAR, DELETE, INSERT, OPEN, RECORD, TOGGLE};
use super::journal::Keeping;
use super::listing::Line;
use super::*;
use crate::commands as registry;
use crate::query_tab::Output;
use crate::source::Source;
use crate::welcome::Saved;
use crate::windows;

/// A folder of its own for one test, deleted with it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("quary-app-history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Folder(path)
    }

    fn file(&self, id: &ConnectionId) -> PathBuf {
        self.0.join("history").join(format!("{id}.jsonl"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn entry(sql: &str) -> Entry {
    Entry::new(Timestamp::from_unix_millis(1), sql)
}

/// The SQL of every entry, newest first.
fn sql(journal: &Journal) -> Vec<String> {
    let shared = journal.lock();
    let records = shared.ledger.history().search("");
    records.map(|record| record.entry.sql.clone()).collect()
}

fn demo() -> AppState {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    s
}

/// The demo's data opened as the saved connection `id`.
fn saved(s: &mut AppState, id: &ConnectionId) -> WorkspaceId {
    let mut config = ConnectionConfig::new("Demo", DriverKind::Postgres);
    config.id = id.clone();
    let mut source = Source::demo();
    source.become_saved(&config);
    windows::open_workspace(s, source)
}

fn front(s: &mut AppState) -> &mut Workspace {
    s.current_mut().expect("a workspace is in front")
}

fn run(s: &mut AppState, sql: &str) {
    let w = front(s);
    if let Some(query) = w.active_query_mut() {
        query.sql = TextEdit::new(sql);
    }
    w.run_active(RunScope::All);
}

fn invoke(s: &mut AppState, id: &str) -> bool {
    registry::invoke(s, id, &mut Tx::default())
}

fn editor(s: &mut AppState) -> String {
    let query = front(s).active_query().expect("a query tab is in front");
    query.sql.text.clone()
}

#[test]
fn every_statement_of_a_run_is_recorded_with_its_rows_and_database() {
    let mut s = demo();
    run(&mut s, "SELECT 1;\nSELECT * FROM \"public\".\"products\";");
    let journal = front(&mut s).history.journal.clone();
    assert_eq!(sql(&journal).len(), 2);
    let shared = journal.lock();
    let newest = shared.ledger.history().search("").next().expect("it is listed");
    assert!(newest.entry.sql.starts_with("SELECT * FROM \"public\".\"products\""));
    assert_eq!(newest.entry.rows, Some(480));
    assert_eq!(newest.entry.database.as_deref(), Some("demo"));
    assert_eq!(newest.entry.error, None);
}

#[test]
fn opening_a_table_records_nothing() {
    let mut s = demo();
    front(&mut s).open_table(0);
    assert!(front(&mut s).history.journal.is_empty());
}

/// What a run of `SELECT 1; SELECT 2` leaves for the history once `drive` took it that far.
fn noted(drive: fn(&mut Output)) -> Vec<Entry> {
    let mut output = Output::default();
    output.start("SELECT 1; SELECT 2".into(), 0, vec![(0..8, false), (10..18, false)]);
    drive(&mut output);
    output.take_ran()
}

#[test]
fn a_statement_is_noted_once_however_it_ends_and_not_when_it_never_ran() {
    let failed = noted(|output| {
        output.statement(0);
        output.failed(DbError::new("boom"));
        output.ended(Ok(()));
    });
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].sql, "SELECT 1");
    assert_eq!(failed[0].error.as_deref(), Some("boom"));

    let stopped = noted(|output| {
        output.statement(0);
        output.cancel();
    });
    assert_eq!(stopped.len(), 1);
    assert!(stopped[0].cancelled);

    let resent = noted(|output| {
        output.statement(0);
        output.statement(0);
        output.finished(Finish::Done(std::time::Duration::from_millis(7)));
    });
    assert_eq!(resent.iter().map(|entry| entry.took_ms).collect::<Vec<_>>(), [7]);

    let refused = noted(|output| output.ended(Err(DbError::new("connection refused"))));
    assert!(refused.is_empty());

    let lost = noted(|output| {
        output.statement(0);
        output.finished(Finish::Done(std::time::Duration::ZERO));
        output.statement(1);
        output.ended(Err(DbError::new("connection lost")));
    });
    let errors: Vec<Option<&str>> = lost.iter().map(|entry| entry.error.as_deref()).collect();
    assert_eq!(errors, [None, Some("connection lost")]);
}

#[test]
fn a_rolled_back_commit_and_a_capped_result_are_noted_as_what_they_were() {
    let took = std::time::Duration::from_millis(3);
    let rolled_back = noted(|output| {
        output.statement(0);
        output.finished(Finish::RolledBack(std::time::Duration::from_millis(3)));
    });
    assert!(rolled_back[0].rolled_back && !rolled_back[0].cancelled);
    let mut output = Output::default();
    output.start("SELECT 1".into(), 0, vec![(0..8, false)]);
    output.statement(0);
    output.begin(Vec::new());
    output.rows(vec![Vec::new().into_boxed_slice(); 2]);
    output.finished(Finish::Capped(took));
    let capped = output.take_ran();
    assert!(capped[0].capped && !capped[0].rolled_back);

    let journal = Journal::in_memory();
    journal.record(capped[0].clone());
    journal.record(rolled_back[0].clone());
    let shared = journal.lock();
    let listing = Listing::new(shared.ledger.history(), "", Clock::Stopped(0));
    let details: Vec<&str> = listing
        .lines
        .iter()
        .filter_map(|line| match line {
            Line::Entry(item) => Some(item.detail.as_str()),
            Line::Day { .. } => None,
        })
        .collect();
    assert_eq!(details, ["Rolled back · 3 ms", "3 ms · First 2 rows"]);
}

#[test]
fn a_statement_run_before_the_server_named_its_database_has_the_one_asked_for() {
    let mut source = Source::demo();
    source.database = Some("asked".to_owned());
    let mut w = Workspace::new(WorkspaceId(7), source, None);
    if let Some(query) = w.active_query_mut() {
        query.sql = TextEdit::new("SELECT 1");
    }
    w.run_active(RunScope::All);
    let shared = w.history.journal.lock();
    let newest = shared.ledger.history().search("").next().expect("it is listed");
    assert_eq!(newest.entry.database.as_deref(), Some("asked"));
}

/// Leaves `sql` running in the query in front.
fn leave_running(s: &mut AppState, sql: &str) {
    let w = front(s);
    let tab = w.active_tab.expect("a tab is open");
    if let Some(query) = w.active_query_mut() {
        query.sql = TextEdit::new(sql);
        query.start(tab, RunScope::All, Flavor::Postgres);
        query.output.statement(0);
    }
}

/// The lines of the file of `id`, as entries.
fn written(folder: &Folder, id: &ConnectionId) -> Vec<Entry> {
    let file = quary_core::history::HistoryFile::new(&folder.0, id);
    file.read().expect("the file reads").entries
}

#[test]
fn closing_a_tab_records_the_statement_it_stops() {
    let mut s = demo();
    leave_running(&mut s, "SELECT * FROM events");
    let w = front(&mut s);
    let journal = w.history.journal.clone();
    let tab = w.active_tab.expect("a tab is open");
    w.close_tab(tab);
    assert_eq!(sql(&journal), ["SELECT * FROM events"]);
}

#[test]
fn closing_a_tab_with_an_open_transaction_records_the_statement_it_ends() {
    let mut s = demo();
    leave_running(&mut s, "UPDATE events SET seen = true");
    let w = front(&mut s);
    let journal = w.history.journal.clone();
    let tab = w.active_tab.expect("a tab is open");
    w.active_query_mut().expect("a query is in front").transaction = Transaction::Open;
    w.close_tab(tab);
    let shared = journal.lock();
    let ended = shared.ledger.history().search("").next().expect("it is listed");
    assert!(ended.entry.cancelled);
}

#[test]
fn connecting_again_records_the_statement_it_ends_once() {
    let mut s = demo();
    leave_running(&mut s, "SELECT * FROM events");
    let w = front(&mut s);
    w.connect();
    w.connect();
    assert_eq!(sql(&w.history.journal), ["SELECT * FROM events"]);
}

#[test]
fn closing_a_window_records_the_statement_it_stops() {
    let folder = Folder::new("window");
    let id = ConnectionId::generate();
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    let open = saved(&mut s, &id);
    leave_running(&mut s, "SELECT * FROM events");
    assert!(written(&folder, &id).is_empty());
    windows::closed(&mut s, &windows::workspace_key(open), &mut Tx::default());
    assert!(s.workspace(open).is_none());
    let entries = written(&folder, &id);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].cancelled);
}

/// Quits the app for `reason`, with the hooks `main` gives it, while a statement runs and after
/// the write of another failed. The running one has a password.
fn quit(name: &str, reason: QuitReason) {
    let folder = Folder::new(name);
    let id = ConnectionId::generate();
    let spec = AppSpec::new("Quary", windows::SIZE, || AppState::new(None), crate::view::view);
    let app = crate::hooked(App::new(spec).keep_running());
    let mut rt = app.headless_runtime(windows::SIZE, Env::new(false, 2.0));
    let s = &mut rt.state;
    s.windows.opened(windows::MAIN, windows::Role::Welcome);
    s.histories.keep_in_place(folder.0.clone());
    saved(s, &id);
    fs::write(&folder.0, "in the way").expect("the temporary folder is ours");
    run(s, "SELECT 1");
    assert!(front(s).history.journal.lock().notice.is_some());
    fs::remove_file(&folder.0).expect("the file is ours");
    leave_running(s, "CREATE ROLE web PASSWORD 'hunter2'");
    rt.request_quit(reason);
    let entries = written(&folder, &id);
    let kept: Vec<(&str, bool)> = entries.iter().map(|e| (e.sql.as_str(), e.cancelled)).collect();
    let hidden = format!("CREATE ROLE web PASSWORD '{LEFT_OUT}'");
    assert_eq!(kept, [("SELECT 1", false), (hidden.as_str(), true)]);
}

#[test]
fn no_password_reaches_the_history_or_its_file() {
    let folder = Folder::new("passwords");
    let id = ConnectionId::generate();
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    saved(&mut s, &id);
    run(&mut s, "ALTER ROLE app PASSWORD 'hunter2'");

    leave_running(&mut s, "ALTER ROLE app PASSWORD 'hunter2");
    let error = DbError::new("unterminated quoted string at or near \"'hunter2\"");
    let query = front(&mut s).active_query_mut().expect("a query is in front");
    query.output.failed(error);
    front(&mut s).end_runs();
    s.histories.flush(|| {});

    let text = fs::read_to_string(folder.file(&id)).expect("the file is written");
    assert_eq!(text.lines().count(), 2);
    assert!(!text.contains("hunter2"), "{text}");
    let journal = front(&mut s).history.journal.clone();
    let shared = journal.lock();
    assert_eq!(shared.ledger.history().search("hunter2").count(), 0);
    assert_eq!(shared.ledger.history().search("password-left-out").count(), 2);
}

#[test]
fn passwords_are_read_as_the_connected_database_reads_them() {
    let mut s = demo();
    leave_running(&mut s, "ALTER ROLE app PASSWORD $a$hunter2 x$a$ LOGIN");
    front(&mut s).source = Source::postgres("postgres://localhost/shop".to_owned());
    front(&mut s).end_runs();
    let expected = format!("ALTER ROLE app PASSWORD '{LEFT_OUT}' LOGIN");
    assert_eq!(sql(&front(&mut s).history.journal), [expected]);
}

#[test]
fn a_statement_whose_password_was_left_out_opens_and_does_not_run() {
    let mut s = demo();
    run(&mut s, "ALTER ROLE app PASSWORD 'hunter2'");
    front(&mut s).history.pane.toggle();
    front(&mut s).open_from_history();
    let expected = format!("ALTER ROLE app PASSWORD '{LEFT_OUT}'");
    assert_eq!(editor(&mut s), expected);
    front(&mut s).run_active(RunScope::All);
    let query = front(&mut s).active_query().expect("a query is in front");
    assert!(query.status_line().starts_with("Not run"), "{}", query.status_line());
    assert_eq!(sql(&front(&mut s).history.journal).len(), 1);
}

#[test]
fn quitting_records_what_still_runs() {
    quit("quit", QuitReason::User);
}

#[test]
fn a_logout_records_what_still_runs() {
    quit("logout", QuitReason::SessionEnd);
}

#[test]
fn what_could_not_be_written_or_deleted_is_tried_again_at_quit_after_its_window_closed() {
    let folder = Folder::new("retry");
    let (cleared, unsaved) = (ConnectionId::generate(), ConnectionId::generate());
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    let first = saved(&mut s, &cleared);
    run(&mut s, "SELECT 'secret'");
    let aside = folder.0.with_extension("aside");
    let _ = fs::remove_dir_all(&aside);
    fs::rename(&folder.0, &aside).expect("the folder is ours");
    fs::write(&folder.0, "in the way").expect("the temporary folder is ours");
    front(&mut s).history.journal.clear();
    s.close_workspace(first);
    let second = saved(&mut s, &unsaved);
    front(&mut s).history.journal.clear();
    run(&mut s, "SELECT 2");
    s.close_workspace(second);
    fs::remove_file(&folder.0).expect("the file is ours");
    fs::rename(&aside, &folder.0).expect("the folder is ours");
    assert!(folder.file(&cleared).exists() && !folder.file(&unsaved).exists());

    s.histories.flush(|| {});
    assert!(!folder.file(&cleared).exists());
    assert_eq!(written(&folder, &unsaved).len(), 1);
}

#[test]
fn a_saved_connection_keeps_its_history_in_a_file_and_every_window_shares_it() {
    let folder = Folder::new("shared");
    let id = ConnectionId::generate();
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    let first = saved(&mut s, &id);
    run(&mut s, "SELECT 1");
    let second = saved(&mut s, &id);
    let journal = front(&mut s).history.journal.clone();
    assert_eq!(sql(&journal), ["SELECT 1"]);
    run(&mut s, "SELECT 2");
    let written = fs::read_to_string(folder.file(&id)).expect("the file is written");
    assert_eq!(written.lines().count(), 2);

    drop(journal);
    s.close_workspace(first);
    s.close_workspace(second);
    saved(&mut s, &id);
    let journal = front(&mut s).history.journal.clone();
    assert_eq!(sql(&journal), ["SELECT 2", "SELECT 1"]);
    assert_eq!(journal.lock().keeping, Keeping::OnDisk);

    journal.clear();
    assert!(journal.is_empty());
    assert!(!folder.file(&id).exists());
}

#[test]
fn a_connection_that_is_not_saved_touches_no_file() {
    let folder = Folder::new("unsaved");
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    windows::open_workspace(&mut s, Source::demo());
    run(&mut s, "SELECT 1");
    let journal = front(&mut s).history.journal.clone();
    assert_eq!(sql(&journal), ["SELECT 1"]);
    assert_eq!(journal.lock().keeping, Keeping::InMemory);
    assert!(!folder.0.exists());
}

#[test]
fn deleting_a_connection_deletes_its_file_and_nothing_writes_it_again() {
    let folder = Folder::new("forget");
    let id = ConnectionId::generate();
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    saved(&mut s, &id);
    run(&mut s, "SELECT 1");
    assert!(folder.file(&id).exists());
    s.histories.forget(&id);
    assert!(!folder.file(&id).exists());
    run(&mut s, "SELECT 2");
    assert!(!folder.file(&id).exists());
    assert_eq!(sql(&front(&mut s).history.journal), ["SELECT 2", "SELECT 1"]);
}

#[test]
fn a_file_that_cannot_be_read_is_left_alone() {
    let folder = Folder::new("unreadable");
    let id = ConnectionId::generate();
    let file = folder.file(&id);
    fs::create_dir_all(&file).expect("the folder is ours");
    let mut s = AppState::new(None);
    s.histories.keep_in_place(folder.0.clone());
    saved(&mut s, &id);
    let journal = front(&mut s).history.journal.clone();
    assert_eq!(journal.lock().keeping, Keeping::Unreadable);
    assert!(journal.lock().notice.is_some());
    run(&mut s, "SELECT 1");
    assert_eq!(sql(&journal), ["SELECT 1"]);
    assert!(file.is_dir());
}

#[test]
fn turning_recording_off_is_kept_with_the_saved_connection() {
    let config = ConnectionConfig::new("Shop", DriverKind::Postgres);
    let id = config.id.clone();
    let mut store = ConnectionStore::new();
    store.create(config).expect("the store takes it");
    let mut s = AppState::new(None);
    s.welcome.saved = Saved::Loaded(store);
    saved(&mut s, &id);
    run(&mut s, "SELECT 1");
    assert!(invoke(&mut s, RECORD));
    run(&mut s, "SELECT 2");
    assert_eq!(sql(&front(&mut s).history.journal), ["SELECT 1"]);
    let kept = |s: &AppState| {
        let config = s.welcome.store().and_then(|store| store.connection(&id));
        config.map(|config| config.no_history)
    };
    assert_eq!(kept(&s), Some(true));

    let open = front(&mut s).id;
    s.close_workspace(open);
    saved(&mut s, &id);
    assert!(!front(&mut s).history.journal.is_recording());
    assert!(invoke(&mut s, RECORD));
    assert_eq!(kept(&s), Some(false));
}

/// The demo with its panel open over the statements `a`, `b` and `c`, `c` the newest.
fn listed() -> AppState {
    let mut s = demo();
    for sql in ["a", "b", "c"] {
        front(&mut s).history.journal.record(entry(sql));
    }
    assert!(!registry::is_enabled(&s, INSERT));
    assert!(invoke(&mut s, TOGGLE));
    s
}

#[test]
fn an_entry_goes_to_the_caret_or_to_a_tab_of_its_own() {
    let mut s = listed();
    if let Some(query) = front(&mut s).active_query_mut() {
        query.sql = TextEdit::new("[]");
        query.sql.set_caret(1);
    }
    assert!(invoke(&mut s, INSERT));
    assert_eq!(editor(&mut s), "[c]");
    front(&mut s).history.step(1, &mut Tx::default());
    assert!(invoke(&mut s, OPEN));
    assert_eq!(editor(&mut s), "b");
    assert_eq!(front(&mut s).tabs.len(), 2);
}

#[test]
fn an_entry_goes_to_a_new_query_tab_when_a_table_is_in_front() {
    let mut s = listed();
    front(&mut s).open_table(0);
    assert!(front(&mut s).active_query().is_none());
    assert!(invoke(&mut s, INSERT));
    assert_eq!(editor(&mut s), "c");
}

fn current(s: &mut AppState) -> Option<String> {
    front(s).history.current_sql()
}

/// Presses `key` in the search field, with ⌘ when `cmd` is set; `false` leaves it to the field.
fn press(s: &mut AppState, key: Key, cmd: bool) -> bool {
    let id = front(s).id;
    let mods = Mods { cmd, ..Mods::default() };
    view::on_key(s, id, &KeyEvent { key, mods }, &mut Tx::default())
}

/// Types `query` over what the search field holds.
fn search(s: &mut AppState, query: &str) {
    let panel = &mut front(s).history;
    panel.search = TextEdit::new(query);
    panel.searched(&mut Tx::default());
}

#[test]
fn the_keys_of_the_search_field_drive_the_list() {
    let mut s = listed();
    assert!(press(&mut s, Key::Down, false));
    assert_eq!(current(&mut s).as_deref(), Some("b"));
    assert!(press(&mut s, Key::Enter, true));
    assert_eq!(editor(&mut s), "b");
    assert_eq!(front(&mut s).tabs.len(), 2);
    assert!(press(&mut s, Key::Down, false));
    assert!(press(&mut s, Key::Enter, false));
    assert_eq!(editor(&mut s), "ba");
    search(&mut s, "c");
    assert!(press(&mut s, Key::Escape, false));
    assert!(front(&mut s).history.query().is_empty() && front(&mut s).history.pane.is_open());
    assert!(press(&mut s, Key::Escape, false));
    assert!(!front(&mut s).history.pane.is_open());
}

#[test]
fn clearing_the_search_keeps_the_statement_it_found() {
    let mut s = listed();
    search(&mut s, "a");
    assert!(!press(&mut s, Key::Backspace, true), "the field clears its text");
    search(&mut s, "");
    assert_eq!(current(&mut s).as_deref(), Some("a"));
    search(&mut s, "b");
    assert!(press(&mut s, Key::Escape, false));
    assert_eq!(current(&mut s).as_deref(), Some("b"));
    assert!(press(&mut s, Key::Backspace, true));
    assert_eq!(sql(&front(&mut s).history.journal), ["c", "a"]);
}

#[test]
fn the_delete_keys_leave_a_statement_nobody_chose() {
    let mut s = listed();
    assert!(press(&mut s, Key::Backspace, true));
    search(&mut s, "nothing holds this");
    search(&mut s, "");
    assert!(press(&mut s, Key::Backspace, true));
    assert_eq!(sql(&front(&mut s).history.journal), ["c", "b", "a"]);
}

#[test]
fn the_arrows_stop_at_the_ends_and_deleting_selects_the_neighbour() {
    let mut s = listed();
    assert_eq!(current(&mut s).as_deref(), Some("c"));
    front(&mut s).history.step(-1, &mut Tx::default());
    assert_eq!(current(&mut s).as_deref(), Some("c"));
    front(&mut s).history.step(1, &mut Tx::default());
    assert!(invoke(&mut s, DELETE));
    assert_eq!(current(&mut s).as_deref(), Some("a"));
    assert!(invoke(&mut s, DELETE));
    assert_eq!(current(&mut s).as_deref(), Some("c"));
    assert!(invoke(&mut s, DELETE));
    assert_eq!(current(&mut s), None);
    assert!(!registry::is_enabled(&s, DELETE));
}

#[test]
fn clearing_asks_first() {
    let mut s = listed();
    assert!(invoke(&mut s, CLEAR));
    assert!(!registry::is_enabled(&s, CLEAR));
    assert!(!registry::is_enabled(&s, INSERT));
    assert!(!front(&mut s).history.journal.is_empty());
    front(&mut s).history.clear();
    assert!(front(&mut s).history.journal.is_empty());
}

#[test]
fn entries_are_grouped_by_the_day_they_ran() {
    let mut s = demo();
    let w = front(&mut s);
    scenes::populated(w);
    let listing = w.history.listing();
    let (mut days, mut items) = (Vec::new(), Vec::new());
    for line in &listing.lines {
        match line {
            Line::Day { title, .. } => days.push(title.as_str()),
            Line::Entry(item) => items.push(item),
        }
    }
    assert_eq!(days, ["Today", "Yesterday", "6 March", "2 December 2025"]);
    assert_eq!((items.len(), listing.ids.len()), (8, 8));
    assert_eq!(items[0].time, "14:42");
    assert_eq!(items[0].detail, "12 ms · 480 rows · demo");
    assert_eq!(items[2].detail, "relation \"order_line\" does not exist");
    assert_eq!(items[3].detail, "Stopped after 12.60 s · demo");
}

#[test]
fn the_listing_is_made_again_only_when_something_changed() {
    let mut s = demo();
    let w = front(&mut s);
    scenes::populated(w);
    let first = w.history.listing();
    assert!(Arc::ptr_eq(&first, &w.history.listing()));
    w.history.search = TextEdit::new("count orders");
    let searched = w.history.listing();
    assert_eq!(searched.ids.len(), 1);
    assert_ne!(searched.version, first.version);
    w.history.journal.record(entry("SELECT count(*) FROM orders"));
    assert_eq!(w.history.listing().ids.len(), 2);
}

#[test]
fn a_long_statement_is_summed_up_on_one_line() {
    let journal = Journal::in_memory();
    journal.record(entry(&format!("SELECT\n  {}", "é".repeat(400))));
    let shared = journal.lock();
    let listing = Listing::new(shared.ledger.history(), "", Clock::Stopped(0));
    let Some(Line::Entry(item)) = listing.lines.get(1) else {
        panic!("an entry follows its day");
    };
    assert!(item.summary.starts_with("SELECT éé"));
    assert!(item.summary.ends_with('…'));
    assert!(item.summary.len() < 170);
}
