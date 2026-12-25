//! The keys of a focused grid: arrows and their ⇧ and ⌘ forms, Home, End, Page Up, Page Down,
//! Tab, ⇧Space and ⌃Space, ⌘A, ⌘C and Escape. In a table tab ⌘Z and ⇧⌘Z undo and redo, ⌘V pastes,
//! Return, F2 and typing open the editor on the active cell, Space sets a boolean to its next value,
//! and ⌫ deletes the selected rows, once for each press.

use quary_core::selection::{CellAt, GridSize, Move, Selection};
use rune::{Key, KeyEvent, LiveRegion, Mods, Tx};

use crate::commands;
use crate::state::AppState;
use crate::table_tab::edit::{self, Begin};
use crate::workspace::TabAt;

use super::commands::COPY;
use super::layout::Layout;
use super::{GridUi, shown_mut, speech};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Press {
    Copy,
    /// Pastes from the selection on, in a grid whose cells can be edited.
    Paste,
    /// Edits the active cell, in a grid whose cells can be.
    Edit(Begin),
    /// Deletes the selected rows, in a grid whose rows can be.
    Delete,
    /// Space on the active cell, which sets booleans that can be edited to their next value.
    Space,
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
    if ev.key == Key::Escape && edit::cancel(s, at) {
        return true;
    }
    if let Some(command) = walked(ev)
        && s.tab(at).is_some_and(|tab| tab.as_table().is_some())
    {
        if !commands::press(s, command, tx)
            && let Some(why) = edit::missing(s, command)
        {
            tx.announce(why, LiveRegion::Polite);
        }
        return true;
    }
    let Some((grid, ui)) = shown_mut(s, at) else {
        return false;
    };
    let press = pressed(ui, grid.size(), layout.page(ui.height), ev);
    match press {
        None => is_motion(&ev.key) || is_ctrl_space(ev),
        Some(Press::Copy) => {
            commands::press(s, COPY, tx);
            true
        }
        Some(Press::Paste) => edit::paste(s, at, tx),
        Some(Press::Edit(begin)) => edit::begin(s, at, begin, tx),
        Some(Press::Delete) => {
            let is_used = edit::delete(s, at, tx);
            edit::after_edits(s, tx);
            is_used
        }
        Some(Press::Space) => {
            let is_used = edit::toggle(s, at, tx);
            edit::after_edits(s, tx);
            is_used
        }
        Some(Press::Select { selection, reveal }) => {
            if edit::says_it_stays_open(s, at, tx) {
                return true;
            }
            let Some((grid, ui)) = shown_mut(s, at) else {
                return true;
            };
            let changed = ui.selection.replace(selection) != Some(selection);
            if changed {
                speech::announce(grid, ui, tx);
            }
            if reveal {
                layout.scroll_to(selection.lead(), tx);
            }
            true
        }
    }
}

/// The command that goes through the history of a table's edits as `ev` asks.
fn walked(ev: &KeyEvent) -> Option<&'static str> {
    let is_ours = ev.is_command('z') && !ev.mods.alt;
    is_ours.then_some(if ev.mods.shift { edit::REDO } else { edit::UNDO })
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
        if ev.is_command('v') {
            return current.map(|_| Press::Paste);
        }
    }
    match &ev.key {
        Key::Text(text) if text == " " && !mods.alt && !mods.logo => {
            return match (mods.shift, mods.ctrl) {
                (false, false) if !mods.cmd => current.map(|_| Press::Space),
                (true, false) => marked(current.map(Selection::whole_rows)),
                (false, true) => marked(current.map(Selection::whole_columns)),
                _ => None,
            };
        }
        Key::Enter | Key::Function(2) if mods == Mods::NONE => {
            return current.map(|_| Press::Edit(Begin::Value));
        }
        Key::Backspace | Key::Delete if mods == Mods::NONE => {
            return current.map(|_| Press::Delete);
        }
        Key::Text(typed) if is_typing(typed, mods) => {
            return current.map(|_| Press::Edit(Begin::Typed(typed.clone())));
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

/// Whether a key that writes `typed` starts an edit. Space alone does not: it is pressed to pick
/// something, and would leave a blank in place of the value.
fn is_typing(typed: &str, mods: Mods) -> bool {
    !mods.cmd && !mods.ctrl && !mods.logo && !typed.is_empty() && !typed.chars().any(|c| c.is_control() || c == ' ')
}

/// ⌃Space stays the grid's own key with nothing selected, rather than the editor's suggestions.
fn is_ctrl_space(ev: &KeyEvent) -> bool {
    ev.mods.ctrl && matches!(&ev.key, Key::Text(text) if text == " ")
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
