//! The suggestion list's states: closed, waiting for the catalog, open with one suggestion
//! selected, or saying that there is none. Stepping it touches neither the editor nor the screen.

use std::ops::Range;

use quary_core::complete::{Completion, Suggestion, SuggestionKind};
use rune::machine::Effects;

use super::view::kind_label;

/// What the list says when the user asked for suggestions and there are none.
pub const NOTHING: &str = "No suggestions";
/// What it says when the caret is further into a script than one lookup reads.
pub const TOO_LONG: &str = "The script is too long to read at once; ask again";
/// What it says while the catalog may still bring some.
pub const LOADING: &str = "Loading suggestions…";

/// The text and the caret a list belongs to: after any other change it says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub revision: u64,
    pub caret: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Closed,
    /// Nothing to list yet, while the catalog still loads.
    Waiting { spot: Spot, asked: bool },
    Open {
        spot: Spot,
        asked: bool,
        replace: Range<usize>,
        items: Vec<Suggestion>,
        active: usize,
        /// Whether an arrow selected it.
        is_chosen: bool,
        /// Whether Return takes the selected suggestion. Not where the word is as likely a new
        /// name, nor when the list came later than the word or another suggestion took the first
        /// place of one that was seen, until an arrow selects one.
        takes_return: bool,
    },
    /// The user asked, and there is nothing to list.
    Nothing { spot: Spot, message: &'static str },
}

/// What of a list is on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown<'a> {
    Items(&'a [Suggestion], usize),
    Message(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Suggestions were looked up at `spot`. `loading` when the catalog may still bring more, and
    /// `is_too_long` when the caret's statement was not reached.
    Found {
        spot: Spot,
        asked: bool,
        completion: Option<Completion>,
        loading: bool,
        is_too_long: bool,
        /// Whether the list that is open now has been on screen.
        is_seen: bool,
    },
    /// Selects the suggestion that many places further, wrapping round at either end.
    Move(isize),
    /// Takes the selected suggestion.
    Accept,
    /// Takes the suggestion at an index.
    Choose(usize),
    Dismiss,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Have VoiceOver say it.
    Say(String),
    /// Put `sql` in the place of the bytes `replace`.
    Insert { replace: Range<usize>, sql: String },
}

impl Phase {
    /// Where the list was looked up, and whether the user asked for it, unless it is closed.
    pub fn looked_up(&self) -> Option<(Spot, bool)> {
        match self {
            Phase::Closed => None,
            Phase::Nothing { spot, .. } => Some((*spot, true)),
            Phase::Waiting { spot, asked } | Phase::Open { spot, asked, .. } => Some((*spot, *asked)),
        }
    }

    /// What to draw; a list that waits says so only to a user who asked for it.
    pub fn shown(&self) -> Option<Shown<'_>> {
        match self {
            Phase::Open { items, active, .. } => Some(Shown::Items(items, *active)),
            &Phase::Nothing { message, .. } => Some(Shown::Message(message)),
            Phase::Waiting { asked: true, .. } => Some(Shown::Message(LOADING)),
            Phase::Closed | Phase::Waiting { asked: false, .. } => None,
        }
    }

    pub fn selected(&self) -> Option<&Suggestion> {
        match self {
            Phase::Open { items, active, .. } => items.get(*active),
            Phase::Closed | Phase::Waiting { .. } | Phase::Nothing { .. } => None,
        }
    }

    /// Whether the list acts on Return, Tab or an arrow, as `is_return` says, or on Escape alone.
    pub fn takes(&self, is_return: bool) -> bool {
        matches!(self, Phase::Open { takes_return, .. } if *takes_return || !is_return)
    }
}

/// What VoiceOver reads for a suggestion: its text, what it is, and its type, schema or arguments.
pub fn spoken(suggestion: &Suggestion) -> String {
    let mut said = format!("{}, {}", suggestion.label, kind_label(suggestion.kind));
    if let Some(detail) = suggestion
        .detail
        .as_deref()
        .filter(|_| suggestion.kind != SuggestionKind::Join)
    {
        said.push_str(", ");
        said.push_str(detail);
    }
    said
}

pub fn step(phase: &mut Phase, event: Event) -> Effects<Effect> {
    match event {
        Event::Found {
            spot,
            asked,
            completion,
            loading,
            is_too_long,
            is_seen,
        } => {
            let nothing = if is_too_long { TOO_LONG } else { NOTHING };
            match completion {
                Some(completion) if !completion.items.is_empty() => open(phase, spot, asked, completion, is_seen),
                completion => found_none(phase, spot, asked, loading && completion.is_some(), nothing),
            }
        }
        Event::Move(by) => {
            let Phase::Open {
                items,
                active,
                is_chosen,
                takes_return,
                ..
            } = phase
            else {
                return Effects::none();
            };
            let len = isize::try_from(items.len()).unwrap_or(isize::MAX).max(1);
            let from = isize::try_from(*active).unwrap_or(0);
            *is_chosen = true;
            *takes_return = true;
            *active = usize::try_from((from + by).rem_euclid(len)).unwrap_or(0);
            let said = phase.selected().map(spoken);
            said.map_or_else(Effects::none, |said| Effects::one(Effect::Say(said)))
        }
        Event::Accept => {
            let active = match phase {
                Phase::Open { active, .. } => *active,
                _ => 0,
            };
            choose(phase, active)
        }
        Event::Choose(index) => choose(phase, index),
        Event::Dismiss => {
            *phase = Phase::Closed;
            Effects::none()
        }
    }
}

/// Shows what was looked up. At the same spot the selected suggestion stays selected wherever it
/// moved to and however it is inserted now, except that a user who asked and chose none yet keeps the
/// best one selected, at the top of the list. When another one took the place of what was seen, Return
/// waits for an arrow, so what loads later never puts another one under it.
fn open(phase: &mut Phase, spot: Spot, asked: bool, completion: Completion, is_seen: bool) -> Effects<Effect> {
    let before = std::mem::take(phase);
    let is_same_spot = before.looked_up().is_some_and(|(old, _)| old == spot);
    let kept = before.selected().filter(|_| is_same_spot);
    let kept_at = kept.and_then(|kept| completion.items.iter().position(|item| item.means_the_same(kept)));
    let was_chosen = matches!(before, Phase::Open { is_chosen: true, .. });
    let active = kept_at.filter(|_| was_chosen || !asked).unwrap_or(0);
    let is_replaced = is_same_spot && kept_at != Some(active);
    let has_waited = is_same_spot && matches!(before, Phase::Waiting { .. });
    let takes_return = match &before {
        Phase::Open {
            takes_return,
            asked: had_asked,
            ..
        } if is_same_spot => {
            let could_take = *takes_return || (asked && !had_asked);
            could_take && (!is_replaced || (asked && !is_seen))
        }
        _ => asked || (!completion.tentative && !has_waited),
    };
    *phase = Phase::Open {
        spot,
        asked,
        replace: completion.replace,
        items: completion.items,
        active,
        is_chosen: was_chosen && is_same_spot && !is_replaced,
        takes_return,
    };
    match before {
        Phase::Open { .. } if !(asked && is_replaced) => Effects::none(),
        _ => Effects::one(Effect::Say(opened(phase, asked))),
    }
}

/// Nothing to list: waits while the catalog is `loading`, or says `nothing` to a user who asked.
fn found_none(phase: &mut Phase, spot: Spot, asked: bool, loading: bool, nothing: &'static str) -> Effects<Effect> {
    let before = std::mem::take(phase);
    if loading {
        *phase = Phase::Waiting { spot, asked };
        return match before {
            Phase::Waiting { asked: true, .. } => Effects::none(),
            _ if asked => Effects::one(Effect::Say(LOADING.to_owned())),
            _ => Effects::none(),
        };
    }
    if !asked {
        return Effects::none();
    }
    *phase = Phase::Nothing { spot, message: nothing };
    if before == *phase {
        return Effects::none();
    }
    Effects::one(Effect::Say(nothing.to_owned()))
}

/// What VoiceOver reads when a list opens: how many suggestions it holds, and the first one when
/// the user asked for them.
fn opened(phase: &Phase, asked: bool) -> String {
    let count = match phase {
        Phase::Open { items, .. } => items.len(),
        _ => 0,
    };
    let count = match count {
        1 => "1 suggestion".to_owned(),
        count => format!("{count} suggestions"),
    };
    match phase.selected().filter(|_| asked) {
        Some(first) => format!("{count}: {}", spoken(first)),
        None => count,
    }
}

fn choose(phase: &mut Phase, index: usize) -> Effects<Effect> {
    match std::mem::take(phase) {
        Phase::Open { replace, items, .. } => match items.into_iter().nth(index) {
            Some(suggestion) => Effects::one(Effect::Insert {
                replace,
                sql: suggestion.insert,
            }),
            None => Effects::none(),
        },
        Phase::Closed | Phase::Waiting { .. } | Phase::Nothing { .. } => Effects::none(),
    }
}
