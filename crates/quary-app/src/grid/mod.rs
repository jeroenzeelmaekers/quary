//! What the grids of a table tab and of a query's results share: the selection, the keys and
//! clicks that move it, the context menu, and copying what is selected.

mod commands;
mod copy;
mod keys;
mod layout;
mod pointer;
pub mod scenes;
mod speech;
mod view;

#[cfg(test)]
mod screen_tests;
#[cfg(test)]
mod tests;

use std::cell::RefCell;

use quary_core::grid::{Column, Grid};
use quary_core::selection::{Area, CellAt, GridSize, Selection};
use rune::{PointerPress, Tx};

use crate::query_tab::ResultSet;
use crate::state::AppState;
use crate::table_tab::{self, TableTab};
use crate::workspace::{TabAt, TabKind, Workspace};

pub use commands::{COMMANDS, checked};
pub use copy::{CELLS, Copying, read_cells};
pub use layout::{Growth, Layout, ROW_NUMBER, columns, viewport};
use layout::{Hit, Placed};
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
    /// What the menu was asked for on, when that is part of the grid.
    menu_on: Option<Hit>,
    /// The grid's height with its header, which says how far a page is.
    height: f32,
    /// How the grid was last laid out, noted as it is drawn, for commands that come from outside it.
    layout: RefCell<Option<Layout>>,
}

impl GridUi {
    /// Notes how the grid is laid out.
    pub fn note_layout(&self, layout: &Layout) {
        self.layout.replace(Some(layout.clone()));
    }

    pub fn layout(&self) -> Option<Layout> {
        self.layout.borrow().clone()
    }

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

    /// Drops the selection and the context menu, for rows that are no longer the ones they were
    /// for.
    pub fn clear(&mut self) {
        self.selection = None;
        self.dragging = None;
        self.forget_menu();
    }

    /// Drops the context menu of a grid that leaves the screen, so it does not open again when
    /// the grid is shown again. [`changing`] takes the menu that was drawn away.
    pub fn forget_menu(&mut self) {
        self.menu = None;
        self.menu_on = None;
    }

    /// Selects only the cell or the column the menu was asked for on, of a selection of more.
    fn select_menu_place(&mut self, size: GridSize) {
        if let Some(selection) = self.menu_on.and_then(|hit| pointer::pressed(None, hit, false, size)) {
            self.selection = Some(selection);
        }
    }

    /// The column a command for one acts on: the one the open menu was asked for on, else the active
    /// cell's. A grid without rows has none, as nothing in it can be selected.
    pub fn target_column(&self, size: GridSize) -> Option<usize> {
        if size.is_empty() {
            return None;
        }
        match self.menu_on {
            Some(Hit::Header(column)) => Some(column),
            Some(Hit::Cell(at)) => Some(at.column),
            Some(Hit::Corner | Hit::RowNumber(_)) | None => Some(self.selection?.kept_within(size)?.active().column),
        }
    }

    /// Keeps the selection for the rows of `after`, loaded in place of `before`, only when it
    /// still covers the same ones: rows with the same values in the columns named in `key`, shown or
    /// not, or in every column when there is no key.
    pub fn reloaded(&mut self, before: &Grid, after: &Grid, key: &[String]) {
        if !self.selection.is_some_and(|s| covers_the_same(s, before, after, key)) {
            self.clear();
        }
    }

    /// [`GridUi::reloaded`] for rows that were just changed from here, so they may be elsewhere now:
    /// a selection that no longer covers the same ones goes with the row of its active cell.
    pub fn follow(&mut self, before: &Grid, after: &Grid, key: &[String]) {
        let Some(selection) = self.selection else {
            return self.clear();
        };
        if covers_the_same(selection, before, after, key) {
            return;
        }
        let at = selection.active();
        let compared = compared(before, after, key);
        let is_it = |&row: &usize| is_same_row((before, at.row), (after, row), &compared);
        let is_known = at.row < before.len() && have_same_columns(before, after);
        match (0..after.len()).filter(|_| is_known).find(is_it) {
            Some(row) => self.select(Selection::cell(CellAt::new(row, at.column))),
            None => self.clear(),
        }
    }

    /// Takes the context menu away at once, as the sidebar's does.
    fn close_menu(&mut self, tx: &mut Tx) {
        tx.instant();
        self.forget_menu();
    }
}

fn covers_the_same(selection: Selection, before: &Grid, after: &Grid, key: &[String]) -> bool {
    let Some(area) = selection.area(before.size()) else {
        return false;
    };
    let compared = compared(before, after, key);
    have_same_columns(before, after)
        && selection.area(after.size()).as_ref() == Some(&area)
        && area
            .rows
            .clone()
            .all(|row| is_same_row((before, row), (after, row), &compared))
}

/// Whether both show the same columns in the same order.
fn have_same_columns(before: &Grid, after: &Grid) -> bool {
    let (before, after) = (before.shown_columns(), after.shown_columns());
    let same = |(a, b): (&Column, &Column)| (&a.name, &a.ty) == (&b.name, &b.ty);
    before.len() == after.len() && before.iter().zip(after).all(same)
}

/// The columns that tell whether a row of `before` is one of `after`: those of `key`, shown or not, or
/// every one both have when there is no key or one of its columns was not read.
fn compared<'a>(before: &'a Grid, after: &'a Grid, key: &[String]) -> Vec<(&'a Column, &'a Column)> {
    let in_both = |key: &str| Some((before.column(key)?, after.column(key)?));
    key.iter()
        .map(|name| in_both(name))
        .collect::<Option<Vec<_>>>()
        .filter(|columns| !columns.is_empty())
        .unwrap_or_else(|| before.all_columns().iter().filter_map(|c| in_both(&c.key)).collect())
}

/// Whether two rows have the same values in the columns `compared`.
fn is_same_row((before, a): (&Grid, usize), (after, b): (&Grid, usize), compared: &[(&Column, &Column)]) -> bool {
    compared
        .iter()
        .all(|(old, new)| before.value_of(a, old) == after.value_of(b, new))
}

/// The grid on screen in a tab, with what surrounds it.
pub(crate) struct Shown<'a> {
    pub(crate) grid: &'a Grid,
    pub(crate) ui: &'a GridUi,
    /// The query result it is of, or `None` for a table tab's page.
    pub(crate) result: Option<&'a ResultSet>,
    /// The table tab whose page it is.
    page: Option<&'a TableTab>,
}

impl Shown<'_> {
    /// The key of its table, which holds the keyboard focus.
    fn key(&self) -> String {
        self.result
            .map_or_else(|| table_tab::GRID.to_owned(), ResultSet::table_key)
    }

    /// The key of the row at position `i`: its number in a result, which sorting keeps, and what
    /// [`TableTab::row_key`] says in a page.
    fn row_key(&self, i: usize) -> String {
        match (self.result, self.page) {
            (Some(set), _) => set.grid.row_number(i).to_string(),
            (None, Some(page)) => page.row_key(i).to_string(),
            (None, None) => i.to_string(),
        }
    }
}

/// The grid on screen in the tab at `at`, if it shows one.
pub(crate) fn shown(s: &AppState, at: TabAt) -> Option<Shown<'_>> {
    match &s.tab(at)?.kind {
        TabKind::Table(tab) if tab.shows_structure() => None,
        TabKind::Table(tab) => Some(Shown {
            grid: &tab.grid,
            ui: &tab.ui,
            result: None,
            page: Some(tab),
        }),
        TabKind::Query(tab) => {
            let set = tab.output.shown_set()?;
            Some(Shown {
                grid: &set.grid,
                ui: &set.ui,
                result: Some(set),
                page: None,
            })
        }
    }
}

fn shown_mut(s: &mut AppState, at: TabAt) -> Option<(&Grid, &mut GridUi)> {
    match &mut s.tab_mut(at)?.kind {
        TabKind::Table(tab) if tab.shows_structure() => None,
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

/// Whether a grid's context menu is open over the workspace.
pub fn has_menu(w: &Workspace) -> bool {
    match w.active_tab.and_then(|id| w.tab(id)).map(|tab| &tab.kind) {
        Some(TabKind::Table(tab)) => !tab.shows_structure() && tab.ui.menu.is_some(),
        Some(TabKind::Query(tab)) => tab.output.shown_set().is_some_and(|set| set.ui.menu.is_some()),
        None => false,
    }
}

/// Does `change` to `w`. A context menu whose grid it hides or replaces goes at once, as one the
/// user closes does.
pub fn changing(w: &mut Workspace, tx: &mut Tx, change: impl FnOnce(&mut Workspace)) {
    let open = has_menu(w);
    change(w);
    if open && !has_menu(w) {
        tx.instant();
    }
}

/// Closes the context menu open in the focused window, for a command that may hide its grid.
pub fn dismiss_menu(s: &mut AppState, tx: &mut Tx) {
    if s.current().is_some_and(has_menu)
        && let Some((_, ui)) = active(s).and_then(|at| shown_mut(s, at))
    {
        ui.close_menu(tx);
    }
}

/// Closes the context menu open in `w`, which need not be in the focused window.
pub fn put_menu_away(w: &mut Workspace, tx: &mut Tx) {
    if !has_menu(w) {
        return;
    }
    let tab = w.active_tab.and_then(|id| w.tab_mut(id));
    match tab.map(|tab| &mut tab.kind) {
        Some(TabKind::Table(tab)) => tab.ui.close_menu(tx),
        Some(TabKind::Query(tab)) => {
            if let Some(set) = tab.output.shown_set_mut() {
                set.ui.close_menu(tx);
            }
        }
        None => {}
    }
}

/// The active tab of the focused window's workspace.
pub(crate) fn active(s: &AppState) -> Option<TabAt> {
    let w = s.current()?;
    Some(TabAt {
        workspace: w.id,
        tab: w.active_tab?,
    })
}
