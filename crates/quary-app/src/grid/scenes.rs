//! The states of a grid's selection the headless scenes show, set up on a demo whose active tab
//! is a table on its first page.

use quary_core::selection::{CellAt, Selection};
use quary_core::split::RunScope;
use rune::{PointerPress, TextEdit};

use crate::state::AppState;

use super::{GridUi, active, shown_mut};

fn on_grid(s: &mut AppState, change: impl FnOnce(&mut GridUi)) {
    if let Some((_, ui)) = active(s).and_then(|at| shown_mut(s, at)) {
        change(ui);
    }
}

pub fn select(s: &mut AppState, selection: Selection) {
    on_grid(s, |ui| ui.select(selection));
}

/// A rectangle of cells, dragged up and to the left from its active cell.
pub fn range(s: &mut AppState) {
    on_grid(s, |ui| {
        ui.select(Selection::cell(CellAt::new(7, 5)).extended_to(CellAt::new(3, 2)));
    });
}

/// Three whole rows of a query's result.
pub fn rows(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        w.open_query_tab();
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("SELECT * FROM \"public\".\"products\"");
            q.mark_saved();
        }
        w.run_active(RunScope::All);
    }
    on_grid(s, |ui| {
        ui.select(Selection::row(2).extended_to(CellAt::new(4, 0)));
    });
}

/// A whole column.
pub fn column(s: &mut AppState) {
    on_grid(s, |ui| ui.select(Selection::column(3)));
}

/// The context menu over a selected cell.
pub fn menu(s: &mut AppState) {
    on_grid(s, |ui| {
        ui.select(Selection::cell(CellAt::new(4, 2)));
        ui.menu = Some(PointerPress { x: 560.0, y: 236.0 });
    });
}
