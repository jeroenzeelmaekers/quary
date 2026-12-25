//! The welcome window: the saved connections, grouped and searchable, each a key away from a
//! window of its own, and the demo database. The store is read and written, and the Keychain
//! asked, off the UI thread. New and Edit open the connection form over the list.

mod commands;
mod intro;
pub mod scenes;
mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use quary_core::connection::{
    ConnectionConfig, ConnectionFilter, ConnectionId, ConnectionStore, GroupId, Password, Step, StoreError, Timestamp,
    after_removing, format_connection_url, keep, looks_like_connection_url, reachable, sections, step,
};
use quary_core::diagnostics::{Level, Redacted};
use quary_core::secrets::{SecretKind, SecretVault, Secrets};
use quary_core::storage::{FileStorage, Storage};
use rune::TextEdit;
use rune_kit::shell::Reorder;

use crate::connection_form::{ConnectionForm, Spare};
use crate::diagnostics;
use crate::keychain::Keychain;
use crate::prefs;
use crate::source::{Source, no_driver};
use crate::state::AppState;
use crate::transfer::Transfer;
use crate::windows;
use crate::workspace::{Again, WorkspaceId};

#[cfg(test)]
pub(crate) use commands::EDIT;
pub use commands::{COMMANDS, CONNECT, DELETE, DEMO, DUPLICATE, FIND, NEW, context_menu};
#[cfg(test)]
use commands::{COPY_URL, NEW_FROM_URL};
pub use view::view;

/// The connection store's file, in the app's folder beside the preferences.
pub const CONNECTIONS_FILE: &str = "connections.json";

/// Saved secrets in a persistent store, and "never save" ones for the session.
pub type Vault = SecretVault<Arc<dyn Secrets>>;

/// Where the connection store is kept, shared with the thread that writes it.
pub type SharedStorage = Arc<dyn Storage + Send + Sync>;

/// The saved connections as the welcome window lists them.
#[derive(Debug, Default, PartialEq)]
pub enum Saved {
    #[default]
    Loading,
    Loaded(ConnectionStore),
    Failed(String),
}

pub struct Welcome {
    pub saved: Saved,
    pub search: TextEdit,
    /// Whether the search held `://` before its last change, which tells a URL that was pasted
    /// from one being typed.
    search_had_scheme: bool,
    pub selected: Option<ConnectionId>,
    /// The sections folded shut, by group; `None` is the ungrouped connections.
    pub collapsed: BTreeSet<Option<GroupId>>,
    /// The connection the delete confirmation asks about.
    pub confirm_delete: Option<ConnectionId>,
    /// The last thing that went wrong out of sight: a save, a Keychain read or delete.
    pub notice: Option<String>,
    /// Each section's drag to reorder, by group.
    pub reorder: BTreeMap<Option<GroupId>, Reorder>,
    pub vault: Arc<Vault>,
    /// `None` until the store has been read from a file, so nothing is written over a file that
    /// was never read.
    pub storage: Option<SharedStorage>,
    /// The connection form, while it is open.
    pub form: Option<ConnectionForm>,
    /// Counts forms ever opened, so each has an id of its own.
    pub forms_opened: u64,
    /// What a form control's handler edits once the form has closed under it.
    pub form_spare: Spare,
    pub transfer: Transfer,
    /// Whether there was no file of connections, and none has been written since.
    pub first_run: bool,
    issued: u64,
    written: Arc<Mutex<u64>>,
}

impl Default for Welcome {
    fn default() -> Welcome {
        Welcome::with_secrets(Arc::new(Keychain::default()))
    }
}

impl Welcome {
    pub fn with_secrets(saved: Arc<dyn Secrets>) -> Welcome {
        Welcome {
            saved: Saved::Loading,
            search: TextEdit::default(),
            search_had_scheme: false,
            selected: None,
            collapsed: BTreeSet::new(),
            confirm_delete: None,
            notice: None,
            reorder: BTreeMap::new(),
            vault: Arc::new(SecretVault::new(saved)),
            storage: None,
            form: None,
            forms_opened: 0,
            form_spare: Spare::default(),
            transfer: Transfer::default(),
            first_run: false,
            issued: 0,
            written: Arc::default(),
        }
    }

    /// Whether a sheet or a question is open over the list.
    pub fn has_overlay(&self) -> bool {
        self.form.is_some() || self.confirm_delete.is_some() || self.transfer.is_asking()
    }

    pub fn store(&self) -> Option<&ConnectionStore> {
        match &self.saved {
            Saved::Loaded(store) => Some(store),
            Saved::Loading | Saved::Failed(_) => None,
        }
    }

    pub(crate) fn store_mut(&mut self) -> Option<&mut ConnectionStore> {
        match &mut self.saved {
            Saved::Loaded(store) => Some(store),
            Saved::Loading | Saved::Failed(_) => None,
        }
    }

    /// Empties the search and the memory of what was typed in it.
    fn clear_search(&mut self) {
        self.search = TextEdit::default();
        self.search.focused = true;
        self.search_had_scheme = false;
        self.reselect();
    }

    pub fn filter(&self) -> ConnectionFilter {
        ConnectionFilter::new(&self.search.text)
    }

    /// Whether a section is folded shut: never while searching, so every match shows.
    pub fn is_collapsed(&self, group: Option<&GroupId>) -> bool {
        self.filter().is_empty() && self.collapsed.contains(&group.cloned())
    }

    pub fn toggle(&mut self, group: Option<GroupId>) {
        if !self.collapsed.remove(&group) {
            self.collapsed.insert(group);
        }
        self.reselect();
    }

    /// The connections the arrow keys move through, top to bottom.
    pub fn reachable(&self) -> Vec<ConnectionId> {
        let Some(store) = self.store() else {
            return Vec::new();
        };
        reachable(&sections(store, &self.filter()), |group| self.is_collapsed(group))
    }

    pub fn step(&mut self, to: Step) {
        self.selected = step(&self.reachable(), self.selected.as_ref(), to);
    }

    /// Keeps the selection on a connection still in reach, else the first.
    pub fn reselect(&mut self) {
        self.selected = keep(&self.reachable(), self.selected.as_ref());
    }

    pub fn select(&mut self, id: &ConnectionId) {
        self.selected = Some(id.clone());
    }

    pub fn selected_config(&self) -> Option<&ConnectionConfig> {
        self.store()?.connection(self.selected.as_ref()?)
    }

    /// The selected connection as a URL, without its password.
    pub fn selected_url(&self) -> Option<String> {
        self.selected_config().map(|config| format_connection_url(config, None))
    }

    fn loaded(&mut self, saved: Saved) {
        self.saved = saved;
        self.reselect();
        self.search.focused = true;
    }
}

/// Reads the connection store off the UI thread, then lists what it holds. Once read, the
/// window's copy is the one that counts: it is written back after each change, so it is not read
/// again.
pub fn load(s: &mut AppState) {
    load_from(s, prefs::folder());
}

/// [`load`], from the file in `folder`; without one there is nothing to read.
pub(crate) fn load_from(s: &mut AppState, folder: Option<PathBuf>) {
    if matches!(s.welcome.saved, Saved::Loaded(_)) {
        s.welcome.search.focused = true;
        return;
    }
    if s.host.is_none() {
        return;
    }
    let Some(folder) = folder else {
        s.welcome.loaded(Saved::Loaded(ConnectionStore::new()));
        return;
    };
    let storage: SharedStorage = Arc::new(FileStorage::new(folder.join(CONNECTIONS_FILE)));
    s.welcome.storage = None;
    let reader = Arc::clone(&storage);
    off_ui(
        s,
        "quary.welcome.load",
        move || (matches!(reader.read(), Ok(None)), read(reader.as_ref())),
        move |s, (first_run, saved)| {
            s.welcome.first_run = first_run;
            if matches!(saved, Saved::Loaded(_)) {
                s.welcome.storage = Some(storage);
            }
            s.welcome.loaded(saved);
        },
    );
}

fn read(storage: &dyn Storage) -> Saved {
    match ConnectionStore::load(storage) {
        Ok(store) => Saved::Loaded(store),
        Err(err) => {
            diagnostics::note(
                Level::Error,
                &Redacted::fixed("The saved connections could not be read"),
            );
            Saved::Failed(err.to_string())
        }
    }
}

/// Runs `work` on a worker thread and hands its result to `done` on the UI thread; in tests,
/// where no app runs, both run at once in turn.
pub(crate) fn off_ui<R: Send + 'static>(
    s: &mut AppState,
    name: &'static str,
    work: impl FnOnce() -> R + Send + 'static,
    done: impl FnOnce(&mut AppState, R) + Send + 'static,
) {
    let Some(host) = &s.host else {
        let result = work();
        done(s, result);
        return;
    };
    let app = host.app.clone();
    let spawned = rune::task::spawn(name, move || {
        let result = work();
        app.update(move |s, _| done(s, result));
    });
    if let Err(err) = spawned {
        s.welcome.notice = Some(err.to_string());
    }
}

/// Writes `store` unless a newer change was written already: writes run on worker threads and
/// may finish out of order.
fn write_newest(
    written: &Mutex<u64>,
    change: u64,
    store: &ConnectionStore,
    storage: &dyn Storage,
) -> Result<(), StoreError> {
    let mut last = written.lock().unwrap_or_else(PoisonError::into_inner);
    if change <= *last {
        return Ok(());
    }
    store.save(storage)?;
    *last = change;
    Ok(())
}

/// Saves the store, atomically and off the UI thread.
pub(crate) fn persist(s: &mut AppState) {
    let w = &mut s.welcome;
    let (Some(storage), Some(store)) = (w.storage.clone(), w.store().cloned()) else {
        return;
    };
    w.first_run = false;
    w.issued += 1;
    let (change, written) = (w.issued, Arc::clone(&w.written));
    off_ui(
        s,
        "quary.welcome.save",
        move || write_newest(&written, change, &store, storage.as_ref()),
        |s, saved| {
            if let Err(err) = saved {
                diagnostics::note(
                    Level::Error,
                    &Redacted::fixed("The saved connections could not be written"),
                );
                s.welcome.notice = Some(format!("The connections could not be saved: {err}"));
            }
        },
    );
}

/// The source for `config` once its password was read, which can take as long as the Keychain
/// asks the user. It connects where the connection pointed when it was opened; of what was saved
/// meanwhile it takes a stricter environment but not a less strict one, since only the last of
/// several edits is known.
fn source_after_wait(
    config: &ConnectionConfig,
    password: Option<&Password>,
    store: Option<&ConnectionStore>,
) -> Option<Source> {
    let mut source = Source::saved(config, password)?;
    if let Some(now) = store.and_then(|store| store.connection(&config.id)) {
        source.follow(now, now);
    }
    Some(source)
}

/// Runs `done` once the latest change to the connections is written, writing it when no worker
/// has yet, for the quit hooks.
pub fn flush_then(s: &AppState, done: impl FnOnce() + Send + 'static) {
    let w = &s.welcome;
    let (Some(storage), Some(store)) = (w.storage.clone(), w.store().cloned()) else {
        done();
        return;
    };
    let (change, written) = (w.issued, Arc::clone(&w.written));
    let _ = rune::task::spawn("quary.welcome.flush", move || {
        let _ = write_newest(&written, change, &store, storage.as_ref());
        done();
    });
}

/// Opens a window on a saved connection.
pub fn connect(s: &mut AppState, id: &ConnectionId) {
    connect_then(s, id, |_, _| {});
}

/// [`connect`], then `then` with the workspace that opened.
pub fn connect_then(
    s: &mut AppState,
    id: &ConnectionId,
    then: impl FnOnce(&mut AppState, WorkspaceId) + Send + 'static,
) {
    with_source(s, id, move |s, source| {
        let opened = windows::open_workspace(s, source);
        then(s, opened);
    });
}

/// Connects the window of `workspace` again as the saved connection `id` now says, under the tabs
/// it has. When it closed, came back or holds a transaction meanwhile, it is left alone, and
/// `or_open` says whether a window of its own opens instead.
pub fn reconnect(s: &mut AppState, id: &ConnectionId, workspace: WorkspaceId, or_open: bool) {
    with_source(s, id, move |s, source| {
        let taken = s.workspace(workspace).map(|w| w.takes(&source));
        if let Some(w) = s.workspace_mut(workspace).filter(|_| taken == Some(true)) {
            w.connect_again(Again::With(Box::new(source)));
            windows::show_workspace(s, workspace);
            return;
        }
        let name = source.name.clone();
        if or_open {
            windows::open_workspace(s, source);
        }
        if taken == Some(false) {
            let instead = if or_open {
                "The changed connection opened in a window of its own."
            } else {
                "Connect again to use what changed."
            };
            s.welcome.notice = Some(format!(
                "{name} was saved, but the window it was edited from is in use and kept its connection. {instead}"
            ));
        }
    });
}

/// Hands `then` what a saved connection connects through, with its password read from the
/// Keychain on the way.
fn with_source(s: &mut AppState, id: &ConnectionId, then: impl FnOnce(&mut AppState, Source) + Send + 'static) {
    let Some(config) = s.welcome.store().and_then(|store| store.connection(id)).cloned() else {
        return;
    };
    if let Some(reason) = no_driver(config.driver) {
        s.welcome.notice = Some(reason);
        return;
    }
    if let Some(store) = s.welcome.store_mut()
        && store.mark_used(id, Timestamp::now()).is_ok()
    {
        persist(s);
    }
    let vault = Arc::clone(&s.welcome.vault);
    let key = config.id.clone();
    off_ui(
        s,
        "quary.welcome.connect",
        move || vault.get(&key, SecretKind::DatabasePassword),
        move |s, password| {
            let (password, unread) = match password {
                Ok(password) => (password, None),
                Err(err) => {
                    s.welcome.notice = Some(format!("{err}; connecting without it."));
                    (None, Some(err.reason))
                }
            };
            open_saved(s, &config, password.as_ref(), |s, source| {
                let source = match unread {
                    Some(reason) => source.with_unread_password(reason),
                    None => source,
                };
                then(s, source);
            });
        },
    );
}

/// Hands `then` the source for `config`, unless the connection was deleted while the Keychain was
/// asked: its history would get a file that nothing deletes.
fn open_saved(
    s: &mut AppState,
    config: &ConnectionConfig,
    password: Option<&Password>,
    then: impl FnOnce(&mut AppState, Source),
) {
    let store = s.welcome.store().filter(|store| store.connection(&config.id).is_some());
    if store.is_some()
        && let Some(source) = source_after_wait(config, password, store)
    {
        then(s, source);
    }
}

/// Deletes a connection's secrets off the UI thread, then the connection itself. When the
/// secrets cannot be deleted the connection stays, so deleting it again retries; a secret that
/// was never stored counts as deleted.
pub fn delete(s: &mut AppState, id: &ConnectionId) {
    s.welcome.confirm_delete = None;
    s.welcome.search.focused = true;
    if s.welcome.store().and_then(|store| store.connection(id)).is_none() {
        return;
    }
    let vault = Arc::clone(&s.welcome.vault);
    let (forget, id) = (id.clone(), id.clone());
    off_ui(
        s,
        "quary.welcome.forget",
        move || vault.forget_connection(&forget),
        move |s, forgotten| match forgotten {
            Ok(()) => remove(s, &id),
            Err(err) => {
                s.welcome.notice = Some(format!("The connection was kept: {err}. Delete it again to retry."));
            }
        },
    );
}

fn remove(s: &mut AppState, id: &ConnectionId) {
    let w = &mut s.welcome;
    let before = w.reachable();
    let Some(store) = w.store_mut() else { return };
    if store.delete(id).is_err() {
        return;
    }
    if w.selected.as_ref() == Some(id) {
        w.selected = after_removing(&before, id);
    }
    w.reselect();
    s.histories.forget(id);
    persist(s);
    s.prefs.forget_connection(id);
}

/// Copies a connection, right after it, and selects the copy. Its secrets stay with the
/// original: the copy asks for them like a new connection.
pub fn duplicate(s: &mut AppState, id: &ConnectionId) {
    let Some(store) = s.welcome.store_mut() else { return };
    match store.duplicate(id, Timestamp::now()) {
        Ok(copy) => {
            s.welcome.selected = Some(copy);
            persist(s);
        }
        Err(err) => s.welcome.notice = Some(err.to_string()),
    }
}

/// Moves the connection at `from` among a section's connections to `to`.
pub fn reorder(s: &mut AppState, group: Option<&GroupId>, from: usize, to: usize) {
    let Some(store) = s.welcome.store_mut() else { return };
    let Some(id) = store.connections_in(group).nth(from).map(|config| config.id.clone()) else {
        return;
    };
    if from != to && store.move_connection(&id, group, to).is_ok() {
        persist(s);
    }
}

/// The search text changed: a connection URL pasted into it opens the form, anything else filters
/// the list. A URL being typed waits for Return.
fn searched(s: &mut AppState) {
    let has_scheme = s.welcome.search.text.contains("://");
    let had_scheme = std::mem::replace(&mut s.welcome.search_had_scheme, has_scheme);
    if had_scheme || !open_searched_url(s) {
        s.welcome.reselect();
    }
}

/// Opens the form on the connection URL in the search field and empties the field, which may hold
/// a password; `false` when it holds no URL.
fn open_searched_url(s: &mut AppState) -> bool {
    if !looks_like_connection_url(&s.welcome.search.text) || s.welcome.has_overlay() {
        return false;
    }
    let url = s.welcome.search.text.trim().to_owned();
    s.welcome.clear_search();
    crate::connection_form::open_on_url(s, Some(url));
    true
}

fn find(s: &mut AppState) {
    s.welcome.search.focused = true;
    let end = s.welcome.search.text.len();
    s.welcome.search.anchor = 0;
    s.welcome.search.focus = end;
}

/// Opens the connection form, for a new connection (`None`) or to edit one.
pub fn open_form(s: &mut AppState, editing: Option<&ConnectionId>) {
    crate::connection_form::open(s, editing);
}

#[cfg(test)]
mod tests;
