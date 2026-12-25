//! What the cells selected in a table tab can be set to and what can be done to its rows, by the Edit
//! menu or the grid's context menu.

use rune::{LiveRegion, Tx};

use crate::commands::Command;
use crate::grid;
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::table_tab::commands::on_rows;
use crate::workspace::{Tab, TabAt};

use super::{Assign, Begin, TableTab, begin};

pub const EDIT: &str = "cell.edit";
pub const SET_NULL: &str = "cell.set_null";
pub const SET_EMPTY: &str = "cell.set_empty";
pub const SET_DEFAULT: &str = "cell.set_default";
pub const REVERT: &str = "cell.revert";
pub const REVERT_ROW: &str = "row.revert";

pub const ADD: &str = "row.add";
pub const DUPLICATE: &str = "row.duplicate";
pub const DELETE: &str = "row.delete";

const fn setting(id: &'static str, title: &'static str, run: fn(&mut AppState, &mut Tx)) -> Command {
    Command {
        id,
        title,
        category: "Edit",
        default_keys: "",
        enabled: |s| selected(s).is_some(),
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    setting(EDIT, "Edit Cell", |s, tx| {
        if let Some(at) = grid::active(s) {
            begin(s, at, Begin::Value, tx);
        }
    }),
    setting(SET_NULL, "Set NULL", |s, tx| assign(s, Assign::Null, tx)),
    setting(SET_EMPTY, "Set Empty", |s, tx| assign(s, Assign::Empty, tx)),
    setting(SET_DEFAULT, "Set Default", |s, tx| assign(s, Assign::Default, tx)),
    Command {
        id: REVERT,
        title: "Revert Cell",
        category: "Edit",
        default_keys: "",
        enabled: |s| selected(s).is_some_and(TableTab::has_edit_selected),
        run: |s, tx| assign(s, Assign::Read, tx),
    },
    Command {
        id: REVERT_ROW,
        title: "Revert Row",
        category: "Edit",
        default_keys: "",
        enabled: |s| selected(s).is_some_and(TableTab::has_edited_row_selected),
        run: revert_rows,
    },
    Command {
        id: ADD,
        title: "Add Row",
        category: "Edit",
        default_keys: "mod+i",
        enabled: |s| shown(s).is_some_and(TableTab::is_editable),
        run: |s, tx| {
            if let Some(at) = grid::active(s) {
                add(s, at, TableTab::add_row, tx);
            }
        },
    },
    Command {
        id: DUPLICATE,
        title: "Duplicate Row",
        category: "Edit",
        default_keys: "mod+d",
        enabled: |s| selected(s).is_some(),
        run: |s, tx| {
            if let Some(at) = grid::active(s) {
                add(s, at, TableTab::duplicate_rows, tx);
            }
        },
    },
    setting(DELETE, "Delete Row", |s, tx| {
        if let Some(at) = grid::active(s) {
            delete(s, at, tx);
        }
    }),
];

/// The commands a table tab puts above the others in its grid's context menu; `None` stands for a
/// separator.
pub const MENU: &[Option<&str>] = &[
    Some(EDIT),
    Some(SET_NULL),
    Some(SET_EMPTY),
    Some(SET_DEFAULT),
    Some(REVERT),
    Some(REVERT_ROW),
    None,
    Some(ADD),
    Some(DUPLICATE),
    Some(DELETE),
    None,
];

/// The table tab in front, while it shows its rows and nothing covers the page.
fn shown(s: &AppState) -> Option<&TableTab> {
    on_rows(s).filter(|table| table.error().is_none())
}

/// The table tab in front, while cells of it are selected and nothing covers its page.
fn in_front(s: &AppState) -> Option<&TableTab> {
    shown(s).filter(|table| table.ui.area(&table.grid).is_some())
}

/// The table tab in front, while cells of it are selected that can be edited.
fn selected(s: &AppState) -> Option<&TableTab> {
    in_front(s).filter(|table| table.is_editable())
}

/// Whether Delete Row keeps the selected rows after all, since they are staged to be deleted.
pub fn restores(s: &AppState) -> bool {
    selected(s).is_some_and(TableTab::has_only_deleted_selected)
}

/// Why the command `id` cannot change the selected cells or the rows.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    let table = if id == ADD { shown(s) } else { in_front(s) };
    let table = table.filter(|_| MENU.contains(&Some(id)))?;
    match table.staging() {
        Err(why) => Some(why),
        Ok(_) if id == REVERT && !table.has_edit_selected() => Some("No selected cell has an edit".to_owned()),
        Ok(_) if id == REVERT_ROW && !table.has_edited_row_selected() => Some("No selected row has an edit".to_owned()),
        Ok(_) => None,
    }
}

/// Takes back everything staged on the selected rows, and drops an editor open on one of them.
fn revert_rows(s: &mut AppState, tx: &mut Tx) {
    let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) else {
        return;
    };
    table.cancel_edit();
    let rows = table.edited_selected();
    if let Err(why) = table.revert_rows(&rows) {
        tx.announce(why, LiveRegion::Polite);
    }
}

fn assign(s: &mut AppState, what: Assign, tx: &mut Tx) {
    if let Some(table) = s.current_mut().and_then(|w| w.active_table_mut())
        && let Err(why) = table.assign(what)
    {
        tx.announce(why, LiveRegion::Polite);
    }
}

/// Adds rows to the table tab at `at` through `change`, gives its grid the focus and scrolls to the
/// first of them. A key held down adds them once.
fn add(s: &mut AppState, at: TabAt, change: fn(&mut TableTab) -> Result<String, String>, tx: &mut Tx) {
    if tx.key_repeat() {
        return;
    }
    let Some(table) = s.tab_mut(at).and_then(Tab::as_table_mut) else {
        return;
    };
    let changed = change(table);
    let is_added = changed.is_ok();
    tx.announce(changed.unwrap_or_else(|why| why), LiveRegion::Polite);
    if let Some(cell) = table.ui.selection().map(|s| s.active()).filter(|_| is_added) {
        tx.focus_when_shown(GRID, false);
        tx.scroll_into_view_in(GRID, table.row_key(cell.row).to_string());
        if let Some(layout) = table.ui.layout() {
            layout.scroll_to_column(cell.column, tx);
        }
    }
}

/// Stages the deletion of the selected rows of the table tab at `at`, or takes it back. `false` when
/// the tab is no table or nothing is selected in it. A key held down does so once.
pub fn delete(s: &mut AppState, at: TabAt, tx: &mut Tx) -> bool {
    let table = s.tab_mut(at).and_then(Tab::as_table_mut);
    let Some(table) = table.filter(|table| table.ui.selection().is_some()) else {
        return false;
    };
    if tx.key_repeat() {
        return true;
    }
    let changed = table.delete_rows();
    tx.announce(changed.unwrap_or_else(|why| why), LiveRegion::Polite);
    true
}
