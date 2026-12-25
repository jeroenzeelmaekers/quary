//! The app's preferences store: the settings and the per-connection interface state from
//! `quary_core::prefs`, kept in `~/Library/Application Support/Quary/` as `settings.json` and
//! `ui-state.json`.
//!
//! [`Prefs::open`] returns at once with the defaults and reads both files on a worker thread.
//! Changes are applied in memory immediately and written by a worker thread once they have been
//! quiet for [`QUIET`], or [`LONGEST`] after the first unsaved change. [`Prefs::flush_then`]
//! writes what is still unsaved when the app quits. A save that fails is tried again after
//! [`FIRST_RETRY`], then ever less often, and reported once until a save works again.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quary_core::connection::ConnectionId;
use quary_core::prefs::{
    self as documents, Backoff, ConnectionState, Debounce, Document, Origin, Settings, Stored, UiState,
};
use quary_core::storage::{FileStorage, Storage, StorageError};

const FOLDER: &str = "Quary";
const SETTINGS_FILE: &str = "settings.json";
const UI_STATE_FILE: &str = "ui-state.json";

/// How long changes have to stay quiet before they are written.
pub const QUIET: Duration = Duration::from_millis(500);
/// The longest a change waits to be written while more changes keep coming.
pub const LONGEST: Duration = Duration::from_secs(5);

/// How long after a failed save the next one is tried; each failure after it doubles the wait.
pub const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between two tries while saving keeps failing.
pub const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);

const ROOT: &str = "RUNE_DIRS_ROOT";

type Job = Box<dyn FnOnce() + Send>;
type Report = Box<dyn Fn(News) + Send + Sync>;
type Store = Box<dyn Storage + Send + Sync>;

/// Something that went wrong with one of the files, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: &'static str,
    pub text: String,
    /// Whether it is over once the file is saved.
    pub until_saved: bool,
}

impl Problem {
    pub fn saving(file: &'static str, error: &str) -> Problem {
        Problem {
            file,
            text: format!("Changes to {file} are in use but could not be saved. Quary keeps trying. ({error})"),
            until_saved: true,
        }
    }
}

/// What the store tells the app about its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    Problem(Problem),
    /// Saving this file works again.
    Saved(&'static str),
}

/// The clock and the worker threads the store runs on.
pub trait Runtime: Send + Sync {
    fn now(&self) -> Instant;

    /// Runs `work` off the calling thread. `false` when no thread could take it.
    fn spawn(&self, work: Job) -> bool;

    /// Runs `work` off the calling thread after `delay`. `false` when it could not be scheduled.
    fn spawn_after(&self, delay: Duration, work: Job) -> bool;
}

struct Workers;

impl Runtime for Workers {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn spawn(&self, work: Job) -> bool {
        rune::task::spawn("quary.prefs", work).is_ok()
    }

    fn spawn_after(&self, delay: Duration, work: Job) -> bool {
        rune::task::spawn_after("quary.prefs.save", delay, work).is_ok()
    }
}

/// Where the two documents are kept.
pub struct Files {
    settings: Store,
    ui_state: Store,
}

impl Files {
    pub fn new(settings: Store, ui_state: Store) -> Files {
        Files { settings, ui_state }
    }

    /// `settings.json` and `ui-state.json` in `folder`, which is created on the first write.
    pub fn in_folder(folder: &Path) -> Files {
        Files::new(
            Box::new(FileStorage::new(folder.join(SETTINGS_FILE))),
            Box::new(FileStorage::new(folder.join(UI_STATE_FILE))),
        )
    }
}

/// `~/Library/Application Support/Quary`, or `<RUNE_DIRS_ROOT>/config/Quary` when that variable
/// moves an isolated run away from the real folder. `None` without a home folder, and for a
/// headless run that is not isolated, which must leave the user's files alone.
pub fn folder() -> Option<PathBuf> {
    folder_from(rune::is_headless(), |name| std::env::var_os(name))
}

/// Whether a variable keeps this run away from the user's own files.
pub fn is_isolated() -> bool {
    is_isolated_by(|name| std::env::var_os(name))
}

fn is_isolated_by(var: impl Fn(&str) -> Option<OsString>) -> bool {
    var(ROOT).is_some_and(|root| !root.is_empty())
}

fn folder_from(headless: bool, var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if headless && !is_isolated_by(&var) {
        return None;
    }
    rune::dirs::AppDirs::from_env(FOLDER, var).map(|dirs| dirs.config().to_path_buf())
}

struct Kept<T> {
    value: T,
    unsaved: Debounce,
    origin: Origin,
    stored: Stored,
    retry: Backoff,
}

impl<T: Default> Kept<T> {
    fn new() -> Kept<T> {
        Kept {
            value: T::default(),
            unsaved: Debounce::new(QUIET, LONGEST),
            origin: Origin::Fresh,
            stored: Stored::default(),
            retry: Backoff::new(FIRST_RETRY, LONGEST_RETRY),
        }
    }
}

impl<T> Kept<T> {
    fn deadline(&self) -> Option<Instant> {
        let due = self.unsaved.deadline()?;
        Some(self.retry.until().map_or(due, |retry| retry.max(due)))
    }

    fn take_unsaved(&mut self, now: Instant, all: bool) -> bool {
        if !self.unsaved.is_pending() || !(all || self.deadline().is_some_and(|deadline| deadline <= now)) {
            return false;
        }
        self.unsaved.clear();
        self.origin.may_save()
    }

    /// Takes the outcome of a save, and returns what to tell the user: that saving started to
    /// fail, or that it works again.
    fn wrote(&mut self, file: &'static str, written: Result<Stored, StorageError>, now: Instant) -> Option<News> {
        let was_failing = self.retry.is_failing();
        let error = match written {
            Ok(stored) => {
                self.stored = stored;
                self.retry.succeeded();
                return was_failing.then_some(News::Saved(file));
            }
            Err(error) => error.to_string(),
        };
        self.retry.failed(now);
        if !self.unsaved.is_pending() {
            self.unsaved.touch(now);
        }
        (!was_failing).then(|| News::Problem(Problem::saving(file, &error)))
    }

    fn load_problem(&self, file: &'static str) -> Option<News> {
        let text = match &self.origin {
            Origin::SetAside { to } => Some(format!(
                "{file} was not valid JSON, so it was moved to {to} and the defaults are in use"
            )),
            Origin::Unreadable { why } => Some(format!(
                "{file} could not be read, so the defaults are in use and changes to it are not saved until \
                 Quary restarts. ({why})"
            )),
            Origin::Fresh | Origin::Stored | Origin::Migrated { .. } => None,
        }?;
        Some(News::Problem(Problem {
            file,
            text,
            until_saved: false,
        }))
    }
}

struct State {
    settings: Kept<Arc<Settings>>,
    ui_state: Kept<UiState>,
    loaded: bool,
    /// Whether a setting was changed in this run.
    was_changed: bool,
    /// When each timer that has not run yet goes off.
    timers: Vec<Instant>,
    on_loaded: Option<Job>,
}

struct Shared {
    state: Mutex<State>,
    disk: Mutex<()>,
    files: Option<Files>,
    runtime: Box<dyn Runtime>,
    on_news: Report,
}

/// A handle to the one preferences store. Clones share it, and it can be used from any thread.
#[derive(Clone)]
pub struct Prefs {
    shared: Arc<Shared>,
}

impl Prefs {
    /// The store over `files`, or in memory without them. Returns at once with the defaults;
    /// `on_loaded` runs on a worker thread when the files have been read, which is the moment to
    /// redraw. `on_news` hears what went wrong reading them, once when saving starts to fail and
    /// once when it works again; it must not call back into the store.
    pub fn open(
        files: Option<Files>,
        on_loaded: impl FnOnce() + Send + 'static,
        on_news: impl Fn(News) + Send + Sync + 'static,
    ) -> Prefs {
        Prefs::start(files, Box::new(Workers), Box::new(on_loaded), Box::new(on_news))
    }

    /// A store that starts from the defaults and never touches the disk, for headless scenes.
    pub fn memory() -> Prefs {
        Prefs::start(None, Box::new(Workers), Box::new(|| {}), Box::new(|_| {}))
    }

    /// A store over `files`, running on `runtime`. Without files it is loaded from the start.
    pub fn start(files: Option<Files>, runtime: Box<dyn Runtime>, on_loaded: Job, on_news: Report) -> Prefs {
        let stored = files.is_some();
        let prefs = Prefs {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    settings: Kept::new(),
                    ui_state: Kept::new(),
                    loaded: !stored,
                    was_changed: false,
                    timers: Vec::new(),
                    on_loaded: stored.then_some(on_loaded),
                }),
                disk: Mutex::new(()),
                files,
                runtime,
                on_news,
            }),
        };
        if stored {
            let loader = prefs.clone();
            if !prefs.shared.runtime.spawn(Box::new(move || loader.load())) {
                prefs.load();
            }
        }
        prefs
    }

    /// Whether the files have been read. Until then every value is its default.
    pub fn is_loaded(&self) -> bool {
        self.state().loaded
    }

    /// Whether the introduction shows: nothing was stored by an earlier run, and in this
    /// one no setting was changed and it was not dismissed.
    pub fn shows_intro(&self) -> bool {
        let state = self.state();
        let is_new = state.settings.origin == Origin::Fresh && state.ui_state.origin == Origin::Fresh;
        state.loaded && is_new && !state.was_changed && !state.ui_state.value.intro_dismissed
    }

    /// Remembers that the introduction was dismissed. Saved later.
    pub fn dismiss_intro(&self) {
        let now = self.shared.runtime.now();
        {
            let mut state = self.state();
            if std::mem::replace(&mut state.ui_state.value.intro_dismissed, true) {
                return;
            }
            state.ui_state.unsaved.touch(now);
        }
        self.arm();
    }

    /// The current settings.
    pub fn get(&self) -> Arc<Settings> {
        self.state().settings.value.clone()
    }

    /// Changes the settings. The result is clamped, visible to [`get`](Self::get) at once and
    /// saved later. `change` must not call back into the store.
    pub fn update(&self, change: impl FnOnce(&mut Settings)) {
        let now = self.shared.runtime.now();
        {
            let mut state = self.state();
            let mut next = Settings::clone(&state.settings.value);
            change(&mut next);
            next.normalize();
            if next == *state.settings.value {
                return;
            }
            state.settings.value = Arc::new(next);
            state.was_changed = true;
            state.settings.unsaved.touch(now);
        }
        self.arm();
    }

    /// What is remembered about a connection, empty when nothing is.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "pinned and recent objects are the first to use it")
    )]
    pub fn connection(&self, id: &ConnectionId) -> ConnectionState {
        self.state().ui_state.value.connection(id).cloned().unwrap_or_default()
    }

    /// Changes what is remembered about a connection. Saved later. `change` must not call back
    /// into the store.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "pinned and recent objects are the first to use it")
    )]
    pub fn update_connection(&self, id: &ConnectionId, change: impl FnOnce(&mut ConnectionState)) {
        let now = self.shared.runtime.now();
        {
            let mut state = self.state();
            let before = state.ui_state.value.connection(id).cloned().unwrap_or_default();
            let mut next = before.clone();
            change(&mut next);
            next.normalize();
            if next == before {
                return;
            }
            state.ui_state.value.set_connection(id, next);
            state.ui_state.unsaved.touch(now);
        }
        self.arm();
    }

    /// Forgets a connection, when it is deleted, whether or not the files have been read yet.
    pub fn forget_connection(&self, id: &ConnectionId) {
        let now = self.shared.runtime.now();
        {
            let mut state = self.state();
            let remembered = state.ui_state.value.forget_connection(id);
            if state.loaded && !remembered && !UiState::is_stored(id, &state.ui_state.stored) {
                return;
            }
            state.ui_state.unsaved.touch(now);
        }
        self.arm();
    }

    /// Writes every unsaved change now, on the calling thread, reading the files first when
    /// that has not happened yet. Call it from a worker thread: see [`flush_then`](Self::flush_then).
    pub fn flush(&self) {
        self.write(true);
    }

    /// Writes every unsaved change on a worker thread and then runs `done`, for the quit hook.
    pub fn flush_then(&self, done: impl FnOnce() + Send + 'static) {
        let done = Arc::new(Mutex::new(Some(Box::new(done) as Job)));
        let finish = {
            let prefs = self.clone();
            let done = done.clone();
            move || {
                prefs.flush();
                let done = lock(&done).take();
                if let Some(done) = done {
                    done();
                }
            }
        };
        if !self.shared.runtime.spawn(Box::new(finish.clone())) {
            finish();
        }
    }

    fn load_problems(&self) -> Vec<News> {
        let state = self.state();
        let settings = state.settings.load_problem(SETTINGS_FILE);
        let ui_state = state.ui_state.load_problem(UI_STATE_FILE);
        settings.into_iter().chain(ui_state).collect()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.shared.state)
    }

    fn load(&self) {
        let on_loaded = {
            let _disk = lock(&self.shared.disk);
            self.load_holding_disk()
        };
        self.loaded(on_loaded);
        self.arm();
    }

    fn loaded(&self, on_loaded: Option<Job>) {
        let Some(on_loaded) = on_loaded else { return };
        self.report(self.load_problems());
        on_loaded();
    }

    fn report(&self, news: impl IntoIterator<Item = News>) {
        news.into_iter().for_each(&self.shared.on_news);
    }

    fn load_holding_disk(&self) -> Option<Job> {
        let files = self.shared.files.as_ref()?;
        if self.state().loaded {
            return None;
        }
        let settings = documents::load::<Settings>(files.settings.as_ref());
        let ui_state = documents::load::<UiState>(files.ui_state.as_ref());
        let mut state = self.state();
        state.settings.value = Arc::new(rebased(&state.settings.value, &settings.value));
        state.settings.origin = settings.origin;
        state.settings.stored = settings.stored;
        state.ui_state.value = rebased(&state.ui_state.value, &ui_state.value);
        state.ui_state.origin = ui_state.origin;
        state.ui_state.stored = ui_state.stored;
        state.loaded = true;
        state.on_loaded.take()
    }

    fn write(&self, all: bool) {
        let Some(files) = &self.shared.files else {
            return;
        };
        let on_loaded = {
            let _disk = lock(&self.shared.disk);
            let on_loaded = self.load_holding_disk();
            let now = self.shared.runtime.now();
            let (settings, ui_state) = {
                let mut state = self.state();
                let settings = state.settings.take_unsaved(now, all);
                let ui_state = state.ui_state.take_unsaved(now, all);
                (
                    settings.then(|| (state.settings.value.clone(), state.settings.stored.clone())),
                    ui_state.then(|| (state.ui_state.value.clone(), state.ui_state.stored.clone())),
                )
            };
            let settings = settings
                .map(|(value, stored)| documents::save(files.settings.as_ref(), SETTINGS_FILE, &*value, &stored));
            let ui_state = ui_state
                .map(|(value, stored)| documents::save(files.ui_state.as_ref(), UI_STATE_FILE, &value, &stored));
            let mut state = self.state();
            let settings = settings.and_then(|written| state.settings.wrote(SETTINGS_FILE, written, now));
            let ui_state = ui_state.and_then(|written| state.ui_state.wrote(UI_STATE_FILE, written, now));
            drop(state);
            self.report(settings.into_iter().chain(ui_state));
            on_loaded
        };
        self.loaded(on_loaded);
    }

    fn arm(&self) {
        if self.shared.files.is_none() {
            return;
        }
        let now = self.shared.runtime.now();
        let deadline = {
            let mut state = self.state();
            if !state.loaded {
                return;
            }
            let deadlines = [state.settings.deadline(), state.ui_state.deadline()];
            let Some(deadline) = deadlines.into_iter().flatten().min() else {
                return;
            };
            if state.timers.iter().any(|timer| *timer <= deadline) {
                return;
            }
            state.timers.push(deadline);
            deadline
        };
        let delay = deadline.saturating_duration_since(now);
        let prefs = self.clone();
        if !self
            .shared
            .runtime
            .spawn_after(delay, Box::new(move || prefs.tick(deadline)))
        {
            self.state().timers.retain(|timer| *timer != deadline);
        }
    }

    fn tick(&self, timer: Instant) {
        self.state().timers.retain(|armed| *armed != timer);
        self.write(false);
        self.arm();
    }
}

fn rebased<T: Document>(edited: &T, loaded: &T) -> T {
    documents::rebase(&T::default(), edited, loaded)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[path = "prefs_tests.rs"]
mod tests;
