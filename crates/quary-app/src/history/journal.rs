//! The history of one connection, shared by every window on it, and the thread that keeps the
//! files. A saved connection's history is read and written there, in order; any other lives in
//! memory until its window closes.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use quary_core::connection::{ConnectionId, StorageError};
use quary_core::history::{Entry, HistoryFile, Ledger, Limits, Write};
use rune::AppHandle;

use crate::state::AppState;

/// Where a history stands with its file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Keeping {
    /// It has no file.
    #[default]
    InMemory,
    /// Its file is still being read.
    Loading,
    /// Its file is up to date, or about to be.
    OnDisk,
    /// Its file could not be read, so it is left as it is until the history is cleared.
    Unreadable,
}

/// What the windows on a connection and the thread that keeps its file share.
#[derive(Default)]
pub struct Shared {
    pub ledger: Ledger,
    pub keeping: Keeping,
    /// Whether the statements that run are recorded.
    pub recording: bool,
    /// Counts the changes to the entries.
    pub revision: u64,
    /// Why the file could not be read or written.
    pub notice: Option<String>,
}

type Handle = Arc<Mutex<Shared>>;

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the thread that keeps the files does, in the order it was asked.
enum Task {
    Load(Handle, HistoryFile),
    Sync(Handle, HistoryFile),
    /// The connection was deleted, and its history with it.
    Forget(HistoryFile),
    /// Everything asked before is done.
    Flushed(Box<dyn FnOnce() + Send>),
}

/// What a window has to be told of a task.
enum Told {
    Nothing,
    /// Something it shows changed.
    Redraw,
    /// A deleted connection's history is still on disk, and why.
    NotDeleted(String),
}

/// Does the tasks, and remembers what could not be written to try it again when the app quits.
#[derive(Default)]
struct Files {
    failed: Vec<Failed>,
}

/// A file that does not hold what it should.
struct Failed {
    file: HistoryFile,
    /// The history it should hold; `None` when its connection was deleted, and so should it be.
    history: Option<Handle>,
}

impl Files {
    fn run(&mut self, task: Task) -> Told {
        match task {
            Task::Load(shared, file) => {
                load(&shared, &file);
                self.sync(shared, file);
                Told::Redraw
            }
            Task::Sync(shared, file) => match self.sync(shared, file) {
                true => Told::Redraw,
                false => Told::Nothing,
            },
            Task::Forget(file) => match self.forget(file) {
                Ok(()) => Told::Nothing,
                Err(err) => Told::NotDeleted(format!("The connection's query history is still there: Quary {err}.")),
            },
            Task::Flushed(done) => {
                for Failed { file, history } in std::mem::take(&mut self.failed) {
                    match history {
                        Some(shared) => {
                            self.sync(shared, file);
                        }
                        None => {
                            let _ = self.forget(file);
                        }
                    }
                }
                done();
                Told::Nothing
            }
        }
    }

    /// Writes what the file does not hold yet, with the history free to change meanwhile, and
    /// says whether the notice changed.
    fn sync(&mut self, shared: Handle, file: HistoryFile) -> bool {
        let write = {
            let mut s = lock(&shared);
            if s.keeping != Keeping::OnDisk {
                return false;
            }
            s.ledger.take_write()
        };
        let Some(write) = write else { return false };
        let notice = file.write(&write).err().map(|err| format!("Quary {err}."));
        self.failed.retain(|failed| failed.file != file);
        let changed = {
            let mut s = lock(&shared);
            if notice.is_some() {
                s.ledger.write_failed();
            }
            let changed = s.notice != notice;
            s.notice.clone_from(&notice);
            changed
        };
        if notice.is_some() {
            self.failed.push(Failed {
                file,
                history: Some(shared),
            });
        }
        changed
    }

    fn forget(&mut self, file: HistoryFile) -> Result<(), StorageError> {
        self.failed.retain(|failed| failed.file != file);
        let deleted = file.write(&Write::Remove);
        if deleted.is_err() {
            self.failed.push(Failed { file, history: None });
        }
        deleted
    }
}

fn load(shared: &Mutex<Shared>, file: &HistoryFile) {
    let read = file.read();
    let mut s = lock(shared);
    if s.keeping != Keeping::Loading {
        return;
    }
    match read {
        Ok(stored) => {
            s.ledger.loaded(stored);
            s.keeping = Keeping::OnDisk;
            s.revision += 1;
        }
        Err(err) => {
            s.keeping = Keeping::Unreadable;
            s.notice = Some(format!("Quary {err}. What runs now is not saved."));
        }
    }
}

/// Runs the tasks: a thread, or in tests the caller's.
#[derive(Clone)]
enum Keeper {
    Thread(Sender<Task>),
    #[cfg(test)]
    InPlace(Arc<Mutex<Files>>),
}

impl Keeper {
    fn start(app: AppHandle<AppState>) -> std::io::Result<Keeper> {
        let (tasks, queue) = mpsc::channel();
        let mut files = Files::default();
        rune::task::serve("quary.history", queue, move |task: Task| {
            match files.run(task) {
                Told::Nothing => {}
                Told::Redraw => app.update(|_, _| {}),
                Told::NotDeleted(why) => app.update(move |s, _| s.welcome.notice = Some(why)),
            }
            ControlFlow::Continue(())
        })?;
        Ok(Keeper::Thread(tasks))
    }

    fn give(&self, task: Task) {
        match self {
            Keeper::Thread(tasks) => {
                let _ = tasks.send(task);
            }
            #[cfg(test)]
            Keeper::InPlace(files) => {
                files.lock().unwrap_or_else(PoisonError::into_inner).run(task);
            }
        }
    }
}

/// A connection's history, as its windows reach it.
#[derive(Clone)]
pub struct Journal {
    shared: Handle,
    file: Option<(Keeper, HistoryFile)>,
}

impl Journal {
    /// A history without a file.
    pub fn in_memory() -> Journal {
        Journal {
            shared: Arc::new(Mutex::new(Shared {
                recording: true,
                ..Shared::default()
            })),
            file: None,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    fn sync(&self) {
        if let Some((keeper, file)) = &self.file {
            keeper.give(Task::Sync(Arc::clone(&self.shared), file.clone()));
        }
    }

    /// Adds a statement that ran, unless the connection's history is off.
    pub fn record(&self, entry: Entry) {
        {
            let mut s = self.lock();
            if !s.recording || !s.ledger.push(entry) {
                return;
            }
            s.revision += 1;
        }
        self.sync();
    }

    pub fn is_recording(&self) -> bool {
        self.lock().recording
    }

    pub fn set_recording(&self, on: bool) {
        self.lock().recording = on;
    }

    /// Whether clearing would delete nothing, on screen or in the file.
    pub fn is_empty(&self) -> bool {
        let shared = self.lock();
        shared.ledger.is_empty() && shared.keeping != Keeping::Unreadable
    }

    /// Takes one entry out, and out of the file.
    pub fn remove(&self, id: u64) {
        {
            let mut s = self.lock();
            if !s.ledger.remove(id) {
                return;
            }
            s.revision += 1;
        }
        self.sync();
    }

    /// Takes every entry out, and deletes the file, also one that could not be read.
    pub fn clear(&self) {
        {
            let mut s = self.lock();
            s.ledger.clear();
            s.revision += 1;
            s.notice = None;
            if s.keeping == Keeping::Unreadable {
                s.keeping = Keeping::OnDisk;
            }
        }
        self.sync();
    }
}

/// The histories of the connections with a window open.
#[derive(Default)]
pub struct Histories {
    /// The app's folder; `None` keeps every history in memory, as scenes and tests do.
    folder: Option<PathBuf>,
    keeper: Option<Keeper>,
    open: HashMap<ConnectionId, Weak<Mutex<Shared>>>,
}

impl Histories {
    /// Keeps the histories of saved connections in `folder` from now on.
    pub fn keep_in(&mut self, folder: PathBuf, app: AppHandle<AppState>) {
        if let Ok(keeper) = Keeper::start(app) {
            self.folder = Some(folder);
            self.keeper = Some(keeper);
        }
    }

    /// [`Histories::keep_in`] with every read and write done at once.
    #[cfg(test)]
    pub fn keep_in_place(&mut self, folder: PathBuf) {
        self.folder = Some(folder);
        self.keeper = Some(Keeper::InPlace(Arc::default()));
    }

    fn file(&self, connection: &ConnectionId) -> Option<(Keeper, HistoryFile)> {
        let (folder, keeper) = (self.folder.as_ref()?, self.keeper.as_ref()?);
        Some((keeper.clone(), HistoryFile::new(folder, connection)))
    }

    /// The history of the saved connection `connection`, which every window on it shares, read
    /// from its file by the first one; a history of its own for any other. `recording` says
    /// whether a history not open yet records.
    pub fn journal(&mut self, connection: Option<&ConnectionId>, recording: bool) -> Journal {
        let Some(connection) = connection else {
            return Journal::in_memory();
        };
        let file = self.file(connection);
        if let Some(shared) = self.open.get(connection).and_then(Weak::upgrade) {
            return Journal { shared, file };
        }
        let shared = Arc::new(Mutex::new(Shared {
            ledger: Ledger::new(Limits::default()),
            keeping: match file {
                Some(_) => Keeping::Loading,
                None => Keeping::InMemory,
            },
            recording,
            ..Shared::default()
        }));
        self.open.insert(connection.clone(), Arc::downgrade(&shared));
        if let Some((keeper, file)) = &file {
            keeper.give(Task::Load(Arc::clone(&shared), file.clone()));
        }
        Journal { shared, file }
    }

    /// Deletes the history of a connection that was deleted. A window still open on it keeps
    /// what it lists, in memory.
    pub fn forget(&mut self, connection: &ConnectionId) {
        if let Some(shared) = self.open.remove(connection).and_then(|shared| shared.upgrade()) {
            lock(&shared).keeping = Keeping::InMemory;
        }
        if let Some((keeper, file)) = self.file(connection) {
            keeper.give(Task::Forget(file));
        }
    }

    /// Calls `done` once everything recorded so far is written and what failed was tried again.
    pub fn flush(&self, done: impl FnOnce() + Send + 'static) {
        match &self.keeper {
            Some(keeper) => keeper.give(Task::Flushed(Box::new(done))),
            None => done(),
        }
    }

    /// [`Histories::flush`], holding the caller up until it is done, for `wait` at most.
    pub fn flush_within(&self, wait: Duration) {
        let (done, flushed) = mpsc::channel();
        self.flush(move || {
            let _ = done.send(());
        });
        let _ = flushed.recv_timeout(wait);
    }
}
