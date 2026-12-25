//! What a grid can be asked to do with its selection, by the Edit menu or its context menu.

use quary_core::selection::Selection;
use rune::Tx;

use crate::commands::Command;
use crate::state::AppState;
use crate::table_tab::edit;

use super::copy::{Copied, copy};
use super::{active, shown, shown_mut, speech};

pub const COPY: &str = "grid.copy";
pub const COPY_CSV: &str = "grid.copy_csv";
pub const COPY_JSON: &str = "grid.copy_json";
pub const COPY_MARKDOWN: &str = "grid.copy_markdown";
pub const COPY_INSERT: &str = "grid.copy_insert";
pub const COPY_IN_LIST: &str = "grid.copy_in_list";
pub const COPY_HEADERS: &str = "grid.copy_headers";
pub const COPY_ROW_JSON: &str = "grid.copy_row_json";
pub const COPY_COLUMN_NAME: &str = "grid.copy_column_name";
pub const SELECT_ROW: &str = "grid.select_row";
pub const SELECT_COLUMN: &str = "grid.select_column";

const fn copying(id: &'static str, title: &'static str, run: fn(&mut AppState, &mut Tx)) -> Command {
    Command {
        id,
        title,
        category: "Edit",
        default_keys: "",
        enabled: has_selection,
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    copying(COPY, "Copy Cells", |s, tx| copy(s, Copied::Cells, tx)),
    copying(COPY_CSV, "Copy as CSV", |s, tx| copy(s, Copied::Csv, tx)),
    copying(COPY_JSON, "Copy as JSON", |s, tx| copy(s, Copied::Json, tx)),
    copying(COPY_MARKDOWN, "Copy as Markdown Table", |s, tx| {
        copy(s, Copied::Markdown, tx);
    }),
    copying(COPY_INSERT, "Copy as SQL INSERT", |s, tx| copy(s, Copied::Insert, tx)),
    copying(COPY_IN_LIST, "Copy as SQL IN (…) List", |s, tx| {
        copy(s, Copied::InList, tx);
    }),
    Command {
        id: COPY_HEADERS,
        title: "Include Headers in Copy As",
        category: "Edit",
        default_keys: "",
        enabled: |s| s.current().is_some(),
        run: |s, _| s.copying.headers = !s.copying.headers,
    },
    copying(COPY_ROW_JSON, "Copy Row as JSON", |s, tx| copy(s, Copied::RowJson, tx)),
    copying(COPY_COLUMN_NAME, "Copy Column Name", |s, tx| {
        copy(s, Copied::ColumnName, tx);
    }),
    copying(SELECT_ROW, "Select Row", |s, tx| widen(s, Selection::whole_rows, tx)),
    copying(SELECT_COLUMN, "Select Column", |s, tx| {
        widen(s, Selection::whole_columns, tx);
    }),
];

/// Whether the command `id` is a setting that is on; `None` for a command that does something.
pub fn checked(s: &AppState, id: &str) -> Option<bool> {
    (id == COPY_HEADERS).then_some(s.copying.headers)
}

fn has_selection(s: &AppState) -> bool {
    active(s)
        .and_then(|at| shown(s, at))
        .is_some_and(|grid| grid.ui.area(grid.grid).is_some())
}

fn widen(s: &mut AppState, widen: fn(Selection) -> Selection, tx: &mut Tx) {
    let Some(at) = active(s).filter(|&at| !edit::says_it_stays_open(s, at, tx)) else {
        return;
    };
    if let Some((grid, ui)) = shown_mut(s, at) {
        ui.selection = ui.selection.map(widen);
        speech::announce(grid, ui, tx);
    }
}

/// The commands of the context menu, in order; `None` stands for a separator.
pub(super) const MENU: &[Option<&str>] = &[
    Some(COPY),
    None,
    Some(COPY_CSV),
    Some(COPY_JSON),
    Some(COPY_MARKDOWN),
    Some(COPY_INSERT),
    Some(COPY_IN_LIST),
    Some(COPY_HEADERS),
    None,
    Some(COPY_ROW_JSON),
    Some(COPY_COLUMN_NAME),
    None,
    Some(SELECT_ROW),
    Some(SELECT_COLUMN),
];
