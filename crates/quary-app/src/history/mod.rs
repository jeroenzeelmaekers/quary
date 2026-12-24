//! The query history: every statement a query tab ran on a connection, and the panel that
//! searches it and hands a statement back to an editor.

mod commands;
mod journal;
mod listing;
pub mod scenes;
mod view;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::{QuitCleanup, TextEdit, Tx};
use rune_kit::shell::PaneState;

use crate::prefs;
use crate::state::AppState;
use crate::welcome;
use crate::workspace::{Workspace, WorkspaceId};

#[cfg(test)]
pub use commands::CLEAR;
pub use commands::{COMMANDS, RECORD, TOGGLE};
pub use journal::{Histories, Journal};
pub use view::{confirm, view};

use listing::{Clock, Listing};

/// The key of the search field.
pub const SEARCH: &str = "history-search";
/// The key of the list's viewport.
const LIST: &str = "history-list";

/// How long a logout or shutdown is held up for the files. The system ends an app that takes long.
const SESSION_END_WAIT: Duration = Duration::from_millis(500);

const WIDTH: f32 = 320.0;
const MIN_WIDTH: f32 = 240.0;
const MAX_WIDTH: f32 = 560.0;

/// The history panel of one window, over the journal every window on the connection shares.
pub struct Panel {
    pub journal: Journal,
    pub pane: PaneState,
    pub search: TextEdit,
    /// The entry the arrow keys left; while the list does not hold it, its first is meant.
    selected: Option<u64>,
    /// Whether clearing everything waits for the user to confirm it.
    clearing: bool,
    clock: Clock,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    /// Counts the listings made, so no two have the same version.
    made: u64,
    built: Option<Built>,
}

/// The listing drawn last and what it was made of.
struct Built {
    revision: u64,
    query: String,
    today: (i32, u32, u32),
    listing: Arc<Listing>,
}

impl Panel {
    pub fn new(journal: Journal) -> Panel {
        Panel {
            journal,
            pane: PaneState::new(WIDTH).range(MIN_WIDTH, MAX_WIDTH).collapsed(),
            search: TextEdit::new(""),
            selected: None,
            clearing: false,
            clock: Clock::default(),
            cache: Mutex::default(),
        }
    }

    pub fn query(&self) -> &str {
        self.search.text.trim()
    }

    /// The entries the search finds, made again only once they, the search or the day changed.
    pub fn listing(&self) -> Arc<Listing> {
        let today = self.clock.today();
        let shared = self.journal.lock();
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(built) = cache.built.as_ref()
            && built.revision == shared.revision
            && built.query == self.query()
            && built.today == today
        {
            return Arc::clone(&built.listing);
        }
        cache.made += 1;
        let listing = Arc::new(Listing {
            version: cache.made,
            ..Listing::new(shared.ledger.history(), self.query(), self.clock)
        });
        cache.built = Some(Built {
            revision: shared.revision,
            query: self.query().to_owned(),
            today,
            listing: Arc::clone(&listing),
        });
        listing
    }

    /// Lets go of the listing, which holds the start of every statement, while none is shown.
    fn forget_listing(&self) {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner).built = None;
    }

    /// The entry the keys act on while the panel is open: the selected one, else the first.
    pub fn current(&self) -> Option<u64> {
        if !self.pane.is_open() || self.clearing {
            return None;
        }
        let listing = self.listing();
        self.selected
            .filter(|id| listing.ids.contains(id))
            .or(listing.ids.first().copied())
    }

    fn current_sql(&self) -> Option<String> {
        let id = self.current()?;
        let shared = self.journal.lock();
        shared.ledger.history().get(id).map(|record| record.entry.sql.clone())
    }

    fn step(&mut self, offset: isize, tx: &mut Tx) {
        self.selected = self.listing().step(self.current(), offset);
        if let Some(id) = self.selected {
            tx.scroll_into_view_in(LIST, listing::entry_key(id));
        }
    }

    /// The search changed: its first match is meant, and once it is empty again the entry that
    /// was meant last stays so, in view among the rest.
    fn searched(&mut self, tx: &mut Tx) {
        if !self.query().is_empty() {
            self.selected = self.listing().ids.first().copied();
            tx.scroll_to_y(LIST, 0.0);
        } else if let Some(id) = self.selected {
            tx.scroll_into_view_in(LIST, listing::entry_key(id));
        }
    }

    fn clear_search(&mut self, tx: &mut Tx) {
        self.search = TextEdit::new("");
        self.search.focused = true;
        self.searched(tx);
    }

    /// Whether the current entry was chosen, by the arrows, a click or a search, rather than
    /// being the newest for want of a choice. After a delete its neighbour counts as chosen.
    fn is_chosen(&self) -> bool {
        self.selected.is_some() && self.selected == self.current()
    }

    /// Deletes the entry the keys act on and selects its neighbour.
    fn delete_current(&mut self) {
        let Some(id) = self.current() else { return };
        self.selected = self.listing().after_removing(id);
        self.journal.remove(id);
    }

    /// Whether the question to clear the history is open.
    pub fn is_clearing(&self) -> bool {
        self.clearing
    }

    pub fn ask_to_clear(&mut self) {
        self.clearing = true;
    }

    /// Takes the question to clear the history back, as when the window asks another.
    pub fn keep_entries(&mut self) {
        self.clearing = false;
    }

    fn clear(&mut self) {
        self.clearing = false;
        self.selected = None;
        self.journal.clear();
    }
}

impl Workspace {
    /// Puts the current entry's SQL at the caret of the query in front, in place of what it has
    /// selected; in a new tab when no query is in front.
    fn insert_from_history(&mut self) {
        let Some(sql) = self.history.current_sql() else { return };
        if self.active_query().is_none() {
            self.open_query_tab();
        }
        if let Some(query) = self.active_query_mut() {
            query.sql.insert(&sql);
            query.sql.focused = true;
        }
        self.history.search.focused = false;
    }

    fn open_from_history(&mut self) {
        let Some(sql) = self.history.current_sql() else { return };
        let end = sql.len();
        self.open_query_with(sql);
        if let Some(query) = self.active_query_mut() {
            query.sql.set_caret(end);
            query.sql.focused = true;
        }
        self.history.search.focused = false;
    }

    /// Shows the panel with its search field focused, or hides it and hands the focus back to
    /// the editor.
    fn toggle_history(&mut self, tx: &mut Tx) {
        self.history.pane.toggle();
        if self.history.pane.is_open() {
            tx.focus(SEARCH, true);
            return;
        }
        self.history.search.focused = false;
        if let Some(query) = self.active_query_mut() {
            query.sql.focused = true;
        }
    }
}

/// The lens the split view finds the panel's pane through.
pub fn pane_mut(s: &mut AppState, id: WorkspaceId) -> &mut PaneState {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => &mut workspace.history.pane,
        None => &mut detached.pane,
    }
}

/// Turns recording on or off for the connection in front: for a saved one from now on, for any
/// other until its window closes.
fn toggle_recording(s: &mut AppState) {
    let Some(w) = s.current() else { return };
    let on = !w.history.journal.is_recording();
    w.history.journal.set_recording(on);
    let Some(id) = w.source.connection.clone() else {
        return;
    };
    let Some(store) = s.welcome.store_mut() else { return };
    let Some(mut config) = store.connection(&id).cloned() else {
        return;
    };
    config.no_history = !on;
    if store.update(config).is_ok() {
        welcome::persist(s);
    }
}

/// Keeps the histories of saved connections in the app's folder from now on. Called once the
/// first window is up, which a scene run never gets to, so a scene touches no file.
pub fn start(s: &mut AppState) {
    if let (Some(host), Some(folder)) = (&s.host, prefs::folder()) {
        let app = host.app.clone();
        s.histories.keep_in(folder, app);
    }
}

fn stop_runs(s: &mut AppState) {
    for workspace in &mut s.workspaces {
        workspace.stop_queries();
    }
}

/// The app quits: what still runs is recorded as stopped, and quitting waits for the files.
pub fn on_quit(s: &mut AppState, cleanup: QuitCleanup, _: &mut Tx) {
    stop_runs(s);
    s.histories.flush(move || cleanup.finish());
}

/// A logout, restart or shutdown, for which [`on_quit`] is not called and the app ends as soon as
/// this returns: the same, waiting for the files here, and not for long.
pub fn on_session_end(s: &mut AppState, _: &mut Tx) {
    if rune::session_ending() {
        stop_runs(s);
        s.histories.flush_within(SESSION_END_WAIT);
    }
}
