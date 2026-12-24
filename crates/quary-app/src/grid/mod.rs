//! What the grids of a table tab and of a query's results share: the selection, the keys and
//! clicks that move it, the context menu, and copying what is selected.

mod commands;
mod copy;
mod keys;
mod layout;
mod pointer;
pub mod scenes;
mod view;

#[cfg(test)]
mod tests;

use quary_core::grid::Grid;
use quary_core::selection::{Area, Selection};
use rune::{PointerPress, Tx};

use crate::query_tab::ResultSet;
use crate::state::AppState;
use crate::table_tab::{self, TableTab};
use crate::workspace::{TabAt, TabKind};

pub use commands::{COMMANDS, checked};
pub use copy::Copying;
pub use layout::Layout;
use layout::Placed;
pub use view::{decorate, finish, header_menu, menu, number_cell};

/// What a grid remembers beside its rows and its table's own state.
#[derive(Default)]
pub struct GridUi {
    selection: Option<Selection>,
    /// Where the grid was when the pointer went down on a cell; until it comes up, moving it
    /// extends the selection.
    dragging: Option<Placed>,
    /// The context menu, by where it was asked for.
    menu: Option<PointerPress>,
    /// The grid's height with its header, which says how far a page is.
    height: f32,
}

impl GridUi {
    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    /// What is selected in `grid`, the rows and columns as they are shown.
    pub fn area(&self, grid: &Grid) -> Option<Area> {
        self.selection?.area(grid.size())
    }

    pub fn select(&mut self, selection: Selection) {
        self.selection = Some(selection);
    }

    /// Drops the selection, for rows that are no longer the ones it was made on.
    pub fn clear(&mut self) {
        self.selection = None;
        self.dragging = None;
    }

    /// Keeps the selection inside `grid`, whose rows were loaded again.
    pub fn keep_within(&mut self, grid: &Grid) {
        self.selection = self.selection.and_then(|s| s.kept_within(grid.size()));
    }

    /// Takes the context menu away at once, as the sidebar's does.
    fn close_menu(&mut self, tx: &mut Tx) {
        tx.instant();
        self.menu = None;
    }
}

/// The grid on screen in a tab, with what surrounds it.
struct Shown<'a> {
    grid: &'a Grid,
    ui: &'a GridUi,
    /// The query result it is of, or `None` for a table tab's page.
    result: Option<&'a ResultSet>,
}

impl Shown<'_> {
    /// The key of its table, which holds the keyboard focus.
    fn key(&self) -> String {
        self.result
            .map_or_else(|| table_tab::GRID.to_owned(), ResultSet::table_key)
    }

    /// The key of the row at position `i`: its number in a result, which sorting keeps, and its
    /// position in a page.
    fn row_key(&self, i: usize) -> String {
        match self.result {
            Some(set) => set.grid.row_number(i).to_string(),
            None => i.to_string(),
        }
    }
}

fn shown(s: &AppState, at: TabAt) -> Option<Shown<'_>> {
    match &s.tab(at)?.kind {
        TabKind::Table(tab) => Some(Shown {
            grid: &tab.grid,
            ui: &tab.ui,
            result: None,
        }),
        TabKind::Query(tab) => {
            let set = tab.output.shown_set()?;
            Some(Shown {
                grid: &set.grid,
                ui: &set.ui,
                result: Some(set),
            })
        }
    }
}

fn shown_mut(s: &mut AppState, at: TabAt) -> Option<(&Grid, &mut GridUi)> {
    match &mut s.tab_mut(at)?.kind {
        TabKind::Table(tab) => {
            let tab: &mut TableTab = tab;
            Some((&tab.grid, &mut tab.ui))
        }
        TabKind::Query(tab) => {
            let set = tab.output.shown_set_mut()?;
            Some((&set.grid, &mut set.ui))
        }
    }
}

/// The active tab of the focused window's workspace.
fn active(s: &AppState) -> Option<TabAt> {
    let w = s.current()?;
    Some(TabAt {
        workspace: w.id,
        tab: w.active_tab?,
    })
}
