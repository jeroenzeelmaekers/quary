//! Clicks and drags on a grid: a cell, a row number, a header or the corner selects, ⇧ extends,
//! and a drag extends and scrolls once it leaves the grid. A double click on a cell of a table tab
//! edits it.

use quary_core::selection::{CellAt, GridSize, Selection};
use rune::{Drag, Phase, PointerPress, Tx};

use crate::state::AppState;
use crate::table_tab::edit::{self, Begin};
use crate::windows;
use crate::workspace::TabAt;

use super::layout::{Hit, Layout, Placed};
use super::{ROW_NUMBER, shown, shown_mut, speech};

/// The share of the distance a drag is outside the grid that it scrolls by on each frame.
const DRAG_SCROLL: f32 = 0.2;
/// The most a drag scrolls by on each frame, in points.
const DRAG_SCROLL_MAX: f32 = 40.0;

/// The Menu key asks for the menu at the bottom edge of the active cell, where the next row
/// starts: a press counts as this many points higher, inside the cell.
const KEYBOARD_PRESS_INSIDE: f32 = 0.5;

/// The selection a press on `hit` makes, from `before` when it extends one.
pub(super) fn pressed(before: Option<Selection>, hit: Hit, extend: bool, size: GridSize) -> Option<Selection> {
    let before = before.filter(|_| extend);
    match hit {
        Hit::Corner => Selection::all(size),
        Hit::Header(column) => Some(match before {
            Some(s) => s.whole_columns().extended_to(CellAt::new(s.lead().row, column)),
            None => Selection::column(column),
        }),
        Hit::RowNumber(row) => Some(match before {
            Some(s) => s.whole_rows().extended_to(CellAt::new(row, s.lead().column)),
            None => Selection::row(row),
        }),
        Hit::Cell(at) => Some(match before {
            Some(s) => s.extended_to(at),
            None => Selection::cell(at),
        }),
    }
}

pub(super) fn on_drag(s: &mut AppState, at: TabAt, layout: &Layout, d: &Drag, tx: &mut Tx) {
    let point = d.window_point();
    match d.phase {
        Phase::Down => {
            windows::adopt(s, tx);
            tx.focus(layout.key(), false);
            let extend = d.press_mods().shift;
            let found = layout.clone();
            layout.placed(tx, move |s, placed, tx| {
                if edit::keeps_selection(s, at, tx) {
                    return;
                }
                let Some((grid, ui)) = shown_mut(s, at) else { return };
                let size = grid.size();
                let hit = found.hit(placed, point, size);
                if let Some(selection) = hit.and_then(|hit| pressed(ui.selection, hit, extend, size)) {
                    ui.selection = Some(selection);
                    ui.dragging = (hit != Some(Hit::Corner)).then_some(placed);
                    if ui.dragging.is_none() {
                        speech::announce(grid, ui, tx);
                    }
                }
            });
        }
        Phase::Move => {
            tx.live_only();
            let Some(placed) = shown(s, at).and_then(|grid| grid.ui.dragging) else {
                return;
            };
            if layout.overshoot(placed, point) != [0.0, 0.0] {
                tx.drag_repeat_next_frame();
            }
            let found = layout.clone();
            layout.placed(tx, move |s, placed, tx| extend_to(s, at, &found, placed, point, tx));
        }
        Phase::Up => {
            if let Some((grid, ui)) = shown_mut(s, at)
                && ui.dragging.take().is_some()
            {
                speech::announce(grid, ui, tx);
            }
            if d.clicks == 2 && !d.cancelled() && !d.press_mods().shift {
                let found = layout.clone();
                layout.placed(tx, move |s, placed, tx| edit_at(s, at, &found, placed, point, tx));
            }
            tx.live_only();
        }
    }
}

/// Edits the cell under `point` when it alone is selected, as the first click of two leaves it.
fn edit_at(s: &mut AppState, at: TabAt, layout: &Layout, placed: Placed, point: [f32; 2], tx: &mut Tx) {
    let clicked = shown(s, at).and_then(|grid| match layout.hit(placed, point, grid.grid.size())? {
        Hit::Cell(cell) => (grid.ui.selection() == Some(Selection::cell(cell))).then_some(cell),
        _ => None,
    });
    if clicked.is_none() || !edit::begin(s, at, Begin::Value, tx) {
        tx.live_only();
    }
}

/// Selects row `row`, or its cell in the column `column`, for assistive technology, which presses
/// an element and not a point.
pub(super) fn on_press(s: &mut AppState, at: TabAt, row: usize, column: Option<&str>, tx: &mut Tx) -> bool {
    windows::adopt(s, tx);
    if let Some(grid) = shown(s, at) {
        tx.focus(grid.key(), false);
    }
    if edit::keeps_selection(s, at, tx) {
        return true;
    }
    let Some((grid, ui)) = shown_mut(s, at) else {
        return false;
    };
    let hit = match column {
        None | Some(ROW_NUMBER) => Hit::RowNumber(row),
        Some(id) => match grid.column_index(id) {
            Some(column) => Hit::Cell(CellAt::new(row, column)),
            None => return false,
        },
    };
    ui.selection = pressed(None, hit, false, grid.size());
    speech::announce(grid, ui, tx);
    true
}

fn extend_to(s: &mut AppState, at: TabAt, layout: &Layout, placed: Placed, point: [f32; 2], tx: &mut Tx) {
    let Some((grid, ui)) = shown_mut(s, at) else { return };
    let before = ui.selection;
    ui.selection = before.map(|s| s.extended_to(layout.nearest(placed, point, grid.size())));
    if ui.selection == before {
        tx.live_only();
    }
    let step = |by: f32| (by * DRAG_SCROLL).clamp(-DRAG_SCROLL_MAX, DRAG_SCROLL_MAX);
    let [x, y] = layout.overshoot(placed, point).map(step);
    let [from_x, from_y] = layout.scrolled(placed);
    if x != 0.0 {
        tx.scroll_to_x(layout.viewport_key(), from_x + x);
    }
    if y != 0.0 {
        tx.scroll_to_y(layout.viewport_key(), from_y + y);
    }
}

/// Opens the context menu at `press`, selecting the cell there unless it is selected already. An
/// editor with a refused text keeps its cell selected, and only that cell has a menu then.
pub(super) fn on_secondary_press(s: &mut AppState, at: TabAt, layout: &Layout, press: PointerPress, tx: &mut Tx) {
    windows::adopt(s, tx);
    let found = layout.clone();
    layout.placed(tx, move |s, placed, tx| {
        let is_kept = edit::says_it_stays_open(s, at, tx);
        let Some((grid, ui)) = shown_mut(s, at) else { return };
        let size = grid.size();
        let area = ui.area(grid);
        let hit = found.hit(placed, [press.x, press.y - KEYBOARD_PRESS_INSIDE], size);
        let is_own = matches!(hit, Some(Hit::Cell(cell)) if ui.selection == Some(Selection::cell(cell)));
        if is_kept && !is_own {
            return;
        }
        let selected = match hit {
            Some(Hit::Cell(cell)) => area.is_some_and(|a| a.contains(cell)),
            Some(Hit::RowNumber(row)) => area.is_some_and(|a| a.rows.contains(&row)),
            _ => false,
        };
        if !selected && let Some(selection) = hit.and_then(|hit| pressed(None, hit, false, size)) {
            ui.selection = Some(selection);
        }
        ui.menu_on = hit;
        ui.menu = Some(press);
    });
}

/// Opens the context menu at `press` on the header of column `id`, selecting the column unless
/// it is selected already, or an editor with a refused text keeps its cell so.
pub(super) fn on_header_menu(s: &mut AppState, at: TabAt, id: &str, press: PointerPress, tx: &mut Tx) {
    windows::adopt(s, tx);
    if edit::says_it_stays_open(s, at, tx) {
        return;
    }
    let Some((grid, ui)) = shown_mut(s, at) else { return };
    let size = grid.size();
    let hit = grid.column_index(id).map_or(Hit::Corner, Hit::Header);
    let selected = match (hit, ui.area(grid)) {
        (Hit::Header(column), Some(area)) => area.rows.len() == size.rows && area.columns.contains(&column),
        _ => false,
    };
    if !selected && !size.is_empty() {
        ui.selection = pressed(None, hit, false, size);
    }
    ui.menu_on = Some(hit);
    ui.menu = Some(press);
}
