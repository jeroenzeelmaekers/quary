use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;

use quary_core::object::ObjectRef;
use quary_core::prefs::{Appearance, Density};
use quary_core::storage::MemoryStorage;

use super::*;

const SHOP: &str = "shop";

fn local() -> ConnectionId {
    ConnectionId::parse("6f1c2d3e-0000-4000-8000-000000000001").unwrap()
}

struct Manual {
    clock: Mutex<Instant>,
    spawned: Mutex<Vec<Job>>,
    timers: Mutex<Vec<(Instant, Job)>>,
    threads: bool,
    timer_threads: bool,
}

impl Manual {
    fn new() -> Arc<Manual> {
        Manual::with(true, true)
    }

    fn with(threads: bool, timer_threads: bool) -> Arc<Manual> {
        Arc::new(Manual {
            clock: Mutex::new(Instant::now()),
            spawned: Mutex::new(Vec::new()),
            timers: Mutex::new(Vec::new()),
            threads,
            timer_threads,
        })
    }

    fn run_spawned(&self) {
        let jobs: Vec<Job> = lock(&self.spawned).drain(..).collect();
        for job in jobs {
            job();
        }
    }

    fn advance(&self, millis: u64) {
        let now = {
            let mut clock = lock(&self.clock);
            *clock += Duration::from_millis(millis);
            *clock
        };
        loop {
            let due = {
                let mut timers = lock(&self.timers);
                let at = timers.iter().position(|(when, _)| *when <= now);
                at.map(|at| timers.remove(at).1)
            };
            match due {
                Some(job) => job(),
                None => break,
            }
        }
    }

    fn timers(&self) -> usize {
        lock(&self.timers).len()
    }
}

impl Runtime for Arc<Manual> {
    fn now(&self) -> Instant {
        *lock(&self.clock)
    }

    fn spawn(&self, work: Job) -> bool {
        if self.threads {
            lock(&self.spawned).push(work);
        }
        self.threads
    }

    fn spawn_after(&self, delay: Duration, work: Job) -> bool {
        if self.timer_threads {
            let when = self.now() + delay;
            lock(&self.timers).push((when, work));
        }
        self.timer_threads
    }
}

/// What the store reported to the user, in order.
#[derive(Clone, Default)]
struct Problems(Arc<Mutex<Vec<News>>>);

impl Problems {
    fn collect(&self) -> Report {
        let kept = self.0.clone();
        Box::new(move |news| lock(&kept).push(news))
    }

    fn all(&self) -> Vec<String> {
        let texts = |news: &News| match news {
            News::Problem(problem) => Some(problem.text.clone()),
            News::Saved(_) => None,
        };
        lock(&self.0).iter().filter_map(texts).collect()
    }

    /// The files said to be saved again.
    fn over(&self) -> Vec<&'static str> {
        let files = |news: &News| match news {
            News::Problem(_) => None,
            News::Saved(file) => Some(*file),
        };
        lock(&self.0).iter().filter_map(files).collect()
    }
}

struct Rig {
    runtime: Arc<Manual>,
    settings: Arc<MemoryStorage>,
    ui_state: Arc<MemoryStorage>,
    loaded: Arc<AtomicUsize>,
    problems: Problems,
    prefs: Prefs,
}

impl Rig {
    fn new() -> Rig {
        Rig::over(Manual::new(), MemoryStorage::new(), MemoryStorage::new())
    }

    fn holding(settings: &str, ui_state: &str) -> Rig {
        Rig::over(
            Manual::new(),
            MemoryStorage::holding(settings.as_bytes()),
            MemoryStorage::holding(ui_state.as_bytes()),
        )
    }

    fn over(runtime: Arc<Manual>, settings: MemoryStorage, ui_state: MemoryStorage) -> Rig {
        let (settings, ui_state) = (Arc::new(settings), Arc::new(ui_state));
        let loaded = Arc::new(AtomicUsize::new(0));
        let counted = loaded.clone();
        let problems = Problems::default();
        let prefs = Prefs::start(
            Some(Files::new(Box::new(settings.clone()), Box::new(ui_state.clone()))),
            Box::new(runtime.clone()),
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
            problems.collect(),
        );
        Rig {
            runtime,
            settings,
            ui_state,
            loaded,
            problems,
            prefs,
        }
    }

    fn ready() -> Rig {
        let rig = Rig::new();
        rig.runtime.run_spawned();
        rig
    }

    fn stored_settings(&self) -> Settings {
        let bytes = self.settings.read().unwrap().unwrap();
        documents::decode::<Settings>(&bytes).unwrap().value
    }

    fn stored_ui_state(&self) -> UiState {
        let bytes = self.ui_state.read().unwrap().unwrap();
        documents::decode::<UiState>(&bytes).unwrap().value
    }

    fn writes(&self) -> (usize, usize) {
        (self.settings.writes(), self.ui_state.writes())
    }
}

fn orders() -> ObjectRef {
    ObjectRef::new(Some("public"), "orders")
}

#[test]
fn the_defaults_are_served_until_the_files_are_read() {
    let rig = Rig::holding(r#"{"version": 1, "table_page_size": 250, "appearance": "dark"}"#, "{}");

    assert!(!rig.prefs.is_loaded());
    assert_eq!(*rig.prefs.get(), Settings::default());
    assert_eq!(rig.loaded.load(Ordering::SeqCst), 0);

    rig.runtime.run_spawned();

    assert!(rig.prefs.is_loaded());
    assert_eq!(rig.prefs.get().table_page_size, 250);
    assert_eq!(rig.prefs.get().appearance, Appearance::Dark);
    assert_eq!(rig.loaded.load(Ordering::SeqCst), 1);
    assert!(rig.problems.all().is_empty());
    assert_eq!(rig.writes(), (0, 0));
    assert_eq!(rig.runtime.timers(), 0);
}

#[test]
fn a_change_is_visible_at_once_and_written_after_the_quiet_period() {
    let rig = Rig::ready();

    rig.prefs.update(|settings| settings.grid_density = Density::Compact);

    assert_eq!(rig.prefs.get().grid_density, Density::Compact);
    assert_eq!(rig.writes(), (0, 0));
    rig.runtime.advance(499);
    assert_eq!(rig.writes(), (0, 0));
    rig.runtime.advance(1);
    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(rig.stored_settings().grid_density, Density::Compact);
    assert_eq!(rig.runtime.timers(), 0);
}

#[test]
fn a_burst_of_changes_is_written_once() {
    let rig = Rig::ready();

    for size in [12.0, 13.0, 14.0, 15.0] {
        rig.prefs.update(|settings| settings.editor_font_size = size);
        rig.runtime.advance(200);
    }

    assert_eq!(rig.writes(), (0, 0));
    rig.runtime.advance(299);
    assert_eq!(rig.writes(), (0, 0));
    rig.runtime.advance(1);
    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(rig.stored_settings().editor_font_size, 15.0);
    rig.runtime.advance(60_000);
    assert_eq!(rig.writes(), (1, 0));
}

#[test]
fn changes_that_never_pause_are_still_written_after_the_longest_wait() {
    let rig = Rig::ready();

    for step in 0..49u32 {
        rig.prefs.update(|settings| settings.table_page_size = 100 + step);
        rig.runtime.advance(100);
    }
    assert_eq!(rig.writes(), (0, 0));

    rig.prefs.update(|settings| settings.table_page_size = 999);
    rig.runtime.advance(100);

    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(rig.stored_settings().table_page_size, 999);
}

#[test]
fn a_change_that_changes_nothing_is_not_written() {
    let rig = Rig::ready();

    rig.prefs
        .update(|settings| settings.table_page_size = Settings::TABLE_PAGE_SIZE);
    rig.prefs
        .update_connection(&local(), |connection| connection.unpin(SHOP, &orders()));
    rig.prefs.forget_connection(&local());

    assert_eq!(rig.runtime.timers(), 0);
    rig.runtime.advance(60_000);
    assert_eq!(rig.writes(), (0, 0));
}

#[test]
fn a_change_is_clamped_before_it_is_served_or_stored() {
    let rig = Rig::ready();

    rig.prefs.update(|settings| {
        settings.table_page_size = 0;
        settings.editor_font_size = 500.0;
    });

    assert_eq!(rig.prefs.get().table_page_size, 10);
    assert_eq!(rig.prefs.get().editor_font_size, 32.0);
    rig.runtime.advance(500);
    assert_eq!(rig.stored_settings().table_page_size, 10);
}

#[test]
fn connection_state_is_kept_per_connection_in_its_own_file() {
    let rig = Rig::ready();
    assert_eq!(rig.prefs.connection(&local()), ConnectionState::default());

    rig.prefs.update_connection(&local(), |connection| {
        connection
            .table_mut(SHOP, &orders())
            .column_widths
            .insert("id".to_owned(), 96.4);
        connection.pin(SHOP, &orders());
        connection.opened(SHOP, &orders());
    });

    let kept = rig.prefs.connection(&local());
    assert_eq!(
        kept.table(SHOP, &orders())
            .and_then(|table| table.column_widths.get("id")),
        Some(&96.0)
    );
    assert!(kept.is_pinned(SHOP, &orders()));
    assert_eq!(
        rig.prefs.connection(&ConnectionId::generate()),
        ConnectionState::default()
    );

    rig.runtime.advance(500);
    assert_eq!(rig.writes(), (0, 1));
    assert_eq!(rig.stored_ui_state().connection(&local()), Some(&kept));

    rig.prefs.forget_connection(&local());
    assert_eq!(rig.prefs.connection(&local()), ConnectionState::default());
    rig.runtime.advance(500);
    assert_eq!(rig.writes(), (0, 2));
    assert_eq!(rig.stored_ui_state().connection(&local()), None);
}

#[test]
fn each_file_is_written_when_its_own_changes_are_due() {
    let rig = Rig::ready();

    rig.prefs.update(|settings| settings.appearance = Appearance::Light);
    rig.runtime.advance(300);
    rig.prefs
        .update_connection(&local(), |connection| connection.pin(SHOP, &orders()));

    rig.runtime.advance(200);
    assert_eq!(rig.writes(), (1, 0));
    rig.runtime.advance(299);
    assert_eq!(rig.writes(), (1, 0));
    rig.runtime.advance(1);
    assert_eq!(rig.writes(), (1, 1));
    assert_eq!(rig.runtime.timers(), 0);
}

#[test]
fn flush_writes_what_is_unsaved_now_and_nothing_twice() {
    let rig = Rig::ready();
    rig.prefs.flush();
    assert_eq!(rig.writes(), (0, 0));

    rig.prefs.update(|settings| settings.query_row_cap = 5_000);
    rig.prefs
        .update_connection(&local(), |connection| connection.pin(SHOP, &orders()));
    rig.prefs.flush();

    assert_eq!(rig.writes(), (1, 1));
    assert_eq!(rig.stored_settings().query_row_cap, 5_000);
    assert!(rig.stored_ui_state().connection(&local()).is_some());

    rig.runtime.advance(60_000);
    rig.prefs.flush();
    assert_eq!(rig.writes(), (1, 1));
}

#[test]
fn flush_then_writes_on_a_worker_and_reports_when_it_is_done() {
    let rig = Rig::ready();
    let done = Arc::new(AtomicUsize::new(0));
    rig.prefs.update(|settings| settings.query_row_cap = 5_000);

    let counted = done.clone();
    rig.prefs.flush_then(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    assert_eq!(rig.writes(), (0, 0));
    assert_eq!(done.load(Ordering::SeqCst), 0);
    rig.runtime.run_spawned();
    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(done.load(Ordering::SeqCst), 1);
}

#[test]
fn flush_then_writes_inline_when_no_worker_is_available() {
    let rig = Rig::over(Manual::with(false, true), MemoryStorage::new(), MemoryStorage::new());
    let done = Arc::new(AtomicUsize::new(0));
    rig.prefs.update(|settings| settings.query_row_cap = 5_000);

    let counted = done.clone();
    rig.prefs.flush_then(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(done.load(Ordering::SeqCst), 1);
}

#[test]
fn changes_made_before_the_files_are_read_are_kept_on_top_of_them() {
    let rig = Rig::holding(
        r#"{"version": 1, "table_page_size": 250, "appearance": "dark", "added_later": true}"#,
        r#"{"version": 1, "connections": {"6f1c2d3e-0000-4000-8000-000000000001": {
            "tables": {"shop": {"public": {"orders": {"column_widths": {"id": 60, "note": 200}}}}}
        }}}"#,
    );

    rig.prefs.update(|settings| settings.appearance = Appearance::Light);
    rig.prefs.update_connection(&local(), |connection| {
        connection
            .table_mut(SHOP, &orders())
            .column_widths
            .insert("id".to_owned(), 96.0);
    });
    assert_eq!(rig.prefs.get().appearance, Appearance::Light);
    assert_eq!(rig.runtime.timers(), 0);
    rig.runtime.advance(60_000);
    assert_eq!(rig.writes(), (0, 0));

    rig.runtime.run_spawned();

    assert_eq!(rig.prefs.get().appearance, Appearance::Light);
    assert_eq!(rig.prefs.get().table_page_size, 250);
    let widths = rig
        .prefs
        .connection(&local())
        .table(SHOP, &orders())
        .unwrap()
        .column_widths
        .clone();
    assert_eq!(widths.get("id"), Some(&96.0));
    assert_eq!(widths.get("note"), Some(&200.0));

    rig.runtime.advance(0);
    assert_eq!(rig.writes(), (1, 1));
    let stored = String::from_utf8(rig.settings.read().unwrap().unwrap()).unwrap();
    assert!(stored.contains("\"added_later\": true"), "{stored}");
    assert_eq!(rig.stored_settings().table_page_size, 250);
}

#[test]
fn flush_before_the_files_are_read_reads_them_first() {
    let rig = Rig::holding(r#"{"version": 1, "table_page_size": 250}"#, "{}");
    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);

    rig.prefs.flush();

    assert!(rig.prefs.is_loaded());
    assert_eq!(rig.loaded.load(Ordering::SeqCst), 1);
    assert_eq!(rig.writes(), (1, 0));
    assert_eq!(rig.stored_settings().table_page_size, 250);
    assert_eq!(rig.stored_settings().appearance, Appearance::Dark);

    rig.runtime.run_spawned();
    assert_eq!(rig.loaded.load(Ordering::SeqCst), 1);
    assert_eq!(rig.prefs.get().table_page_size, 250);
}

#[test]
fn a_file_that_is_not_json_is_set_aside_reported_and_replaced_on_the_next_save() {
    let rig = Rig::holding("{ not json", r#"{"version": 1}"#);
    rig.runtime.run_spawned();

    assert_eq!(*rig.prefs.get(), Settings::default());
    assert_eq!(rig.settings.aside(), [b"{ not json".to_vec()]);
    assert_eq!(rig.settings.read(), Ok(None));
    let problems = rig.problems.all();
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].starts_with("settings.json was not valid JSON"),
        "{problems:?}"
    );

    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);
    rig.runtime.advance(500);
    assert_eq!(rig.stored_settings().appearance, Appearance::Dark);
    assert_eq!(rig.settings.aside().len(), 1);
}

struct Locked;

impl Storage for Locked {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        Err(StorageError::new("read", "settings.json", "permission denied"))
    }

    fn write(&self, _: &[u8]) -> Result<(), StorageError> {
        panic!("a file that could not be read must not be written over");
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        Err(StorageError::new("set aside", "settings.json", "permission denied"))
    }
}

struct Full {
    failures: AtomicUsize,
    kept: MemoryStorage,
}

impl Storage for Full {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        self.kept.read()
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        let failing = self
            .failures
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
            .is_ok();
        if failing {
            return Err(StorageError::new("write", "settings.json", "no space left on device"));
        }
        self.kept.write(bytes)
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        self.kept.set_aside()
    }
}

fn full_for(failures: usize) -> (Arc<Manual>, Arc<Full>, Problems, Prefs) {
    let problems = Problems::default();
    let runtime = Manual::new();
    let settings = Arc::new(Full {
        failures: AtomicUsize::new(failures),
        kept: MemoryStorage::new(),
    });
    let prefs = Prefs::start(
        Some(Files::new(Box::new(settings.clone()), Box::new(MemoryStorage::new()))),
        Box::new(runtime.clone()),
        Box::new(|| {}),
        problems.collect(),
    );
    runtime.run_spawned();
    (runtime, settings, problems, prefs)
}

#[test]
fn a_file_that_cannot_be_read_is_never_written_over() {
    let runtime = Manual::new();
    let ui_state = Arc::new(MemoryStorage::new());
    let problems = Problems::default();
    let prefs = Prefs::start(
        Some(Files::new(Box::new(Locked), Box::new(ui_state.clone()))),
        Box::new(runtime.clone()),
        Box::new(|| {}),
        problems.collect(),
    );
    runtime.run_spawned();

    prefs.update(|settings| settings.appearance = Appearance::Dark);
    prefs.update_connection(&local(), |connection| connection.pin(SHOP, &orders()));
    runtime.advance(500);
    prefs.flush();

    assert_eq!(prefs.get().appearance, Appearance::Dark);
    assert_eq!(ui_state.writes(), 1);
    assert_eq!(runtime.timers(), 0);
    let problems = problems.all();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("permission denied"), "{problems:?}");
    assert!(problems[0].contains("defaults are in use"), "{problems:?}");
    assert!(problems[0].contains("not saved until Quary restarts"), "{problems:?}");
}

const FULL: &str = "Changes to settings.json are in use but could not be saved. Quary keeps trying. (could not write settings.json: no space left on device)";

#[test]
fn a_failing_save_is_retried_ever_less_often_and_reported_once() {
    let (runtime, settings, problems, prefs) = full_for(3);
    let left = || settings.failures.load(Ordering::SeqCst);

    prefs.update(|settings| settings.appearance = Appearance::Dark);
    runtime.advance(500);
    assert_eq!(left(), 2);
    assert_eq!(problems.all(), [FULL]);
    assert_eq!(prefs.get().appearance, Appearance::Dark);
    assert_eq!(runtime.timers(), 1);

    runtime.advance(999);
    assert_eq!(left(), 2);
    runtime.advance(1);
    assert_eq!(left(), 1);
    runtime.advance(1_999);
    assert_eq!(left(), 1);
    runtime.advance(1);
    assert_eq!(left(), 0);
    runtime.advance(3_999);
    assert_eq!(settings.kept.writes(), 0);
    assert!(problems.over().is_empty());
    runtime.advance(1);
    assert_eq!(settings.kept.writes(), 1);
    assert_eq!(problems.all(), [FULL]);
    assert_eq!(problems.over(), [SETTINGS_FILE]);
    assert_eq!(runtime.timers(), 0);
    let stored = documents::decode::<Settings>(&settings.kept.read().unwrap().unwrap()).unwrap();
    assert_eq!(stored.value.appearance, Appearance::Dark);
}

#[test]
fn the_wait_between_retries_has_a_limit_and_changes_do_not_shorten_it() {
    let (runtime, settings, problems, prefs) = full_for(1_000);
    let tries = || 1_000 - settings.failures.load(Ordering::SeqCst);

    prefs.update(|settings| settings.table_page_size = 100);
    runtime.advance(500);
    for wait in [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300] {
        let before = tries();
        prefs.update(|settings| settings.table_page_size += 1);
        runtime.advance(wait * 1_000 - 1);
        assert_eq!(tries(), before, "{wait}");
        runtime.advance(1);
        assert_eq!(tries(), before + 1, "{wait}");
    }
    assert_eq!(problems.all(), [FULL]);
}

#[test]
fn a_save_that_fails_again_after_one_that_worked_is_reported_again() {
    let (runtime, settings, problems, prefs) = full_for(1);

    prefs.update(|settings| settings.appearance = Appearance::Dark);
    runtime.advance(500);
    runtime.advance(1_000);
    assert_eq!(settings.kept.writes(), 1);
    assert_eq!(problems.all().len(), 1);

    settings.failures.store(1, Ordering::SeqCst);
    prefs.update(|settings| settings.appearance = Appearance::Light);
    runtime.advance(500);
    assert_eq!(problems.all(), [FULL, FULL]);
}

#[test]
fn a_file_that_cannot_be_written_does_not_hold_up_the_other() {
    let runtime = Manual::new();
    let settings = Arc::new(Full {
        failures: AtomicUsize::new(1_000),
        kept: MemoryStorage::new(),
    });
    let ui_state = Arc::new(MemoryStorage::new());
    let prefs = Prefs::start(
        Some(Files::new(Box::new(settings.clone()), Box::new(ui_state.clone()))),
        Box::new(runtime.clone()),
        Box::new(|| {}),
        Box::new(|_| {}),
    );
    runtime.run_spawned();
    prefs.update(|settings| settings.appearance = Appearance::Dark);
    runtime.advance(500);
    for wait in [1, 2, 4, 8, 16, 32, 64, 128, 256] {
        runtime.advance(wait * 1_000);
    }
    let left = settings.failures.load(Ordering::SeqCst);

    for writes in 1..=3 {
        let table = ObjectRef::new(Some("public"), &format!("t{writes}"));
        prefs.update_connection(&local(), |connection| connection.pin(SHOP, &table));
        runtime.advance(500);
        assert_eq!(ui_state.writes(), writes);
        assert_eq!(runtime.timers(), 1);
    }
    assert_eq!(settings.failures.load(Ordering::SeqCst), left);
    runtime.advance(300_000);
    assert_eq!(settings.failures.load(Ordering::SeqCst), left - 1);
}

#[test]
fn a_connection_deleted_before_the_files_are_read_is_forgotten() {
    let rig = Rig::holding(
        "{}",
        r#"{"connections": {"6f1c2d3e-0000-4000-8000-000000000001": {"expanded": ["public"], "tables": 4}}}"#,
    );
    rig.prefs.forget_connection(&local());

    rig.runtime.run_spawned();
    assert_eq!(rig.prefs.connection(&local()), ConnectionState::default());
    rig.runtime.advance(500);
    let text = String::from_utf8(rig.ui_state.read().unwrap().unwrap()).unwrap();
    assert!(!text.contains("6f1c2d3e"), "{text}");
}

#[test]
fn a_file_edited_during_the_run_keeps_the_edit() {
    let rig = Rig::ready();
    rig.settings
        .write(br#"{"version": 1, "table_page_size": 250}"#)
        .unwrap();

    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);
    rig.runtime.advance(500);

    assert_eq!(rig.stored_settings().table_page_size, 250);
    assert_eq!(rig.stored_settings().appearance, Appearance::Dark);
}

#[test]
fn a_failed_save_is_retried_by_flush_without_waiting() {
    let (_runtime, settings, problems, prefs) = full_for(1);

    prefs.update(|settings| settings.appearance = Appearance::Dark);
    prefs.flush();
    assert_eq!(settings.kept.writes(), 0);
    assert_eq!(problems.all().len(), 1);

    prefs.flush();
    assert_eq!(settings.kept.writes(), 1);
}

#[test]
fn a_setting_a_newer_version_wrote_survives_saves_until_it_is_changed() {
    let rig = Rig::holding(r#"{"version": 7, "appearance": "sepia", "table_page_size": 250}"#, "{}");
    rig.runtime.run_spawned();
    let text = || String::from_utf8(rig.settings.read().unwrap().unwrap()).unwrap();

    rig.prefs.update(|settings| settings.table_page_size = 500);
    rig.runtime.advance(500);
    assert_eq!(rig.stored_settings().table_page_size, 500);
    assert!(text().contains("\"appearance\": \"sepia\""), "{}", text());
    assert!(text().contains("\"version\": 7"), "{}", text());

    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);
    rig.runtime.advance(500);
    assert_eq!(rig.stored_settings().appearance, Appearance::Dark);
}

#[test]
fn the_files_are_read_inline_when_no_worker_is_available() {
    let rig = Rig::over(
        Manual::with(false, true),
        MemoryStorage::holding(br#"{"table_page_size": 250}"#),
        MemoryStorage::new(),
    );
    assert!(rig.prefs.is_loaded());
    assert_eq!(rig.prefs.get().table_page_size, 250);
    assert_eq!(rig.loaded.load(Ordering::SeqCst), 1);
}

#[test]
fn changes_survive_a_timer_that_could_not_be_scheduled() {
    let rig = Rig::over(Manual::with(true, false), MemoryStorage::new(), MemoryStorage::new());
    rig.runtime.run_spawned();

    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);
    rig.runtime.advance(60_000);
    assert_eq!(rig.writes(), (0, 0));

    rig.prefs.flush();
    assert_eq!(rig.stored_settings().appearance, Appearance::Dark);
}

#[test]
fn a_memory_store_is_loaded_from_the_start_and_keeps_changes() {
    let prefs = Prefs::memory();
    assert!(prefs.is_loaded());
    assert_eq!(*prefs.get(), Settings::default());

    prefs.update(|settings| settings.appearance = Appearance::Dark);
    prefs.update_connection(&local(), |connection| connection.pin(SHOP, &orders()));
    prefs.flush();

    assert_eq!(prefs.get().appearance, Appearance::Dark);
    assert!(prefs.connection(&local()).is_pinned(SHOP, &orders()));
}

#[test]
fn the_introduction_shows_only_to_someone_without_files_and_until_it_is_dismissed() {
    let rig = Rig::new();
    assert!(!rig.prefs.shows_intro(), "not before the files were read");
    rig.runtime.run_spawned();
    assert!(rig.prefs.shows_intro());
    rig.runtime.advance(60_000);
    assert_eq!(rig.writes(), (0, 0), "showing it writes nothing");

    rig.prefs.dismiss_intro();
    assert!(!rig.prefs.shows_intro());
    rig.prefs.flush();
    assert_eq!(rig.writes(), (0, 1));
    assert!(rig.stored_ui_state().intro_dismissed);

    let used = Rig::holding(r#"{"version": 1}"#, r#"{"version": 1, "connections": {}}"#);
    used.runtime.run_spawned();
    assert!(!used.prefs.shows_intro());
}

#[test]
fn the_introduction_ends_when_a_setting_changes() {
    let rig = Rig::new();
    rig.runtime.run_spawned();
    rig.prefs.update(|_| {});
    assert!(rig.prefs.shows_intro(), "nothing changed");
    rig.prefs.update(|settings| settings.appearance = Appearance::Dark);
    assert!(!rig.prefs.shows_intro());
}

#[test]
fn clones_share_one_store() {
    let rig = Rig::ready();
    let other = rig.prefs.clone();
    other.update(|settings| settings.appearance = Appearance::Dark);
    assert_eq!(rig.prefs.get().appearance, Appearance::Dark);
}

#[cfg(target_os = "macos")]
#[test]
fn the_folder_is_quary_in_application_support() {
    let home = |name: &str| (name == "HOME").then(|| OsString::from("/Users/someone"));
    assert_eq!(
        folder_from(false, home),
        Some(PathBuf::from("/Users/someone/Library/Application Support/Quary"))
    );
    assert_eq!(folder_from(false, |_| None), None);
}

#[test]
fn an_isolated_run_keeps_its_files_under_its_own_root() {
    let rooted = |name: &str| match name {
        "RUNE_DIRS_ROOT" => Some(OsString::from("/isolated")),
        "HOME" => Some(OsString::from("/Users/someone")),
        _ => None,
    };
    for headless in [false, true] {
        assert_eq!(
            folder_from(headless, rooted),
            Some(PathBuf::from("/isolated/config/Quary"))
        );
    }
}

#[test]
fn a_headless_run_that_is_not_isolated_has_no_folder() {
    for root in [None, Some("")] {
        let var = |name: &str| match name {
            "RUNE_DIRS_ROOT" => root.map(OsString::from),
            "HOME" => Some(OsString::from("/Users/someone")),
            _ => None,
        };
        assert_eq!(folder_from(true, var), None);
    }
}

static FOLDERS: AtomicU64 = AtomicU64::new(0);

struct TempFolder(PathBuf);

impl TempFolder {
    fn new() -> TempFolder {
        let path = std::env::temp_dir().join(format!(
            "quary-app-prefs-{}-{}",
            std::process::id(),
            FOLDERS.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        TempFolder(path)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open_in(folder: &TempFolder) -> (Prefs, Problems) {
    let problems = Problems::default();
    let (loaded, wait) = mpsc::channel();
    let prefs = Prefs::start(
        Some(Files::in_folder(&folder.0)),
        Box::new(Workers),
        Box::new(move || {
            let _ = loaded.send(());
        }),
        problems.collect(),
    );
    wait.recv_timeout(Duration::from_secs(30)).unwrap();
    (prefs, problems)
}

#[test]
fn real_files_and_worker_threads_carry_changes_from_one_run_to_the_next() {
    let folder = TempFolder::new();

    let (first, _) = open_in(&folder);
    assert!(first.is_loaded());
    assert_eq!(*first.get(), Settings::default());
    assert!(!folder.0.exists());

    first.update(|settings| {
        settings.table_page_size = 250;
        settings.keymap.insert("query.run".to_owned(), "cmd+r".to_owned());
    });
    first.update_connection(&local(), |connection| connection.pin(SHOP, &orders()));
    let (done, wait) = mpsc::channel();
    first.flush_then(move || {
        let _ = done.send(());
    });
    wait.recv_timeout(Duration::from_secs(30)).unwrap();

    assert_eq!(folder.names(), ["settings.json", "ui-state.json"]);
    let text = std::fs::read_to_string(folder.0.join("settings.json")).unwrap();
    assert!(text.contains("\"version\": 1"), "{text}");
    assert!(text.ends_with("}\n"), "{text}");

    let (second, problems) = open_in(&folder);
    assert_eq!(second.get().table_page_size, 250);
    assert_eq!(second.get().keymap.get("query.run").map(String::as_str), Some("cmd+r"));
    assert!(second.connection(&local()).is_pinned(SHOP, &orders()));
    assert!(problems.all().is_empty());
}

#[test]
fn a_real_file_that_is_not_json_is_renamed_and_the_app_starts_from_defaults() {
    let folder = TempFolder::new();
    std::fs::create_dir_all(&folder.0).unwrap();
    std::fs::write(folder.0.join("settings.json"), "<<<<<<< not json").unwrap();
    std::fs::write(folder.0.join("ui-state.json"), r#"{"version": 1, "connections": {}}"#).unwrap();

    let (prefs, problems) = open_in(&folder);

    assert_eq!(*prefs.get(), Settings::default());
    let names = folder.names();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("settings.json.corrupt-"), "{names:?}");
    assert_eq!(names[1], "ui-state.json");
    assert_eq!(
        std::fs::read_to_string(folder.0.join(&names[0])).unwrap(),
        "<<<<<<< not json"
    );
    assert_eq!(problems.all().len(), 1);
}

#[cfg(unix)]
#[test]
fn files_linked_from_a_missing_disk_are_untouched_when_it_comes_back() {
    let folder = TempFolder::new();
    let disk = folder.0.join("disk");
    std::fs::create_dir_all(&folder.0).unwrap();
    std::os::unix::fs::symlink("disk/ui-state.json", folder.0.join("ui-state.json")).unwrap();
    let (prefs, problems) = open_in(&folder);
    assert_eq!(problems.all().len(), 1);
    assert!(problems.all()[0].contains("which is missing"), "{:?}", problems.all());

    prefs.update_connection(&local(), |connection| connection.pin(SHOP, &orders()));
    prefs.flush();
    assert!(!disk.exists());

    let good = r#"{"version": 1, "connections": {}, "note": "good"}"#;
    std::fs::create_dir(&disk).unwrap();
    std::fs::write(disk.join("ui-state.json"), good).unwrap();
    prefs.update_connection(&local(), |connection| connection.unpin(SHOP, &orders()));
    prefs.flush();
    assert_eq!(std::fs::read_to_string(disk.join("ui-state.json")).unwrap(), good);
}

#[cfg(unix)]
#[test]
fn a_disk_that_goes_away_during_the_run_gets_the_change_when_it_is_back() {
    let folder = TempFolder::new();
    let (disk, away) = (folder.0.join("disk"), folder.0.join("away"));
    std::fs::create_dir_all(&disk).unwrap();
    std::fs::write(disk.join("settings.json"), r#"{"version": 1, "table_page_size": 250}"#).unwrap();
    std::os::unix::fs::symlink("disk/settings.json", folder.0.join("settings.json")).unwrap();
    let (prefs, problems) = open_in(&folder);
    std::fs::rename(&disk, &away).unwrap();

    prefs.update(|settings| settings.query_row_cap = 5_000);
    prefs.flush();
    assert!(!disk.exists());
    assert_eq!(problems.all().len(), 1);

    std::fs::rename(&away, &disk).unwrap();
    prefs.flush();
    let text = std::fs::read_to_string(disk.join("settings.json")).unwrap();
    let saved = documents::decode::<Settings>(text.as_bytes()).unwrap().value;
    assert_eq!((saved.table_page_size, saved.query_row_cap), (250, 5_000));
}
