//! Editing the cells of a table tab, and adding, copying and deleting its rows. An edit is staged in
//! the tab's [`ChangeSet`] under the key of its row, so it stays with that row while pages come and
//! go, until [`super::commit`] sends it to the server.

mod assign;
mod commands;
mod held;
mod history;
mod machine;
mod paste;
mod rows;
pub mod scenes;
mod view;

#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod screen_tests;
#[cfg(test)]
pub(super) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use quary_core::changes::{
    AnyRow, ChangeError, ChangeSet, CopyPlan, Counts, NewValue, ReadRow, RowRef, RowState, Spread,
};
use quary_core::display::CellValue;
use quary_core::grid::{Column, Grid};
use quary_core::query::{KeyReader, ReadOnly, RowIdentity};
use quary_core::schema::{ColumnInfo, TableStructure};
use quary_core::selection::{CellAt, Move, Selection};
use quary_core::type_class::TypeClass;
use rune::TextEdit;

use crate::commit::sentence;
use crate::grid::Growth;

use super::TableTab;

pub use assign::Assign;
pub use commands::{ADD, COMMANDS, DELETE, DUPLICATE, EDIT, MENU, PASTE, REDO, UNDO, delete, missing, restores, title};
pub use history::Walk;
pub use machine::Then;
pub use paste::{key as paste_key, paste, sheet};
pub use view::{after_edits, announce, begin, cancel, decorate, keeps_selection, refused_cell};

use history::edit_of;
use machine::{Effect, Event, Phase};

/// The most bytes of a value a cell opens to edit: a longer one is slow to lay out in a cell.
const MAX_BYTES: usize = 32 * 1024;

const NOT_LOADED: &str = "The rows are not loaded";
const PAGE_COMING: &str = "Another page is loading";
const PAGE_FAILED: &str = "The page could not be read.";
const ROW_GONE: &str = "The row you were editing is no longer on this page.";

/// The edits of a table tab that are not committed, and the editor open on one of its cells.
#[derive(Default)]
pub struct Edits {
    /// What is staged, or why the table cannot be edited; `None` until its structure is read.
    staging: Option<Result<ChangeSet, ReadOnly>>,
    /// Where the page shown holds what addresses its rows.
    keys: Option<Result<KeyReader, ReadOnly>>,
    /// How to copy a row, once the structure is read.
    copying: Option<CopyPlan>,
    /// How many of the rows shown were read: the new ones come after them.
    read: usize,
    /// The rows shown that have staged edits, by their position. Every new row is one.
    marked: BTreeMap<usize, Marked>,
    phase: Phase,
    field: Option<Field>,
    /// Counts the editors ever opened, so the last word of a closed one is not taken for the next.
    opened: u64,
    refusal: Option<Refusal>,
    /// What happened to an edit away from any key or click, to be said aloud.
    news: Option<String>,
    /// Counts the pages shown, so that a paste asked for on one is not made on the next.
    page: u64,
    paste: Option<paste::Sheet>,
}

/// A row shown that has staged edits.
struct Marked {
    row: RowRef,
    is_deleted: bool,
    /// The columns of the page with an edit, in order; those of a new row that were set.
    columns: Vec<usize>,
}

/// The editor open on a cell. It holds the row it was opened on, which the page may have lost by
/// the time it closes.
pub struct Field {
    pub id: u64,
    /// Where its row was when it opened, which stays the row's key: see [`TableTab::row_key`].
    opened_at: usize,
    /// The place it was last fitted to and which way it grows there.
    fitted: Option<(CellAt, Growth)>,
    /// Why the column cannot hold empty text, when it cannot.
    never_empty: Option<String>,
    row: AnyRow,
    column: String,
    /// The text the cell had, empty when it had none. Leaving it so is no edit, which keeps a
    /// `NULL` that was looked at a `NULL`.
    before: String,
    /// The word shown while the editor is empty, for what the cell then becomes or stays.
    pub word: &'static str,
    pub text: TextEdit,
}

impl Field {
    /// Whether it holds something else than the cell.
    fn is_changed(&self) -> bool {
        self.text.is_composing() || self.text.text != self.before
    }

    /// Which way the editor grows from its cell.
    fn growth(&self) -> Growth {
        self.fitted.map(|(_, growth)| growth).unwrap_or_default()
    }
}

/// Why the last edit was refused.
struct Refusal {
    on: On,
    why: String,
    /// It only tells where a change went, which was made as asked.
    is_remark: bool,
}

/// What a refusal is about, which says how long it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum On {
    /// A cell: until another is chosen or the page is replaced.
    Cell(CellAt),
    /// An edit whose cell is left behind: until the next edit or the next page asked for.
    Left,
}

/// What the editor opens with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Begin {
    /// The value of the cell.
    Value,
    /// This text in its place, which was typed on the grid.
    Typed(String),
}

/// A cell with a staged edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changed<'a> {
    pub value: CellValue<'a>,
    pub was: CellValue<'a>,
}

/// How the value of a cell stands to the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellState<'a> {
    Read(CellValue<'a>),
    Edited(Changed<'a>),
    /// Of a new row.
    New(CellValue<'a>),
    /// Of a row staged to be deleted, as it was read.
    Deleted(CellValue<'a>),
}

impl<'a> CellState<'a> {
    pub fn value(self) -> CellValue<'a> {
        match self {
            CellState::Edited(changed) => changed.value,
            CellState::Read(value) | CellState::New(value) | CellState::Deleted(value) => value,
        }
    }
}

/// How a row stands to the database, whatever its cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowMark {
    New,
    Deleted,
}

pub(super) fn shown(value: &NewValue) -> CellValue<'_> {
    match value {
        NewValue::Value(text) | NewValue::Expr(text) => CellValue::Text(text),
        NewValue::Null => CellValue::Null,
        NewValue::Default => CellValue::Default,
    }
}

/// Why a value of `class` and `type_name` cannot be empty text, and the way out of an editor that
/// was emptied.
fn never_empty(class: TypeClass, type_name: &str, nullable: bool) -> String {
    let subject = match class {
        TypeClass::Number => "A number".to_owned(),
        TypeClass::Bool => "A boolean".to_owned(),
        TypeClass::DateTime => "A date or time".to_owned(),
        TypeClass::Json => "A JSON value".to_owned(),
        TypeClass::Uuid => "A UUID".to_owned(),
        _ => format!("A value of the type {type_name}"),
    };
    let instead = if nullable {
        "Use Set NULL."
    } else {
        "Press Escape to keep the value before."
    };
    format!("{subject} cannot be empty. {instead}")
}

impl TableTab {
    /// Finds out how the rows of the table `structure` describes are addressed, so that the pages
    /// select what it takes. Edits staged before stay, and so does an open editor; without either, what
    /// can be edited is judged anew.
    pub(super) fn prepare_edits(&mut self, structure: &TableStructure) {
        let identity = RowIdentity::resolve(structure, self.kind, self.dialect);
        self.query.identity = identity.as_ref().ok().cloned();
        self.edits.copying = Some(CopyPlan::new(structure, self.dialect));
        let is_idle = self.edits.field.is_none() && self.edits.staged().is_none_or(|staged| staged.is_empty());
        if self.edits.staging.is_none() || is_idle {
            let staging = identity.map(|identity| ChangeSet::new(self.object.clone(), structure, identity));
            self.edits.staging = Some(staging);
        }
    }

    /// Finds the columns that address a row in the page `grid`, and hides those the table's own
    /// columns do not include.
    pub(super) fn locate_rows(&mut self, grid: &mut Grid) {
        self.forget_paste();
        self.edits.keys = self.query.identity.as_ref().map(|identity| {
            let keys = identity.locate(|name| grid.columns.iter().rposition(|c| c.name == name));
            grid.show_first(self.query.columns.len());
            keys
        });
    }

    /// Finds the rows shown that have staged edits.
    pub(super) fn mark_edits(&mut self) {
        self.edits.marked.clear();
        self.mark_rows(0..self.grid.len());
    }

    /// Finds those of the rows `rows` shown that have staged edits.
    fn mark_rows(&mut self, rows: Range<usize>) {
        let found = self.find_edits(rows.clone());
        self.edits.marked.retain(|row, _| !rows.contains(row));
        self.edits.marked.extend(found);
    }

    fn find_edits(&self, rows: Range<usize>) -> Vec<(usize, Marked)> {
        let Some(staged) = self.edits.staged().filter(|staged| !staged.is_empty()) else {
            return Vec::new();
        };
        let keys = self.edits.keys.as_ref().and_then(|keys| keys.as_ref().ok());
        let of_table = |i: usize| Some((i, RowRef::Read(keys?.key(self.grid.row(i)?).ok()?)));
        let places: HashMap<&str, usize> = self.grid.columns.iter().map(|c| c.name.as_str()).zip(0..).collect();
        let read = self.edits.read;
        let new = (read..).zip(staged.inserted().map(RowRef::Inserted));
        (rows.start..rows.end.min(read))
            .filter_map(of_table)
            .chain(new.filter(|(i, _)| rows.contains(i)))
            .filter_map(|(i, row)| {
                let state = staged.row_state(&row);
                if state == RowState::Unchanged {
                    return None;
                }
                let columns = staged.edited_columns(&row);
                let mut columns: Vec<usize> = columns.filter_map(|name| places.get(name).copied()).collect();
                columns.sort_unstable();
                let is_deleted = state == RowState::Deleted;
                Some((
                    i,
                    Marked {
                        row,
                        is_deleted,
                        columns,
                    },
                ))
            })
            .collect()
    }

    /// The staged edits and what reads the key of a row, or why there are none to be made now.
    fn staging(&self) -> Result<(&ChangeSet, &KeyReader), String> {
        match self.commits.flow.locked() {
            Some(why) => Err(why.to_owned()),
            None => self.tracked(),
        }
    }

    /// The staged edits and what reads the key of a row, also while a commit holds the edits.
    fn tracked(&self) -> Result<(&ChangeSet, &KeyReader), String> {
        match (&self.edits.staging, &self.edits.keys) {
            (Some(Err(why)), _) | (_, Some(Err(why))) => Err(why.to_string()),
            (Some(Ok(staged)), Some(Ok(keys))) => Ok((staged, keys)),
            _ => Err(NOT_LOADED.to_owned()),
        }
    }

    /// Whether the rows of the page can be edited at all.
    pub fn is_editable(&self) -> bool {
        self.staging().is_ok()
    }

    /// The cell the editor is open on, with what it holds.
    pub fn editing(&self) -> Option<(CellAt, &Field)> {
        Some((self.edits.phase.at()?, self.edits.field.as_ref()?))
    }

    /// The text in the open editor.
    pub fn editor_mut(&mut self) -> Option<&mut TextEdit> {
        self.edits.field.as_mut().map(|field| &mut field.text)
    }

    /// The key of the page's row `i` in the table that draws it: its position, but the row being
    /// edited keeps the one it was opened under when a reload moves it, and the row that is there now
    /// has the other. So the editor keeps the focus, the caret and what an input method composes.
    pub fn row_key(&self, i: usize) -> usize {
        match self.editing() {
            Some((at, field)) if i == at.row => field.opened_at,
            Some((at, field)) if i == field.opened_at => at.row,
            _ => i,
        }
    }

    /// What the cell at row `row` and column `column` shows, and how that stands to the database.
    pub fn cell(&self, row: usize, column: usize) -> CellState<'_> {
        let read = self.grid.value(row, column).into();
        match self.edits.marked.get(&row) {
            None => CellState::Read(read),
            Some(marked) if marked.is_deleted => CellState::Deleted(read),
            Some(marked) if matches!(marked.row, RowRef::Inserted(_)) => {
                let name = self.grid.columns.get(column).map(|c| c.name.as_str());
                let staged = self.edits.staging.as_ref().and_then(|staging| staging.as_ref().ok());
                let value = staged
                    .zip(name)
                    .and_then(|(staged, name)| staged.cell(&marked.row, name));
                CellState::New(value.map_or(CellValue::Default, shown))
            }
            Some(_) => self
                .changed(row, column)
                .map_or(CellState::Read(read), CellState::Edited),
        }
    }

    /// Whether the row `row` shown is a new or a deleted one.
    pub fn row_mark(&self, row: usize) -> Option<RowMark> {
        let marked = self.edits.marked.get(&row)?;
        match marked.row {
            _ if marked.is_deleted => Some(RowMark::Deleted),
            RowRef::Inserted(_) => Some(RowMark::New),
            RowRef::Read(_) => None,
        }
    }

    /// The staged edit of the cell at row `row` and column `column` of the page, in a row of the
    /// table that is to stay.
    pub fn changed(&self, row: usize, column: usize) -> Option<Changed<'_>> {
        let marked = self.edits.marked.get(&row).filter(|marked| !marked.is_deleted)?;
        marked.columns.binary_search(&column).ok()?;
        let RowRef::Read(key) = &marked.row else { return None };
        let Some(Ok(staged)) = &self.edits.staging else {
            return None;
        };
        let name = &self.grid.columns.get(column)?.name;
        Some(Changed {
            value: shown(staged.cell(&marked.row, name)?),
            was: staged.original(key, name)?.as_deref().into(),
        })
    }

    /// Whether the cell at row `row` and column `column` of the page is part of the selection.
    pub fn is_selected(&self, row: usize, column: usize) -> bool {
        let area = self.ui.area(&self.grid);
        area.is_some_and(|area| area.rows.contains(&row) && area.columns.contains(&column))
    }

    /// How many rows are staged to be added, deleted and changed, on this page or another.
    pub fn staged_counts(&self) -> Counts {
        self.edits.staged().map(|staged| staged.counts()).unwrap_or_default()
    }

    /// How many rows have staged edits, on this page or another.
    pub fn edited_rows(&self) -> usize {
        self.staged_counts().total()
    }

    /// What the server does to other rows when the ones staged to be deleted go, `None` when nothing or
    /// when none are.
    pub fn deletes_also(&self) -> Option<String> {
        let structure = self.structure.as_ref().filter(|_| self.staged_counts().deleted > 0)?;
        Some(Spread::of(&self.object, structure)?.to_string())
    }

    /// Takes away what the bottom bar says of the last edit.
    pub(super) fn forget_refusal(&mut self) {
        self.edits.refusal = None;
    }

    /// Whether closing the tab would lose an edit, staged or still being typed.
    pub fn holds_edits(&self) -> bool {
        self.edited_rows() > 0 || self.edits.field.as_ref().is_some_and(Field::is_changed)
    }

    /// Why the last edit was refused, while the cell it was for is the active one or its editor is
    /// still open with the text that was refused.
    pub fn refusal(&self) -> Option<&str> {
        let refusal = self.edits.refusal.as_ref()?;
        let applies = match (refusal.on, self.edits.phase.at()) {
            (On::Left, _) => true,
            (On::Cell(at), Some(open)) => at == open && self.refused_text().is_some(),
            (On::Cell(at), None) => self.ui.selection().is_some_and(|s| s.active() == at),
        };
        applies.then_some(refusal.why.as_str())
    }

    /// Notes why an edit was refused, and returns it to be announced.
    fn refuse(&mut self, on: On, why: String) -> String {
        self.edits.refusal = Some(Refusal {
            on,
            why: why.clone(),
            is_remark: false,
        });
        why
    }

    /// Notes what became of an edit that is left behind, which nobody asked for just now.
    fn notice(&mut self, what: String) {
        self.edits.news = Some(self.refuse(On::Left, what));
    }

    /// Has `what` said aloud.
    pub(super) fn tell(&mut self, what: String) {
        self.edits.news = Some(what);
    }

    /// Drops everything staged with its undo history, and an open editor.
    pub(super) fn drop_edits(&mut self) {
        self.cancel_edit();
        if let Some(staged) = self.edits.staged_mut() {
            staged.clear();
        }
        self.edits.marked.clear();
        self.edits.refusal = None;
    }

    /// What became of an edit since this was last asked, to be said aloud.
    pub fn take_news(&mut self) -> Option<String> {
        self.edits.news.take()
    }

    /// The cell the refusal shown is about.
    pub fn refused_at(&self) -> Option<CellAt> {
        self.refusal()?;
        match self.edits.refusal.as_ref()?.on {
            On::Cell(at) => Some(at),
            On::Left => None,
        }
    }

    /// Whether the column `column` of the page takes empty text: a domain only when the type behind
    /// it, which is the one the page names, does.
    fn takes_empty_text(&self, column: &Column) -> bool {
        let own = self.column_info(&column.name).map_or(&column.ty, |c| &c.type_name);
        let takes = |type_name: &str| self.dialect.takes_empty_text(type_name, column.class);
        takes(own) && takes(&column.ty)
    }

    /// Why the text in the editor cannot be staged, when it was emptied in a column that takes no
    /// empty text.
    fn refused_text(&self) -> Option<&str> {
        let field = self.edits.field.as_ref()?;
        let emptied = field.text.text.is_empty() && !field.before.is_empty();
        field.never_empty.as_deref().filter(|_| emptied)
    }

    pub(super) fn column_info(&self, name: &str) -> Option<&ColumnInfo> {
        self.structure.as_ref()?.columns.iter().find(|c| c.name == name)
    }

    /// The page's rows `rows` as they were read, to stage edits of.
    fn read_rows(&self, rows: Range<usize>) -> Result<Vec<ReadRow>, String> {
        let (staged, keys) = self.staging()?;
        let columns = staged.columns_read(self.grid.columns.iter().map(|c| c.name.as_str()));
        rows.map(|i| {
            let row = self.grid.shared_row(i).ok_or(NOT_LOADED)?;
            let key = keys.key(&row).map_err(sentence)?;
            staged.share_row(key, row, &columns).map_err(sentence)
        })
        .collect()
    }

    /// Why no cell of the column `column` can be edited as text.
    fn check_column(&self, column: usize) -> Result<(), String> {
        let (staged, _) = self.staging()?;
        let column = self.grid.columns.get(column).ok_or(NOT_LOADED)?;
        staged.check_writable(&column.name).map_err(sentence)?;
        let type_name = self.column_info(&column.name).map_or(&column.ty, |c| &c.type_name);
        if self.dialect.reads_back(type_name) {
            Ok(())
        } else {
            Err(format!("The server does not take a {type_name} as text"))
        }
    }

    /// The editor for the cell `at`, or why its value cannot be edited in place.
    fn field(&self, at: CellAt, begin: Begin) -> Result<Field, String> {
        self.check_column(at.column)?;
        let state = self.cell(at.row, at.column);
        if matches!(state, CellState::Deleted(_)) {
            return Err(sentence(ChangeError::RowDeleted));
        }
        let column = self.grid.columns.get(at.column).ok_or(NOT_LOADED)?;
        let info = self.column_info(&column.name);
        let type_name = info.map_or(&column.ty, |c| &c.type_name);
        let nullable = info.is_none_or(|c| c.nullable);
        let takes_empty = self.takes_empty_text(column);
        let row = self.any_rows(at.row..at.row + 1)?.pop().ok_or(NOT_LOADED)?;
        let (before, word) = match state.value() {
            CellValue::Null => ("", "NULL"),
            CellValue::Default => ("", "DEFAULT"),
            CellValue::Text(text) => (text, "EMPTY"),
        };
        if before.len() > MAX_BYTES {
            return Err(format!(
                "The value is too large to edit in a cell: {} KB",
                before.len().div_ceil(1024)
            ));
        }
        let mut text = TextEdit::new(match begin {
            Begin::Value => before.to_owned(),
            Begin::Typed(typed) => typed,
        });
        text.focused = true;
        Ok(Field {
            id: self.edits.opened + 1,
            opened_at: at.row,
            fitted: None,
            never_empty: (!takes_empty).then(|| never_empty(column.class, type_name, nullable)),
            row,
            column: column.name.clone(),
            before: before.to_owned(),
            word,
            text,
        })
    }

    /// Opens the editor on the cell `at`, which becomes the selection, and keeps a preview tab open
    /// since it is in use. An editor open on another cell is settled first. The error says why the
    /// cell cannot be edited.
    pub fn edit_cell(&mut self, at: CellAt, begin: Begin) -> Result<(), String> {
        self.settle_edit()?;
        self.ui.select(Selection::cell(at));
        let is_leaving = self.is_leaving_page();
        if is_leaving && self.edits.refusal.as_ref().is_some_and(|r| r.on == On::Left) {
            return Err(PAGE_COMING.to_owned());
        }
        self.edits.refusal = None;
        if is_leaving {
            return Err(self.refuse(On::Cell(at), PAGE_COMING.to_owned()));
        }
        match self.field(at, begin) {
            Ok(field) => {
                self.preview = false;
                self.edits.opened = field.id;
                self.edits.field = Some(field);
                self.drive(Event::Open(at)).map(|_| ())
            }
            Err(why) => Err(self.refuse(On::Cell(at), why)),
        }
    }

    /// Closes the editor with its text staged and moves on, unless an input method is composing.
    /// Whether it closed, or why its text was refused.
    pub fn finish_edit(&mut self, then: Then) -> Result<bool, String> {
        let at = self.edits.phase.at();
        let gone = self.drive(Event::Done(then))?;
        if let (Some(at), Some(then)) = (at, gone) {
            let (cell, size) = (Selection::cell(at), self.grid.size());
            let next = match then {
                Then::Stay => Some(cell),
                Then::Down => Some(cell.moved(Move::Down, size)),
                Then::Right => cell.next(size),
                Then::Left => cell.previous(size),
            };
            self.ui.select(next.unwrap_or(cell));
        }
        Ok(gone.is_some())
    }

    /// Closes the editor and drops what was typed in it.
    pub fn cancel_edit(&mut self) {
        let _ = self.drive(Event::Cancel);
    }

    /// Closes an open editor with its text staged, for a focus that goes elsewhere. A text the column
    /// cannot hold keeps it open, and its cell selected.
    pub fn settle_edit(&mut self) -> Result<(), String> {
        self.drive(Event::Settle).map(|_| ())
    }

    /// For a page that was just asked for. When it is another one, the editor closes before its page
    /// goes: with its text staged, or without it when the column cannot hold it, which the bottom bar
    /// then says.
    pub(super) fn page_asked(&mut self) {
        self.edits.refusal = self.edits.refusal.take().filter(|refusal| refusal.on != On::Left);
        if self.is_leaving_page()
            && let Err(why) = self.close_edit()
        {
            self.notice(why);
        }
    }

    /// A failure takes the place of the page: the editor closes with it, and the bottom bar says what
    /// became of its text, which may be only half of what was meant.
    pub(super) fn page_failed(&mut self) {
        self.forget_paste();
        let Some(field) = &self.edits.field else { return };
        let typed = field.is_changed();
        match self.close_edit() {
            Err(why) => self.notice(format!("{PAGE_FAILED} {why}")),
            Ok(()) if typed => self.notice(format!("{PAGE_FAILED} The edit is kept as far as it was typed.")),
            Ok(()) => {}
        }
    }

    /// Settles the editor, or drops a text that cannot be staged and says so.
    fn close_edit(&mut self) -> Result<(), String> {
        self.settle_edit().map_err(|why| {
            self.cancel_edit();
            format!("{}. The edit was dropped.", why.trim_end_matches('.'))
        })
    }

    /// After the page was read again: moves the editor along with its row, with what is typed in it
    /// left alone. When the row is gone the editor closes, and the bottom bar says so.
    pub(super) fn follow_edit(&mut self) {
        let Some(field) = &self.edits.field else {
            self.edits.refusal = self.edits.refusal.take().filter(|refusal| refusal.on == On::Left);
            return;
        };
        let row = self.place_of(&field.row);
        let column = self.grid.columns.iter().position(|c| c.name == field.column);
        if let (Some(row), Some(column)) = (row, column) {
            let at = CellAt::new(row, column);
            let _ = self.drive(Event::Moved(at));
            self.ui.select(Selection::cell(at));
            if let Some(refusal) = &mut self.edits.refusal {
                refusal.on = On::Cell(at);
            }
            return;
        }
        let typed = field.is_changed();
        let why = match self.close_edit() {
            Err(why) => format!("{ROW_GONE} {why}"),
            Ok(()) if typed => format!("{ROW_GONE} Its edit is kept."),
            Ok(()) => ROW_GONE.to_owned(),
        };
        self.ui.clear();
        self.notice(why);
    }

    /// Where the open editor has to be fitted to the screen, when it is not yet.
    fn unfitted(&self) -> Option<CellAt> {
        let (at, field) = self.editing()?;
        field.fitted.is_none_or(|(fitted, _)| fitted != at).then_some(at)
    }

    /// Lets the editor on the cell `at` grow as `growth` says.
    fn fit_editor(&mut self, at: CellAt, growth: Growth) {
        if let Some(field) = &mut self.edits.field {
            field.fitted = Some((at, growth));
        }
    }

    fn drive(&mut self, event: Event) -> Result<Option<Then>, String> {
        if matches!(event, Event::Settle)
            && let Some(field) = &mut self.edits.field
        {
            field.text.finish_composition();
        }
        let composing = self.edits.field.as_ref().is_some_and(|f| f.text.is_composing());
        if !matches!(event, Event::Open(_)) {
            machine::step(&mut self.edits.phase, Event::Composing(composing));
        }
        let at = self.edits.phase.at();
        let stages = matches!(event, Event::Settle) || (matches!(event, Event::Done(_)) && !composing);
        if stages
            && let Some(at) = at
            && let Some(why) = self.refused_text().map(str::to_owned)
        {
            self.ui.select(Selection::cell(at));
            return Err(self.refuse(On::Cell(at), why));
        }
        let mut gone = None;
        for effect in machine::step(&mut self.edits.phase, event) {
            match effect {
                Effect::Stage => self.stage_field(at)?,
                Effect::Drop => {
                    self.edits.field = None;
                    self.edits.refusal = None;
                }
                Effect::Go(then) => gone = Some(then),
            }
        }
        Ok(gone)
    }

    /// Stages the text of the editor, which was open on the cell `at`, and closes it. A text the
    /// change set refuses is named and not kept.
    fn stage_field(&mut self, at: Option<CellAt>) -> Result<(), String> {
        self.edits.refusal = None;
        let Some(mut field) = self.edits.field.take() else {
            return Ok(());
        };
        field.text.finish_composition();
        if field.text.text == field.before {
            return Ok(());
        }
        let Some(Ok(staged)) = &mut self.edits.staging else {
            return Ok(());
        };
        let new = NewValue::value(field.text.text.as_str());
        let staged = staged.step(edit_of(&field.column), |edits| {
            edits.set(&field.row, &field.column, new)
        });
        if let Some(at) = at {
            self.mark_rows(at.row..at.row + 1);
        }
        match staged {
            Ok(()) => {
                self.edits_changed();
                Ok(())
            }
            Err(why) => Err(self.refuse(On::Left, sentence(why))),
        }
    }
}
