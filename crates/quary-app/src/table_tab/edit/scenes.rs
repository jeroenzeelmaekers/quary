//! The states of editing the headless scenes show, set up on a demo whose active tab is a table
//! on its first page.

use std::ops::Range;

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

/// A page of ten rows, so that the new rows after it are in sight.
fn on_short_page(s: &mut AppState, change: impl FnOnce(&mut TableTab)) {
    if let Some(w) = s.current_mut() {
        w.active_table_do(|table, tab| table.set_page_size(tab, 10));
    }
    on_table(s, change);
}

fn deleted(table: &mut TableTab, rows: Range<usize>) {
    let first = Selection::row(rows.start);
    table.ui.select(first.extended_to(CellAt::new(rows.end - 1, 0)));
    let _ = table.delete_rows();
}

/// Two new rows, the first with a few values and the second just added.
pub fn rows_added(s: &mut AppState) {
    on_short_page(s, |table| {
        let _ = table.add_row();
        typed(table, CellAt::new(10, 0), "100001");
        typed(table, CellAt::new(10, 3), "Standing desk");
        assigned(table, CellAt::new(10, 4), Assign::Null);
        let _ = table.add_row();
    });
}

/// Rows staged to be deleted, the last ones still selected.
pub fn rows_deleted(s: &mut AppState) {
    on_short_page(s, |table| {
        deleted(table, 7..8);
        deleted(table, 2..5);
    });
}

/// An edited cell, a deleted row, a new one, and a copy of a row that repeats its key.
pub fn rows_mixed(s: &mut AppState) {
    on_short_page(s, |table| {
        typed(table, CellAt::new(1, 4), "12");
        deleted(table, 3..4);
        let _ = table.add_row();
        typed(table, CellAt::new(10, 3), "Standing desk");
        table.ui.select(Selection::row(6));
        let _ = table.duplicate_rows();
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
