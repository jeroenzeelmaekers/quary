//! What the cells selected in a table tab can be set to, by the Edit menu or the grid's context
//! menu.

use rune::{LiveRegion, Tx};

use crate::commands::Command;
use crate::grid;
use crate::state::AppState;
use crate::table_tab::commands::on_rows;

use super::{Assign, Begin, TableTab, begin};

pub const EDIT: &str = "cell.edit";
pub const SET_NULL: &str = "cell.set_null";
pub const SET_EMPTY: &str = "cell.set_empty";
pub const SET_DEFAULT: &str = "cell.set_default";
pub const REVERT: &str = "cell.revert";
pub const REVERT_ROW: &str = "row.revert";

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
        enabled: |s| selected(s).is_some_and(|table| !table.edited_selected().is_empty()),
        run: revert_rows,
    },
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
];

/// The table tab in front, while cells of it are selected and nothing covers its page.
fn in_front(s: &AppState) -> Option<&TableTab> {
    let table = on_rows(s)?;
    (table.error().is_none() && table.ui.area(&table.grid).is_some()).then_some(table)
}

/// The table tab in front, while cells of it are selected that can be edited.
fn selected(s: &AppState) -> Option<&TableTab> {
    in_front(s).filter(|table| table.is_editable())
}

/// Why the command `id` cannot change the selected cells.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    let table = in_front(s).filter(|_| MENU.contains(&Some(id)))?;
    match table.staging() {
        Err(why) => Some(why),
        Ok(_) if id == REVERT && !table.has_edit_selected() => Some("No selected cell has an edit".to_owned()),
        Ok(_) if id == REVERT_ROW && table.edited_selected().is_empty() => {
            Some("No selected row has an edit".to_owned())
        }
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
