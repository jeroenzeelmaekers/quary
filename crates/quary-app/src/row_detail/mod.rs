//! The row detail panel: the selected row of the grid on screen as a list of its columns, each with
//! its value in full. It reads the grid and its selection when it is drawn, so it follows them
//! through a sort, another page and another tab without being told.

mod commands;
pub mod scenes;
mod view;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use quary_core::detail::{self, Listing};
use quary_core::display::CellValue;
use quary_core::grid::{Grid, Row};
use rune::{TextEdit, Tx};
use rune_kit::shell::PaneState;

use crate::commands::press;
use crate::state::AppState;
use crate::table_tab::edit::RowMark;
use crate::ui::theme::SIZE;
use crate::workspace::{TabAt, Workspace, WorkspaceId};
use crate::{grid, history, sidebar};

use commands::COPY;
pub use commands::{COMMANDS, TOGGLE};
pub use view::view;

/// The key of the search field.
const SEARCH_FIELD: &str = "row-detail-search";

/// The panel of one window.
pub struct RowDetail {
    pane: PaneState,
    /// Set while `pane` has the width a narrow window leaves it, for its edge to be dragged from.
    held_back: Option<HeldBack>,
    filter: TextEdit,
    /// The field whose copy button was pressed, while its command runs.
    pressed: Option<usize>,
    /// The width of the window when it was last drawn, which says whether the panel fits.
    window: Cell<f32>,
    /// The list drawn last, kept until the row or the search changes.
    listed: RefCell<Option<Rc<Listed>>>,
    /// Counts the lists made, to tell one from the next.
    lists: Cell<u64>,
    /// Counts the rows shown.
    rows: Cell<u64>,
}

/// A width the window has no room for.
#[derive(Clone, Copy)]
struct HeldBack {
    wanted: f32,
    drawn: f32,
}

/// An edit of a cell of the row that is not committed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Staged {
    column: usize,
    /// `None` for `NULL` and for a default, which only the server knows.
    text: Option<Box<str>>,
    is_default: bool,
}

impl Staged {
    fn new(column: usize, value: CellValue<'_>) -> Staged {
        Staged {
            column,
            text: value.text().map(Box::from),
            is_default: value == CellValue::Default,
        }
    }
}

/// The fields of a row that match the search.
struct Listed {
    /// The row as the grid has it, and what is staged on it. `detail` is of both.
    read: Arc<Row>,
    staged: Vec<Staged>,
    detail: Rc<detail::RowDetail>,
    query: String,
    listing: Listing,
    serial: u64,
    /// Tells its row from the ones before it. A search keeps it.
    row: u64,
}

impl Listed {
    /// Whether the field is left to the default of its column.
    fn is_default(&self, field: usize) -> bool {
        self.staged
            .iter()
            .any(|staged| staged.is_default && staged.column == field)
    }
}

impl Default for RowDetail {
    fn default() -> RowDetail {
        RowDetail {
            pane: PaneState::new(SIZE.detail)
                .range(SIZE.detail_min, SIZE.detail_max)
                .collapsed(),
            held_back: None,
            filter: TextEdit::new(""),
            pressed: None,
            window: Cell::new(f32::INFINITY),
            listed: RefCell::default(),
            lists: Cell::default(),
            rows: Cell::default(),
        }
    }
}

impl RowDetail {
    pub fn is_open(&self) -> bool {
        self.pane.is_open()
    }

    /// Takes the keyboard from the search field, for another field that gets it.
    pub fn unfocus(&mut self) {
        self.filter.focused = false;
    }

    /// Keeps the width of the window the panel is about to be drawn in.
    pub fn measure(&self, window: f32) {
        self.window.set(window);
    }

    /// The width the user gave it, which a narrow window does not change.
    fn width(&self) -> f32 {
        let width = self.pane.width();
        match self.held_back {
            Some(held) if held.drawn == width => held.wanted,
            _ => width,
        }
    }

    /// The pane as it is drawn: never so wide that it leaves the grid too little room.
    pub fn pane(&self) -> PaneState {
        let mut pane = self.pane;
        pane.set_width(self.width().min(self.window.get() - SIZE.grid_min));
        pane
    }

    /// The pane for the split view to change. It has the width that is drawn, so that dragging the
    /// edge of a panel that a narrow window holds back moves it at once. Unless a drag does change
    /// it, [`RowDetail::width`] stays what it was.
    fn drawn_pane(&mut self) -> &mut PaneState {
        if !self.pane.is_resizing() {
            let (wanted, drawn) = (self.width(), self.pane().width());
            self.held_back = (drawn < wanted).then_some(HeldBack { wanted, drawn });
            self.pane.set_width(drawn);
        }
        &mut self.pane
    }

    /// The list for the row at position `i` of `grid` with the edits `staged`, made again only when one of
    /// them changed.
    fn listed(&self, grid: &Grid, i: usize, staged: Vec<Staged>) -> Option<Rc<Listed>> {
        let row = grid.shared_row(i)?;
        let query = self.filter.text.trim();
        let mut held = self.listed.borrow_mut();
        let same = held
            .as_ref()
            .filter(|listed| Arc::ptr_eq(&listed.read, &row) && listed.staged == staged);
        if let Some(listed) = same.filter(|listed| listed.query == query) {
            return Some(Rc::clone(listed));
        }
        let (detail, shown) = match same {
            Some(listed) => (Rc::clone(&listed.detail), listed.row),
            None => {
                self.rows.set(self.rows.get() + 1);
                let mut shown = Arc::clone(&row);
                for edit in &staged {
                    if let Some(cell) = Arc::make_mut(&mut shown).get_mut(edit.column) {
                        cell.clone_from(&edit.text);
                    }
                }
                let detail = detail::RowDetail::new(shown, &grid.columns);
                (Rc::new(detail), self.rows.get())
            }
        };
        self.lists.set(self.lists.get() + 1);
        let listed = Rc::new(Listed {
            read: row,
            staged,
            listing: detail.listing(query),
            detail,
            query: query.to_owned(),
            serial: self.lists.get(),
            row: shown,
        });
        *held = Some(Rc::clone(&listed));
        Some(listed)
    }

    /// Lets go of the row it holds on to.
    fn forget(&self) {
        self.listed.replace(None);
    }
}

/// Whether the panel is on screen in `w`: the split view hides one that is open when the window
/// is too narrow for it beside the sidebar.
pub fn is_shown(w: &Workspace) -> bool {
    w.row_detail.is_open() && fits(w)
}

fn fits(w: &Workspace) -> bool {
    let panes = w.sidebar.pane.shown_width() + w.row_detail.pane().width();
    w.row_detail.window.get() - panes >= SIZE.grid_min
}

/// The room the split view keeps for the grid. It takes the panel away first, and never the
/// sidebar alone, however wide it is.
pub fn room_for_grid(w: &Workspace) -> f32 {
    let beside_sidebar = w.row_detail.window.get() - w.sidebar.pane.shown_width();
    SIZE.grid_min.min(beside_sidebar)
}

/// Shows the panel in place of the query history, and closes the sidebar when the window has no room
/// for both.
fn open(w: &mut Workspace) {
    history::hide(w);
    w.row_detail.pane.set_open(true);
    if !fits(w) {
        sidebar::hide(w);
    }
}

/// Hides the panel, for the query history too, which opens in its place.
pub fn close(w: &mut Workspace) {
    w.row_detail.pane.set_open(false);
    w.row_detail.unfocus();
}

/// Leaves the search field for the grid the row is in.
fn back_to_grid(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    let Some(w) = s.workspace_mut(id) else { return };
    w.row_detail.unfocus();
    if let Some(tab) = w.active_tab {
        grid::focus(s, TabAt { workspace: id, tab }, tx);
    }
}

/// The lens the split view resizes and collapses the panel through.
pub fn pane_mut(s: &mut AppState, id: WorkspaceId) -> &mut PaneState {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => workspace.row_detail.drawn_pane(),
        None => &mut detached.pane,
    }
}

/// What the panel has to show of the grid on screen.
enum Subject<'a> {
    /// No grid, or one without a cell.
    NoGrid,
    /// Nothing selected in the grid.
    Nothing,
    /// One row, by its position in the grid and the number it has there.
    Row {
        grid: &'a Grid,
        at: TabAt,
        row: usize,
        number: u64,
        /// Whether it is staged to be added, so the table has no number for it.
        is_new: bool,
    },
    Several {
        rows: usize,
        columns: usize,
    },
}

fn subject<'a>(s: &'a AppState, w: &Workspace) -> Subject<'a> {
    let Some(tab) = w.active_tab else {
        return Subject::NoGrid;
    };
    let at = TabAt { workspace: w.id, tab };
    let Some(shown) = grid::shown(s, at).filter(|shown| !shown.grid.size().is_empty()) else {
        return Subject::NoGrid;
    };
    let grid = shown.grid;
    let Some(area) = shown.ui.area(grid) else {
        return Subject::Nothing;
    };
    if area.rows.len() > 1 {
        return Subject::Several {
            rows: area.rows.len(),
            columns: area.columns.len(),
        };
    }
    let row = area.rows.start;
    let table = s.tab(at).and_then(|tab| tab.as_table());
    let before = table.map(|t| t.paging.offset());
    Subject::Row {
        grid,
        at,
        row,
        number: match before {
            Some(offset) => offset + row as u64 + 1,
            None => u64::from(grid.row_number(row)) + 1,
        },
        is_new: table.is_some_and(|t| t.row_mark(row) == Some(RowMark::New)),
    }
}

/// Copies the value of the column `field` through the command that does.
fn copy_field(s: &mut AppState, id: WorkspaceId, field: usize, tx: &mut Tx) {
    let press_field = |s: &mut AppState, field| {
        if let Some(w) = s.workspace_mut(id) {
            w.row_detail.pressed = field;
        }
    };
    press_field(s, Some(field));
    press(s, COPY, tx);
    press_field(s, None);
}
