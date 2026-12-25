//! What the row detail panel can be asked to do, by its keys, the menu bar or its buttons.

use quary_core::selection::CellAt;

use crate::commands::Command;
use crate::grid;
use crate::state::AppState;
use crate::workspace::TabAt;

use super::{Subject, close, is_shown, open, subject};

pub const TOGGLE: &str = "row_detail.toggle";
pub const SEARCH: &str = "row_detail.search";
pub const COPY: &str = "row_detail.copy_value";

pub const COMMANDS: &[Command] = &[
    Command {
        id: TOGGLE,
        title: "Toggle Row Detail",
        category: "View",
        default_keys: "mod+alt+i",
        enabled: |s| s.current().is_some(),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                if is_shown(w) {
                    close(w);
                } else {
                    open(w);
                }
            }
        },
    },
    Command {
        id: SEARCH,
        title: "Find in Row Detail",
        category: "View",
        default_keys: "mod+shift+i",
        enabled: |s| {
            s.current()
                .is_some_and(|w| matches!(subject(s, w), Subject::Row { .. }))
        },
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                open(w);
                w.row_detail.filter.focused = true;
                w.sidebar.filter.focused = false;
                if let Some(q) = w.active_query_mut() {
                    q.sql.focused = false;
                }
            }
        },
    },
    Command {
        id: COPY,
        title: "Copy Field Value",
        category: "Edit",
        default_keys: "",
        enabled: |s| target(s).is_some(),
        run: |s, tx| {
            if let Some((at, cell)) = target(s) {
                grid::copy_value(s, at, cell, tx);
            }
        },
    },
];

/// The value to copy: of the field whose button was pressed, or else of the active column. `None`
/// while the panel shows no row, and for `NULL`, which has no text.
fn target(s: &AppState) -> Option<(TabAt, CellAt)> {
    let w = s.current().filter(|w| is_shown(w))?;
    let Subject::Row { grid, at, row, .. } = subject(s, w) else {
        return None;
    };
    let active = || Some(grid::shown(s, at)?.ui.selection()?.active().column);
    let column = w.row_detail.pressed.or_else(active)?;
    match s.tab(at)?.as_table() {
        Some(table) => table.cell(row, column).value().text()?,
        None => grid.value(row, column)?,
    };
    Some((at, CellAt::new(row, column)))
}
