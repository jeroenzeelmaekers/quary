//! What a screen reader is told about a selection of more than one cell. The active cell of a
//! smaller one is read as the grid's focused cell.

use quary_core::grid::{Grid, thousands};
use quary_core::selection::{Area, GridSize};
use rune::{LiveRegion, Tx};

use super::GridUi;

fn counted(n: usize, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {one}{s}", thousands(n as u64))
}

/// How much `area` covers of a grid of `size`; `None` for a single cell.
pub(super) fn extent(area: &Area, size: GridSize) -> Option<String> {
    if area.is_one_cell() {
        return None;
    }
    let (rows, columns) = (counted(area.rows.len(), "row"), counted(area.columns.len(), "column"));
    Some(
        match (area.rows.len() == size.rows, area.columns.len() == size.columns) {
            (true, true) => format!("Everything selected, {rows} by {columns}"),
            (false, true) => format!("{rows} selected"),
            (true, false) => format!("{columns} selected"),
            (false, false) => format!("{rows} by {columns} selected"),
        },
    )
}

/// Which cells of a row are in `area`, by the names of their columns; `None` when all of them
/// are, which the row itself says.
pub(super) fn columns(area: &Area, grid: &Grid) -> Option<String> {
    if area.columns.len() == grid.shown_columns().len() {
        return None;
    }
    let columns = grid.shown_columns().get(area.columns.clone())?;
    Some(match columns {
        [] => return None,
        [one] => format!("{} selected", one.name),
        [first, .., last] => format!("{} to {} selected", first.name, last.name),
    })
}

/// Says how much is selected in `grid`, after the user changed it.
pub(super) fn announce(grid: &Grid, ui: &GridUi, tx: &mut Tx) {
    if let Some(extent) = ui.area(grid).and_then(|area| extent(&area, grid.size())) {
        tx.announce(extent, LiveRegion::Polite);
    }
}
