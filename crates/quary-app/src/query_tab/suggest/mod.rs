//! The suggestions under the editor's caret: when they are looked up, the keys they take while
//! their list is open, and how one lands in the text. `quary_core::complete` decides what they are.

mod list;
mod view;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::ops::Range;

use quary_core::complete::{Request, Wanted, complete, mentions_search_path};
use quary_core::dialect::Dialect;
use quary_core::schema::SchemaCache;
use quary_core::split::{StatementFinder, TYPING_BUDGET};
use rune::{Key, KeyEvent, LiveRegion, Mods, TextEdit, Tx};

use crate::state::AppState;
use crate::workspace::{Tab, TabAt, TabId, Workspace};

use super::QueryTab;
use list::{Effect, Event, Phase, Shown, Spot, step};

pub use view::{EDITOR, popup};

/// The bytes read to find the caret's statement when the user asks for suggestions, which may take
/// longer than a typed letter.
const ASKED_BUDGET: usize = 4 * 1024 * 1024;

/// A query tab's suggestions.
#[derive(Default)]
pub struct Suggest {
    finder: StatementFinder,
    phase: Phase,
    /// The length of the editor's text and its selection when the editor last changed either.
    seen: (usize, Range<usize>),
    /// Whether the list was drawn as it is now. Until then, and while the caret is scrolled out of
    /// sight, it takes no key: nobody saw what the key would do.
    is_drawn: Cell<bool>,
    /// Whether a run of this tab may have set the search path of its session.
    has_set_path: bool,
    /// What VoiceOver has still to say, for the next handler with a [`Tx`].
    unsaid: Option<String>,
}

fn look(sql: &TextEdit) -> (usize, Range<usize>) {
    let (from, to) = sql.range();
    (sql.text.len(), from..to)
}

/// Where the editor is, unless it is somewhere nothing can be suggested: with text selected, with
/// more than one caret, or while an input method composes.
fn spot(sql: &TextEdit) -> Option<Spot> {
    let (from, to) = sql.range();
    let is_plain = from == to && !sql.has_extra_carets() && !sql.is_composing();
    is_plain.then(|| Spot {
        revision: sql.content_revision(),
        caret: to,
    })
}

impl Suggest {
    /// Notes that the tab's session runs `sql`.
    pub fn ran(&mut self, sql: &str) {
        self.has_set_path |= mentions_search_path(sql);
    }

    /// What to draw of the list, when it belongs to where the editor is now.
    fn shown(&self, sql: &TextEdit) -> Option<Shown<'_>> {
        let is_here = self.phase.looked_up().map(|(at, _)| at) == spot(sql);
        self.phase.shown().filter(|_| is_here)
    }

    /// Notes that the text changed, and returns whether to look for suggestions: while a list is
    /// open or waiting, else after one typed character. Pasting, undoing and deleting open none.
    fn follows_edit(&mut self, sql: &TextEdit) -> bool {
        let now = look(sql);
        let (len, selected) = std::mem::replace(&mut self.seen, now.clone());
        let typed = sql.text.get(selected.start..now.1.end).unwrap_or_default();
        let is_one_character = typed.chars().count() == 1 && now.0 + selected.len() == len + typed.len();
        is_one_character || matches!(self.phase, Phase::Waiting { .. } | Phase::Open { .. })
    }

    /// Looks for suggestions at the caret, and returns what the catalog lacks to give more.
    fn find(&mut self, sql: &TextEdit, catalog: &SchemaCache, dialect: &dyn Dialect, asked: bool) -> Vec<Wanted> {
        let Some(spot) = spot(sql) else {
            self.take(Event::Dismiss);
            return Vec::new();
        };
        let budget = if asked { ASKED_BUDGET } else { TYPING_BUDGET };
        let statement = self.finder.around(&sql.text, dialect.flavor(), spot.caret, budget);
        let completion = statement.and_then(|statement| {
            complete(&Request {
                sql: &sql.text,
                statement,
                caret: spot.caret,
                asked,
                search_path_may_differ: self.has_set_path || mentions_search_path(&sql.text),
                dialect,
                catalog,
            })
        });
        let wanted = completion.as_ref().map(|c| c.wanted.clone()).unwrap_or_default();
        self.take(Event::Found {
            spot,
            asked,
            completion,
            loading: !wanted.is_empty() || catalog.is_loading(),
            is_too_long: self.finder.ran_short(),
            is_seen: self.is_drawn.get(),
        });
        wanted
    }

    /// Steps the list, and returns the text to insert if a suggestion was taken.
    fn take(&mut self, event: Event) -> Option<(Range<usize>, String)> {
        let is_move = matches!(event, Event::Move(_));
        let before = self.phase.selected().cloned();
        let was_shown = self.phase.shown().is_some();
        let mut insert = None;
        for effect in step(&mut self.phase, event) {
            match effect {
                Effect::Say(text) => self.unsaid = Some(text),
                Effect::Insert { replace, sql } => insert = Some((replace, sql)),
            }
        }
        if !is_move && (!was_shown || self.phase.selected() != before.as_ref()) {
            self.is_drawn.set(false);
        }
        insert
    }
}

/// Steps the list of `q` and puts a suggestion that was taken in the editor, as one undo step.
fn take(q: &mut QueryTab, event: Event) {
    let Some((replace, sql)) = q.suggest.take(event) else {
        return;
    };
    if q.sql.text.get(replace.clone()).is_none() {
        return;
    }
    q.sql.undo_group(|edit| {
        edit.set_selection(replace.start, replace.end);
        edit.insert(&sql);
    });
    q.suggest.seen = look(&q.sql);
}

fn find(w: &mut Workspace, tab: TabId, asked: bool) {
    let dialect = w.source.driver.dialect();
    let Some(q) = w.tabs.iter_mut().find(|t| t.id == tab).and_then(Tab::as_query_mut) else {
        return;
    };
    let wanted = q.suggest.find(&q.sql, &w.catalog, dialect, asked);
    w.load_for_suggestions(wanted);
}

/// The user asked for suggestions in the active tab.
pub fn ask(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    if let Some(q) = w.active_query_mut() {
        q.sql.focused = true;
        w.catalog.forget_failed_structures();
        find(w, tab, true);
    }
}

/// The catalog holds more than before: a list that is open or waiting is looked up again.
pub fn loaded(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(q) = w.active_query_mut() else { return };
    let Some((at, asked)) = q.suggest.phase.looked_up() else {
        return;
    };
    if spot(&q.sql) == Some(at) {
        find(w, tab, asked);
    } else {
        q.suggest.take(Event::Dismiss);
    }
}

/// Has VoiceOver say what the active tab's list has to say.
pub fn say(w: &mut Workspace, tx: &mut Tx) {
    if let Some(text) = w.active_query_mut().and_then(|q| q.suggest.unsaid.take()) {
        tx.announce(text, LiveRegion::Polite);
    }
}

/// The editor's text changed.
pub fn edited(s: &mut AppState, at: TabAt, tx: &mut Tx) {
    let Some(q) = s.query_mut(at) else { return };
    if !q.suggest.follows_edit(&q.sql) {
        return;
    }
    if let Some(w) = s.workspace_mut(at.workspace) {
        find(w, at.tab, false);
        say(w, tx);
    }
}

/// The editor's caret or selection moved, by an edit or on its own, which closes the list.
pub fn moved(s: &mut AppState, at: TabAt) {
    let Some(q) = s.query_mut(at) else { return };
    q.suggest.seen = look(&q.sql);
    if q.suggest.phase.looked_up().map(|(at, _)| at) != spot(&q.sql) {
        q.suggest.take(Event::Dismiss);
    }
}

pub fn dismiss(s: &mut AppState, at: TabAt) {
    if let Some(q) = s.query_mut(at) {
        q.suggest.take(Event::Dismiss);
    }
}

/// The suggestion at `index` was clicked.
fn choose(s: &mut AppState, at: TabAt, index: usize, tx: &mut Tx) {
    if let Some(q) = s.query_mut(at) {
        let event = if q.suggest.shown(&q.sql).is_some() {
            Event::Choose(index)
        } else {
            Event::Dismiss
        };
        take(q, event);
        tx.instant();
    }
}

/// Notes where the editor is before it reads a key, whatever moved its caret there.
pub fn before_key(s: &mut AppState, at: TabAt) {
    if let Some(q) = s.query_mut(at) {
        q.suggest.seen = look(&q.sql);
    }
}

/// The keys a list on screen takes before the editor: the arrows, Return, Tab and Escape, without
/// modifiers. `false` leaves the key to the editor, and closes the list if it was one of these.
pub fn key(s: &mut AppState, at: TabAt, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(q) = s.query_mut(at).filter(|_| ev.mods == Mods::NONE) else {
        return false;
    };
    let event = match ev.key {
        Key::Down => Event::Move(1),
        Key::Up => Event::Move(-1),
        Key::Enter | Key::Tab => Event::Accept,
        Key::Escape => Event::Dismiss,
        _ => return false,
    };
    let is_on_screen = q.suggest.is_drawn.get() && q.suggest.shown(&q.sql).is_some();
    let is_taken = event == Event::Dismiss || q.suggest.phase.takes(ev.key == Key::Enter);
    if !is_on_screen || !is_taken {
        q.suggest.take(Event::Dismiss);
        return false;
    }
    take(q, event);
    tx.instant();
    if let Some(w) = s.workspace_mut(at.workspace) {
        say(w, tx);
    }
    true
}
