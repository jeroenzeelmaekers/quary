//! Editing one cell of a page: the editor is open on a cell or it is not, and while an input
//! method composes in it, the keys that would leave it belong to the input method.

use quary_core::selection::CellAt;
use rune::machine::Effects;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    /// The editor is open on this cell of the page.
    Editing(CellAt),
    /// An input method is composing in the editor on this cell.
    Composing(CellAt),
}

/// Where the active cell goes once the editor closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Stay,
    Down,
    Right,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The editor opens on a cell. An editor that is open has to close first.
    Open(CellAt),
    /// The cell the editor is open on is now at this place of the page.
    Moved(CellAt),
    /// Whether an input method is composing.
    Composing(bool),
    /// A key finished the edit.
    Done(Then),
    /// The editor lost the focus or its page: what was typed is kept.
    Settle,
    /// What was typed is dropped.
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Stage the text of the editor and close it.
    Stage,
    /// Close the editor without its text.
    Drop,
    /// Give the grid the focus back, with the active cell there.
    Go(Then),
}

impl Phase {
    /// The cell the editor is open on.
    pub fn at(self) -> Option<CellAt> {
        match self {
            Phase::Idle => None,
            Phase::Editing(at) | Phase::Composing(at) => Some(at),
        }
    }
}

pub fn step(phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (*phase, event) {
        (Phase::Idle, Event::Open(at)) => {
            *phase = Phase::Editing(at);
            Effects::none()
        }
        (Phase::Editing(_), Event::Moved(at)) => {
            *phase = Phase::Editing(at);
            Effects::none()
        }
        (Phase::Composing(_), Event::Moved(at)) => {
            *phase = Phase::Composing(at);
            Effects::none()
        }
        (Phase::Editing(at), Event::Composing(true)) => {
            *phase = Phase::Composing(at);
            Effects::none()
        }
        (Phase::Composing(at), Event::Composing(false)) => {
            *phase = Phase::Editing(at);
            Effects::none()
        }
        (Phase::Editing(_), Event::Done(then)) => {
            *phase = Phase::Idle;
            Effects::two(Effect::Stage, Effect::Go(then))
        }
        (Phase::Editing(_) | Phase::Composing(_), Event::Settle) => {
            *phase = Phase::Idle;
            Effects::one(Effect::Stage)
        }
        (Phase::Editing(_) | Phase::Composing(_), Event::Cancel) => {
            *phase = Phase::Idle;
            Effects::two(Effect::Drop, Effect::Go(Then::Stay))
        }
        (Phase::Idle, Event::Moved(_) | Event::Composing(_) | Event::Done(_) | Event::Settle | Event::Cancel)
        | (Phase::Editing(_), Event::Open(_) | Event::Composing(false))
        | (Phase::Composing(_), Event::Open(_) | Event::Composing(true) | Event::Done(_)) => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: CellAt = CellAt { row: 3, column: 1 };

    fn stepped(mut phase: Phase, event: Event) -> (Phase, Vec<Effect>) {
        let effects = step(&mut phase, event).into_iter().collect();
        (phase, effects)
    }

    #[test]
    fn a_key_that_finishes_stages_the_text_and_moves_on() {
        assert_eq!(stepped(Phase::Idle, Event::Open(AT)), (Phase::Editing(AT), vec![]));
        for then in [Then::Down, Then::Right, Then::Left] {
            assert_eq!(
                stepped(Phase::Editing(AT), Event::Done(then)),
                (Phase::Idle, vec![Effect::Stage, Effect::Go(then)])
            );
        }
    }

    #[test]
    fn cancelling_drops_the_text_and_stays_on_the_cell() {
        assert_eq!(
            stepped(Phase::Editing(AT), Event::Cancel),
            (Phase::Idle, vec![Effect::Drop, Effect::Go(Then::Stay)])
        );
    }

    #[test]
    fn a_composition_keeps_the_keys_that_would_finish_the_edit() {
        let (composing, _) = stepped(Phase::Editing(AT), Event::Composing(true));
        assert_eq!(composing, Phase::Composing(AT));
        assert_eq!(stepped(composing, Event::Done(Then::Right)), (composing, vec![]));
        assert_eq!(
            stepped(composing, Event::Composing(false)),
            (Phase::Editing(AT), vec![])
        );
        assert_eq!(stepped(composing, Event::Settle), (Phase::Idle, vec![Effect::Stage]));
    }

    #[test]
    fn the_editor_goes_along_with_its_cell_and_stays_as_it_was() {
        let other = CellAt::new(0, 0);
        for (before, after) in [
            (Phase::Editing(AT), Phase::Editing(other)),
            (Phase::Composing(AT), Phase::Composing(other)),
        ] {
            assert_eq!(stepped(before, Event::Moved(other)), (after, vec![]));
        }
    }

    #[test]
    fn nothing_happens_without_an_open_editor() {
        for event in [
            Event::Moved(AT),
            Event::Composing(true),
            Event::Done(Then::Down),
            Event::Settle,
            Event::Cancel,
        ] {
            assert_eq!(stepped(Phase::Idle, event), (Phase::Idle, vec![]));
        }
    }
}
