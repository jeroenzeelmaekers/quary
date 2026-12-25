//! Editing the cells of a table tab. An edit is staged in the tab's [`ChangeSet`] under the key of
//! its row, so it stays with that row while pages come and go, until [`super::commit`] sends it to
//! the server.

mod commands;
mod held;
mod machine;
pub mod scenes;
mod view;

#[cfg(test)]
mod screen_tests;
#[cfg(test)]
pub(super) mod tests;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::ops::Range;

use quary_core::changes::{ChangeSet, NewValue, ReadRow, RowRef, RowState};
use quary_core::display::CellValue;
use quary_core::grid::{Column, Grid, Snapshot, Value};
use quary_core::query::{KeyReader, ReadOnly, RowIdentity};
use quary_core::schema::{ColumnInfo, TableStructure};
use quary_core::selection::{Area, CellAt, Move, Selection};
use quary_core::type_class::TypeClass;
use rune::TextEdit;

use crate::grid::Growth;

use super::TableTab;

pub use commands::{COMMANDS, EDIT, MENU, missing};
pub use machine::Then;
pub use view::{announce, begin, cancel, decorate, keeps_selection, refused_cell};

use machine::{Effect, Event, Phase};

/// The most bytes of a value a cell opens to edit: a longer one is slow to lay out in a cell.
const MAX_BYTES: usize = 32 * 1024;

const NOT_LOADED: &str = "The rows are not loaded";
const PAGE_COMING: &str = "Another page is loading";
const PAGE_FAILED: &str = "The page could not be read.";
const ROW_GONE: &str = "The row you were editing is no longer on this page.";

/// The edits of a table tab that are not saved, and the editor open on one of its cells.
#[derive(Default)]
pub struct Edits {
    /// What is staged, or why the table cannot be edited; `None` until its structure is read.
    staging: Option<Result<ChangeSet, ReadOnly>>,
    /// Where the page shown holds what addresses its rows.
    keys: Option<Result<KeyReader, ReadOnly>>,
    /// The rows of the page shown that have staged edits, by their position.
    marked: BTreeMap<usize, Marked>,
    phase: Phase,
    field: Option<Field>,
    /// Counts the editors ever opened, so the last word of a closed one is not taken for the next.
    opened: u64,
    refusal: Option<Refusal>,
    /// What happened to an edit away from any key or click, to be said aloud.
    news: Option<String>,
}

/// A row of the page shown that has staged edits.
struct Marked {
    row: RowRef,
    /// The columns of the page with an edit, in order.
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
    row: ReadRow,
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

/// What a command sets the selected cells to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assign {
    Null,
    Empty,
    Default,
    /// The value that was read.
    Read,
}

impl Assign {
    /// What the undo history calls it.
    fn name(self) -> &'static str {
        match self {
            Assign::Null => "Set NULL",
            Assign::Empty => "Set Empty",
            Assign::Default => "Set Default",
            Assign::Read => "Revert Cell",
        }
    }
}

/// A cell with a staged edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changed<'a> {
    pub value: CellValue<'a>,
    pub was: CellValue<'a>,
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

/// `why` with a capital, to stand on its own.
pub(super) fn sentence(why: impl Display) -> String {
    let why = why.to_string();
    let mut chars = why.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => why,
    }
}

impl TableTab {
    /// Finds out how the rows of the table `structure` describes are addressed, so that the pages
    /// select what it takes. Edits staged before stay.
    pub(super) fn prepare_edits(&mut self, structure: &TableStructure) {
        let identity = RowIdentity::resolve(structure, self.kind, self.dialect);
        self.query.identity = identity.as_ref().ok().cloned();
        if self.edits.staging.is_none() {
            let staging = identity.map(|identity| ChangeSet::new(self.object.clone(), structure, identity));
            self.edits.staging = Some(staging);
        }
    }

    /// Finds the columns that address a row in the page `grid`, and hides those the table's own
    /// columns do not include.
    pub(super) fn locate_rows(&mut self, grid: &mut Grid) {
        self.edits.keys = self.query.identity.as_ref().map(|identity| {
            let keys = identity.locate(|name| grid.columns.iter().rposition(|c| c.name == name));
            grid.show_first(self.query.columns.len());
            keys
        });
    }

    /// Finds the rows of the page shown that have staged edits.
    pub(super) fn mark_edits(&mut self) {
        self.edits.marked.clear();
        self.mark_rows(0..self.grid.len());
    }

    /// Finds those of the rows `rows` of the page that have staged edits.
    fn mark_rows(&mut self, rows: Range<usize>) {
        let found = self.find_edits(rows.clone());
        self.edits.marked.retain(|row, _| !rows.contains(row));
        self.edits.marked.extend(found);
    }

    fn find_edits(&self, rows: Range<usize>) -> Vec<(usize, Marked)> {
        let Ok((staged, keys)) = self.tracked() else {
            return Vec::new();
        };
        if staged.is_empty() {
            return Vec::new();
        }
        let places: HashMap<&str, usize> = self.grid.columns.iter().map(|c| c.name.as_str()).zip(0..).collect();
        rows.filter_map(|i| {
            let row = RowRef::Read(keys.key(self.grid.row(i)?).ok()?);
            if staged.row_state(&row) == RowState::Unchanged {
                return None;
            }
            let columns = staged.edited_columns(&row);
            let mut columns: Vec<usize> = columns.filter_map(|name| places.get(name).copied()).collect();
            columns.sort_unstable();
            Some((i, Marked { row, columns }))
        })
        .collect()
    }

    /// The staged edits and what reads the key of a row, or why there are none to be made now.
    fn staging(&self) -> Result<(&ChangeSet, &KeyReader), String> {
        match self.commits.locked() {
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

    /// The staged edit of the cell at row `row` and column `column` of the page.
    pub fn changed(&self, row: usize, column: usize) -> Option<Changed<'_>> {
        let marked = self.edits.marked.get(&row)?;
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

    /// How many rows have staged edits, on this page or another.
    pub fn edited_rows(&self) -> usize {
        match &self.edits.staging {
            Some(Ok(staged)) => staged.counts().total(),
            _ => 0,
        }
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
        self.edits.refusal = Some(Refusal { on, why: why.clone() });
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

    /// The editor for the cell `at`, or why its value cannot be edited in place.
    fn field(&self, at: CellAt, begin: Begin) -> Result<Field, String> {
        let (staged, _) = self.staging()?;
        let column = self.grid.columns.get(at.column).ok_or(NOT_LOADED)?;
        staged.check_writable(&column.name).map_err(sentence)?;
        let info = self.column_info(&column.name);
        let type_name = info.map_or(&column.ty, |c| &c.type_name);
        if !self.dialect.reads_back(type_name) {
            return Err(format!("The server does not take a {type_name} as text"));
        }
        let nullable = info.is_none_or(|c| c.nullable);
        let takes_empty = self.takes_empty_text(column);
        let row = self.read_rows(at.row..at.row + 1)?.pop().ok_or(NOT_LOADED)?;
        let value = match self.changed(at.row, at.column) {
            Some(changed) => changed.value,
            None => self.grid.value(at.row, at.column).into(),
        };
        let (before, word) = match value {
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
        let row = self.tracked().ok().and_then(|(_, keys)| {
            let is_it = |&i: &usize| {
                let key = self.grid.row(i).and_then(|row| keys.key(row).ok());
                key.is_some_and(|key| key == *field.row.key())
            };
            (0..self.grid.len()).find(is_it)
        });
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
        let staged = staged.step("Edit Cell", |edits| edits.update(&field.row, &field.column, new));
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

    /// Sets every selected cell as `what` says, in one step of the undo history; when one of them
    /// cannot be, none is, and the error says why. An editor open on one of them closes without its
    /// text, which this replaces, and one on another cell is settled first.
    pub fn assign(&mut self, what: Assign) -> Result<(), String> {
        let Some(area) = self.ui.area(&self.grid) else {
            return Ok(());
        };
        if let Some(why) = self.commits.locked() {
            return Err(why.to_owned());
        }
        match self.edits.phase.at() {
            Some(at) if !(area.rows.contains(&at.row) && area.columns.contains(&at.column)) => self.settle_edit()?,
            _ => self.cancel_edit(),
        }
        self.edits.refusal = None;
        let assigned = self.assign_in(&area, what);
        self.mark_rows(area.rows);
        match (assigned, self.ui.selection()) {
            (Ok(()), _) => {
                self.preview = false;
                self.edits_changed();
                Ok(())
            }
            (Err(why), Some(selection)) => Err(self.refuse(On::Cell(selection.active()), why)),
            (Err(why), None) => Err(why),
        }
    }

    fn assign_in(&mut self, area: &Area, what: Assign) -> Result<(), String> {
        let new = match what {
            Assign::Null => NewValue::Null,
            Assign::Empty => NewValue::value(""),
            Assign::Default => NewValue::Default,
            Assign::Read => return self.revert_in(area),
        };
        for column in &self.grid.columns[area.columns.clone()] {
            let info = self.column_info(&column.name);
            let refused = match what {
                Assign::Null if info.is_some_and(|c| !c.nullable) => "cannot be NULL",
                Assign::Empty if !self.takes_empty_text(column) => "cannot be empty text",
                _ => continue,
            };
            return Err(format!("\"{}\" {refused}", column.name));
        }
        let rows = self.read_rows(area.rows.clone())?;
        let columns = &self.grid.columns[area.columns.clone()];
        let Some(Ok(staged)) = &mut self.edits.staging else {
            return Ok(());
        };
        staged
            .step(what.name(), |edits| {
                for row in &rows {
                    for column in columns {
                        edits.update(row, &column.name, new.clone())?;
                    }
                }
                Ok(())
            })
            .map_err(sentence)
    }

    /// Takes the edits of the cells in `area` back, from the rows that have any.
    fn revert_in(&mut self, area: &Area) -> Result<(), String> {
        let Some(Ok(staged)) = &mut self.edits.staging else {
            return Ok(());
        };
        let marked = self.edits.marked.range(area.rows.clone());
        let columns = &self.grid.columns;
        staged
            .step(Assign::Read.name(), |edits| {
                for (_, Marked { row, columns: edited }) in marked {
                    for &column in edited.iter().filter(|&column| area.columns.contains(column)) {
                        edits.revert_cell(row, &columns[column].name)?;
                    }
                }
                Ok(())
            })
            .map_err(sentence)
    }

    /// The selected rows of the page that have staged edits.
    pub fn edited_selected(&self) -> Vec<RowRef> {
        let Some(area) = self.ui.area(&self.grid) else {
            return Vec::new();
        };
        let marked = self.edits.marked.range(area.rows);
        marked.map(|(_, marked)| marked.row.clone()).collect()
    }

    /// Whether a selected cell has a staged edit.
    pub fn has_edit_selected(&self) -> bool {
        self.ui.area(&self.grid).is_some_and(|area| {
            let mut rows = self.edits.marked.range(area.rows);
            rows.any(|(_, marked)| marked.columns.iter().any(|column| area.columns.contains(column)))
        })
    }

    /// Puts the staged edits in `rows`, a snapshot of the cells of `area`, so what is copied is
    /// what is shown. A cell set to its default has no value yet and is copied as `NULL`.
    pub fn put_edits(&self, area: &Area, rows: &mut Snapshot) {
        for (&row, marked) in self.edits.marked.range(area.rows.clone()) {
            for &column in marked.columns.iter().filter(|&column| area.columns.contains(column)) {
                if let Some(changed) = self.changed(row, column) {
                    let value: Value = match changed.value {
                        CellValue::Text(text) => Some(text.into()),
                        CellValue::Null | CellValue::Default => None,
                    };
                    rows.set(row - area.rows.start, column, value);
                }
            }
        }
    }
}
