//! What the filter bar can be asked to do, and the filters a cell of the grid stands for.

use quary_core::display::CellValue;
use quary_core::query::{Filter, FilterOp, FilterValue};
use quary_core::selection::CellAt;
use rune::Tx;

use crate::commands::Command;
use crate::session::TabJob;
use crate::state::AppState;
use crate::table_tab::commands::on_rows;
use crate::table_tab::{GRID, TableTab};
use crate::workspace::TabId;

use super::{Mode, SHOW};

pub const FILTER: &str = "table.filter";
pub const APPLY: &str = "table.apply_filters";
pub const APPLY_ALL: &str = "table.apply_all_filters";
pub const AS_SQL: &str = "table.filter_as_sql";
pub const CLEAR: &str = "table.clear_filters";
pub const HIDE: &str = "table.hide_filters";
pub const BY_VALUE: &str = "table.filter_by_value";
pub const EXCLUDE_VALUE: &str = "table.exclude_value";
pub const BY_NULL: &str = "table.filter_null";

/// The commands that filter by the active cell, for the grid's context menu.
pub const CELL: [&str; 3] = [BY_VALUE, EXCLUDE_VALUE, BY_NULL];

const fn command(
    id: &'static str,
    title: &'static str,
    default_keys: &'static str,
    enabled: fn(&AppState) -> bool,
    run: fn(&mut AppState, &mut Tx),
) -> Command {
    Command {
        id,
        title,
        category: "Table",
        default_keys,
        enabled,
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    command(FILTER, "Filter Rows", "mod+f", has_page, show),
    command(APPLY, "Apply Filters", "", is_open, |s, _| {
        act(s, TableTab::apply_filter);
    }),
    command(APPLY_ALL, "Apply All Filters", "mod+enter", is_open, |s, _| {
        act(s, TableTab::apply_every_filter);
    }),
    command(AS_SQL, "Filter with SQL", "", has_page, |s, tx| {
        act(s, |table, _| {
            table.filter.mode = match table.filter.mode {
                Mode::Rows => Mode::Sql,
                Mode::Sql => Mode::Rows,
            };
            Vec::new()
        });
        show(s, tx);
    }),
    command(
        CLEAR,
        "Clear Filters",
        "",
        |s| on_rows(s).is_some_and(|table| table.is_filtered() || table.filter.says_something()),
        |s, tx| {
            act(s, TableTab::clear_filter);
            if is_open(s) {
                show(s, tx);
            } else {
                leave(s, tx);
            }
        },
    ),
    command(HIDE, "Hide Filter Bar", "", is_open, |s, tx| {
        act(s, |table, _| {
            table.hide_filter();
            Vec::new()
        });
        leave(s, tx);
    }),
    command(BY_VALUE, "Filter by This Value", "", has_value, |s, _| {
        include(s, Filter::holding);
    }),
    command(EXCLUDE_VALUE, "Exclude This Value", "", has_value, |s, _| {
        include(s, Filter::excluding);
    }),
    command(BY_NULL, "Filter NULL", "", has_cell, |s, _| {
        include(s, |column, _| Filter::new(column, FilterOp::IsNull, FilterValue::None));
    }),
];

/// Whether the command `id` is a setting that is on; `None` for a command that does something.
pub fn checked(s: &AppState, id: &str) -> Option<bool> {
    (id == AS_SQL).then(|| on_rows(s).is_some_and(|table| table.filter.mode == Mode::Sql))
}

fn has_page(s: &AppState) -> bool {
    on_rows(s).is_some_and(TableTab::has_page)
}

fn is_open(s: &AppState) -> bool {
    on_rows(s).is_some_and(|table| table.has_page() && table.filter.open)
}

fn act(s: &mut AppState, act: impl FnOnce(&mut TableTab, TabId) -> Vec<TabJob>) {
    if let Some(w) = s.current_mut() {
        w.filter_do(act);
    }
}

fn show(s: &mut AppState, tx: &mut Tx) {
    act(s, |table, _| {
        tx.focus_when_shown(table.show_filter(), true);
        Vec::new()
    });
}

/// Gives the keyboard to the grid, or to what opens the bar again when a message stands in its place.
fn leave(s: &AppState, tx: &mut Tx) {
    let key = match on_rows(s) {
        Some(table) if table.shows_rows() => GRID,
        Some(table) if table.is_filtered() => SHOW,
        _ => FILTER,
    };
    tx.focus_when_shown(key, false);
}

/// The active cell of the page shown.
fn cell(table: &TableTab) -> Option<CellAt> {
    let selection = table.ui.selection()?.kept_within(table.grid.size())?;
    Some(selection.active())
}

fn has_cell(s: &AppState) -> bool {
    on_rows(s).and_then(cell).is_some()
}

/// The value the active cell shows, also one that is not committed yet; `None` for a default, which the
/// server has not worked out.
fn value(table: &TableTab) -> Option<Option<&str>> {
    let at = cell(table)?;
    match table.cell(at.row, at.column).value() {
        CellValue::Text(text) => Some(Some(text)),
        CellValue::Null => Some(None),
        CellValue::Default => None,
    }
}

fn has_value(s: &AppState) -> bool {
    on_rows(s).and_then(value).is_some()
}

/// Filters by what `made` makes of the active cell's column and value.
fn include(s: &mut AppState, made: fn(&str, Option<&str>) -> Filter) {
    let filter = on_rows(s).and_then(|table| {
        let at = cell(table)?;
        let column = table.grid.shown_columns().get(at.column)?;
        Some(made(&column.name, value(table).flatten()))
    });
    if let Some(filter) = filter {
        act(s, |table, tab| table.include_filter(tab, &filter));
    }
}
