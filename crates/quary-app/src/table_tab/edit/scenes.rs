//! The states of editing the headless scenes show, set up on a demo whose active tab is a table
//! on its first page.

use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::selection::{CellAt, Selection};

use crate::state::AppState;
use crate::table_tab::TableTab;

use super::{Assign, Begin, Then};

fn on_table(s: &mut AppState, change: impl FnOnce(&mut TableTab)) {
    if let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) {
        change(table);
    }
}

fn typed(table: &mut TableTab, at: CellAt, text: &str) {
    if table.edit_cell(at, Begin::Typed(text.to_owned())).is_ok() {
        let _ = table.finish_edit(Then::Stay);
    }
}

fn assigned(table: &mut TableTab, at: CellAt, what: Assign) {
    table.ui.select(Selection::cell(at));
    let _ = table.assign(what);
}

/// The editor open on a cell, with an edit staged on a row above it.
pub fn editing(s: &mut AppState) {
    on_table(s, |table| {
        typed(table, CellAt::new(2, 4), "12");
        let _ = table.edit_cell(CellAt::new(4, 3), Begin::Value);
    });
}

/// Staged edits of every kind: a number, a text, a `NULL`, empty text and a default.
pub fn edited(s: &mut AppState) {
    on_table(s, |table| {
        typed(table, CellAt::new(1, 4), "12");
        typed(table, CellAt::new(3, 3), "Standing desk");
        assigned(table, CellAt::new(4, 5), Assign::Null);
        assigned(table, CellAt::new(6, 2), Assign::Empty);
        assigned(table, CellAt::new(7, 4), Assign::Default);
        table
            .ui
            .select(Selection::cell(CellAt::new(3, 3)).extended_to(CellAt::new(5, 4)));
    });
}

/// An edit refused on a table whose rows nothing tells apart.
pub fn read_only(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    }
    on_table(s, |table| {
        let _ = table.edit_cell(CellAt::new(3, 3), Begin::Value);
    });
}
