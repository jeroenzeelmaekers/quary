//! What the cells selected in a table tab can be set to and what can be done to its rows, by the Edit
//! menu or the grid's context menu.

use quary_core::form::{Form, Moment};
use quary_core::selection::CellAt;
use rune::{LiveRegion, LocalTime, Tx};

use crate::commands::Command;
use crate::grid;
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::table_tab::commands::on_rows;
use crate::workspace::{Tab, TabAt};

use super::{Assign, Begin, RowMark, TableTab, Walk, begin, large, paste};

pub const EDIT: &str = "cell.edit";
pub const EDIT_LARGE: &str = "cell.edit_large";
pub const PASTE: &str = "cell.paste";
pub const SET_NULL: &str = "cell.set_null";
pub const SET_EMPTY: &str = "cell.set_empty";
pub const SET_DEFAULT: &str = "cell.set_default";
pub const SET_NOW: &str = "cell.set_now";
pub const GENERATE_UUID: &str = "cell.generate_uuid";
pub const REVERT: &str = "cell.revert";
pub const REVERT_ROW: &str = "row.revert";
/// The grid answers ⌘Z and ⇧⌘Z with these itself, as it does ⌘C: a text field keeps them for its own
/// text, and the system's Undo and Redo items send them to whatever has the focus.
pub const UNDO: &str = "cell.undo";
pub const REDO: &str = "cell.redo";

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
    Command {
        id: EDIT_LARGE,
        title: "Edit in Larger Editor",
        category: "Edit",
        default_keys: "alt+enter",
        enabled: |s| selected(s).is_some_and(TableTab::has_large_editor),
        run: |s, tx| {
            if let Some(at) = grid::active(s) {
                begin(s, at, Begin::Large, tx);
            }
        },
    },
    setting(PASTE, "Paste Cells", |s, tx| {
        if let Some(at) = grid::active(s) {
            paste(s, at, tx);
        }
    }),
    setting(SET_NULL, "Set NULL", |s, tx| assign(s, Assign::Null, tx)),
    setting(SET_EMPTY, "Set Empty", |s, tx| assign(s, Assign::Empty, tx)),
    setting(SET_DEFAULT, "Set Default", |s, tx| assign(s, Assign::Default, tx)),
    Command {
        id: SET_NOW,
        title: "Set Now",
        category: "Edit",
        default_keys: "mod+semicolon",
        enabled: |s| selected(s).is_some_and(|table| table.has_selected_only(Form::has_now)),
        run: |s, tx| assign(s, Assign::Now(moment(LocalTime::at(tx.unix_ms()))), tx),
    },
    Command {
        id: GENERATE_UUID,
        title: "Generate UUID",
        category: "Edit",
        default_keys: "",
        enabled: |s| selected(s).is_some_and(|table| table.has_selected_only(is_uuid)),
        run: |s, tx| assign(s, Assign::Uuid, tx),
    },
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
    Command {
        id: UNDO,
        title: "Undo Change",
        category: "Edit",
        default_keys: "",
        enabled: |s| can_walk(s, Walk::Undo),
        run: |s, tx| walk(s, Walk::Undo, tx),
    },
    Command {
        id: REDO,
        title: "Redo Change",
        category: "Edit",
        default_keys: "",
        enabled: |s| can_walk(s, Walk::Redo),
        run: |s, tx| walk(s, Walk::Redo, tx),
    },
];

/// The commands a table tab puts above the others in its grid's context menu; `None` stands for a
/// separator.
pub const MENU: &[Option<&str>] = &[
    Some(EDIT),
    Some(EDIT_LARGE),
    Some(PASTE),
    Some(SET_NULL),
    Some(SET_EMPTY),
    Some(SET_DEFAULT),
    Some(SET_NOW),
    Some(GENERATE_UUID),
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

fn is_uuid(form: Form) -> bool {
    form == Form::Uuid
}

fn moment(at: LocalTime) -> Moment {
    Moment {
        year: at.year,
        month: at.month,
        day: at.day,
        hour: at.hour,
        minute: at.minute,
        second: at.second,
        offset: at.offset,
    }
}

/// Whether the context menu lists the command `id`: one that needs a type is left out for cells of
/// another.
pub fn is_offered(s: &AppState, id: &str) -> bool {
    let has_only = |is: fn(Form) -> bool| in_front(s).is_some_and(|table| table.has_selected_only(is));
    match id {
        EDIT_LARGE => in_front(s).is_some_and(TableTab::has_large_editor),
        SET_NOW => has_only(Form::has_now),
        GENERATE_UUID => has_only(is_uuid),
        _ => true,
    }
}

/// Why the command `id` cannot change the selected cells or the rows, or go through the history.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    if let Some(walk) = walk_of(id) {
        return shown(s)?.why_not(walk).map(str::to_owned);
    }
    let table = if id == ADD { shown(s) } else { in_front(s) };
    if id == PASTE && table.is_none() {
        return paste::needs_a_row(s);
    }
    let table = table.filter(|_| MENU.contains(&Some(id)))?;
    match table.staging() {
        Err(why) => Some(why),
        Ok(_) => {
            let why = match id {
                EDIT_LARGE if !table.has_large_editor() => large::NONE,
                REVERT if !table.has_edit_selected() => "No selected cell has an edit",
                REVERT_ROW if !table.has_edited_row_selected() => "No selected row has an edit",
                SET_NOW if !table.has_selected_only(Form::has_now) => "Only a date or a time can be set to now",
                GENERATE_UUID if !table.has_selected_only(is_uuid) => "Only a UUID column holds one",
                _ => return None,
            };
            Some(why.to_owned())
        }
    }
}

fn can_walk(s: &AppState, walk: Walk) -> bool {
    shown(s).is_some_and(|table| table.can_walk(walk))
}

fn walk_of(id: &str) -> Option<Walk> {
    match id {
        UNDO => Some(Walk::Undo),
        REDO => Some(Walk::Redo),
        _ => None,
    }
}

/// What the command `id` undoes or redoes now, for the menu.
pub fn title(s: &AppState, id: &str) -> Option<String> {
    shown(s)?.walk_title(walk_of(id)?)
}

/// Goes one step through the history, and scrolls to the cell it changed.
fn walk(s: &mut AppState, walk: Walk, tx: &mut Tx) {
    let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) else {
        return;
    };
    let at = table.walk(walk);
    if let (Some(at), Some(layout)) = (at, table.ui.layout()) {
        if table.row_mark(at.row) == Some(RowMark::New) {
            show_new_row(table, at, tx);
        } else {
            layout.scroll_to(at, tx);
        }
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
        show_new_row(table, cell, tx);
    }
}

/// Scrolls to `cell` in a new row, which the grid may not have laid out yet.
fn show_new_row(table: &TableTab, cell: CellAt, tx: &mut Tx) {
    tx.scroll_into_view_in(GRID, table.row_key(cell.row).to_string());
    if let Some(layout) = table.ui.layout() {
        layout.scroll_to_column(cell.column, tx);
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
