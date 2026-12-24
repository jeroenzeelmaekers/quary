//! The keys of a focused grid: arrows and their ⇧ and ⌘ forms, Home, End, Page Up, Page Down,
//! Tab, ⇧Space and ⌃Space, ⌘A, ⌘C and Escape.

use quary_core::selection::{CellAt, GridSize, Move, Selection};
use rune::{Key, KeyEvent, Tx};

use crate::commands;
use crate::state::AppState;
use crate::workspace::TabAt;

use super::commands::COPY;
use super::layout::Layout;
use super::{GridUi, shown_mut, speech};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Press {
    Copy,
    /// The selection is now this one; its lead scrolls into view when `reveal` says so.
    Select {
        selection: Selection,
        reveal: bool,
    },
}

/// Handles `ev` for the focused grid; `false` leaves the key to whatever is around it, or to a
/// text field inside the grid, whose keys all are its own. A motion
/// key it has no use for is swallowed, since the table under it would move a cursor of its own.
pub(super) fn on_key(s: &mut AppState, at: TabAt, layout: &Layout, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.text_focused() {
        return false;
    }
    let Some((grid, ui)) = shown_mut(s, at) else {
        return false;
    };
    match pressed(ui, grid.size(), layout.page(ui.height), ev) {
        None => is_motion(&ev.key),
        Some(Press::Copy) => {
            commands::press(s, COPY, tx);
            true
        }
        Some(Press::Select { selection, reveal }) => {
            let changed = ui.selection.replace(selection) != Some(selection);
            if changed {
                speech::announce(grid, ui, tx);
            }
            if reveal {
                let (found, lead) = (layout.clone(), selection.lead());
                layout.placed(tx, move |_, placed, tx| {
                    tx.live_only();
                    let [x, y] = found.reveal(placed, lead);
                    if let Some(x) = x {
                        tx.scroll_to_x(found.viewport_key(), x);
                    }
                    if let Some(y) = y {
                        tx.scroll_to_y(found.viewport_key(), y);
                    }
                });
            }
            true
        }
    }
}

/// What `ev` does to a grid of `size` whose pages are `page` rows; `None` when it is not the
/// grid's key.
pub(super) fn pressed(ui: &GridUi, size: GridSize, page: usize, ev: &KeyEvent) -> Option<Press> {
    if size.is_empty() {
        return None;
    }
    let current = ui.selection.and_then(|s| s.kept_within(size));
    let moved = |selection| {
        Some(Press::Select {
            selection,
            reveal: true,
        })
    };
    let marked = |selection: Option<Selection>| {
        selection.map(|selection| Press::Select {
            selection,
            reveal: false,
        })
    };
    let mods = ev.mods;
    if !mods.shift && !mods.alt {
        if ev.is_command('a') {
            return marked(Selection::all(size));
        }
        if ev.is_command('c') {
            return current.map(|_| Press::Copy);
        }
    }
    match &ev.key {
        Key::Text(text) if text == " " && !mods.alt && !mods.logo => {
            return match (mods.shift, mods.ctrl) {
                (true, false) => marked(current.map(Selection::whole_rows)),
                (false, true) => marked(current.map(Selection::whole_columns)),
                _ => None,
            };
        }
        Key::Escape => {
            let one = current.map(|s| Selection::cell(s.active()));
            return marked(one.filter(|&one| Some(one) != current));
        }
        Key::Tab if !mods.ctrl && !mods.cmd && !mods.alt => {
            let next = current.and_then(|s| if mods.shift { s.previous(size) } else { s.next(size) });
            return next.and_then(moved);
        }
        _ => {}
    }
    let to = motion(ev, page)?;
    let Some(current) = current else {
        return moved(Selection::cell(CellAt::default()));
    };
    moved(if mods.shift {
        current.extended(to, size)
    } else {
        current.moved(to, size)
    })
}

fn is_motion(key: &Key) -> bool {
    matches!(
        key,
        Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End | Key::PageUp | Key::PageDown
    )
}

fn motion(ev: &KeyEvent, page: usize) -> Option<Move> {
    let mods = ev.mods;
    if mods.alt || (mods.ctrl && !mods.cmd) {
        return None;
    }
    Some(match (&ev.key, mods.cmd) {
        (Key::Up, false) => Move::Up,
        (Key::Down, false) => Move::Down,
        (Key::Left, false) => Move::Left,
        (Key::Right, false) => Move::Right,
        (Key::Up, true) => Move::Top,
        (Key::Down, true) => Move::Bottom,
        (Key::Left, true) | (Key::Home, false) => Move::RowStart,
        (Key::Right, true) | (Key::End, false) => Move::RowEnd,
        (Key::Home, true) => Move::First,
        (Key::End, true) => Move::Last,
        (Key::PageUp, false) => Move::PageUp(page),
        (Key::PageDown, false) => Move::PageDown(page),
        _ => return None,
    })
}
