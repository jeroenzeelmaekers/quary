//! What the type of a column makes of an edit: the values its editor lists, why its text is refused,
//! and the commands that need a type, for a boolean, a date and a UUID.

use std::io::{self, Read};

use quary_core::changes::NewValue;
use quary_core::display::CellValue;
use quary_core::form::{self, Form};
use quary_core::grid::Column;
use quary_core::schema::{ColumnInfo, TableStructure};
use quary_core::selection::Area;
use rune::TextEdit;

use crate::session::{StructureJob, TabJob};
use crate::workspace::TabId;

use super::{Assign, Field, TableTab};

/// Where the system gives out random bytes.
const RANDOM: &str = "/dev/urandom";

/// The text of an editor that opened with `before`, once it is another.
pub(super) fn typed<'a>(text: &'a TextEdit, before: &str) -> Option<&'a str> {
    (text.text != before).then_some(text.text.as_str())
}

/// What closing the editor does to its cell.
pub(super) enum Outcome {
    /// The cell stays as it is.
    Keep,
    Stage(NewValue),
}

impl Field {
    /// The text once it is another than the editor opened with.
    pub(super) fn typed(&self) -> Option<&str> {
        typed(&self.text, &self.before)
    }

    /// What closing the editor does, or why the column cannot hold its text. An editor that is only
    /// left, by a click elsewhere, is `settling` and takes no choice that was not made.
    pub(super) fn outcome(&self, settling: bool) -> Result<Outcome, String> {
        let typed = self.typed();
        if let Some(choices) = &self.choices {
            let chosen = if settling {
                choices.settled(typed)
            } else {
                choices.marked(typed)
            };
            if let Some(at) = chosen {
                return Ok(if choices.is_current(at) {
                    Outcome::Keep
                } else {
                    Outcome::Stage(choices.value(at))
                });
            }
        }
        let key = self
            .reference
            .as_ref()
            .and_then(|reference| reference.key(typed, self.form, settling));
        if let Some(key) = key {
            return Ok(if key == self.before && !key.is_empty() {
                Outcome::Keep
            } else {
                Outcome::Stage(NewValue::value(key))
            });
        }
        let Some(typed) = typed else {
            return Ok(Outcome::Keep);
        };
        if let Some(why) = self.never_empty.as_ref().filter(|_| typed.is_empty()) {
            return Err(why.clone());
        }
        if let Some(choices) = &self.choices {
            return Err(choices.refusal(typed));
        }
        match self.form.check(typed) {
            Ok(()) => Ok(Outcome::Stage(NewValue::value(typed))),
            Err(why) => Err(why.to_string()),
        }
    }
}

impl TableTab {
    /// Notes whether the cell of the editor `id` is on screen.
    pub(super) fn editor_seen(&mut self, id: u64, seen: bool) {
        if let Some(field) = self.edits.field.as_mut().filter(|field| field.id == id) {
            field.seen = seen;
        }
    }

    /// Asks for the labels of the table's enums again, since the type may have got another.
    pub(in crate::table_tab) fn labels_asked(&mut self, tab: TabId) -> Option<TabJob> {
        let mut columns = self.structure.as_ref()?.columns.iter();
        if !columns.any(|column| !column.enum_values.is_empty()) {
            return None;
        }
        let attempt = self.seq.next();
        self.edits.rereading = Some(attempt);
        Some(TabJob::Structure(StructureJob {
            tab,
            job: u64::from(attempt.0),
            table: self.object.clone(),
            stop: self.stop.clone(),
        }))
    }

    /// Takes the labels out of a structure that was read again as `job`, also for an open editor;
    /// `false` when that job is another one. The columns stay as they are, since the page and the staged
    /// edits are of those.
    pub(in crate::table_tab) fn labels_read(&mut self, job: u64, read: Option<&TableStructure>) -> bool {
        if self.edits.rereading.is_none_or(|attempt| u64::from(attempt.0) != job) {
            return false;
        }
        self.edits.rereading = None;
        let (Some(known), Some(read)) = (&mut self.structure, read) else {
            return true;
        };
        for column in &mut known.columns {
            let is_it = |c: &&ColumnInfo| c.name == column.name && c.type_name == column.type_name;
            if let Some(new) = read.columns.iter().find(is_it) {
                column.enum_values.clone_from(&new.enum_values);
            }
        }
        if let Some(field) = &mut self.edits.field
            && let Some(choices) = &mut field.choices
            && let Some(column) = known.columns.iter().find(|c| c.name == field.column)
        {
            choices.relabel(&column.enum_values);
        }
        true
    }

    /// How the values of the page's column `column` are written: the page names the type behind a
    /// domain.
    pub(super) fn form(&self, column: &Column) -> Form {
        self.dialect.form(&column.ty, column.class)
    }

    /// Whether every selected cell is of a column whose form `is` holds for.
    pub fn has_selected_only(&self, is: impl Fn(Form) -> bool) -> bool {
        self.ui.area(&self.grid).is_some_and(|area| {
            let mut columns = self.grid.shown_columns()[area.columns].iter();
            columns.all(|column| is(self.form(column)))
        })
    }

    /// What `what` sets the cells of `area` to, row by row.
    pub(super) fn new_values(&self, area: &Area, what: Assign) -> Result<Vec<NewValue>, String> {
        let columns = &self.grid.shown_columns()[area.columns.clone()];
        let count = area.rows.len() * columns.len();
        let row: Vec<NewValue> = match what {
            Assign::Uuid => {
                let made = uuids(count).map_err(|why| format!("No UUID could be made: {why}"))?;
                return Ok(made.into_iter().map(NewValue::value).collect());
            }
            Assign::Now(at) => {
                let now = columns.iter().filter_map(|column| self.form(column).now(at));
                now.map(NewValue::value).collect()
            }
            Assign::Bool(on) => vec![NewValue::value(on.to_string()); columns.len()],
            Assign::Empty => vec![NewValue::value(""); columns.len()],
            Assign::Default => vec![NewValue::Default; columns.len()],
            Assign::Null | Assign::Read => vec![NewValue::Null; columns.len()],
        };
        Ok(row.into_iter().cycle().take(count).collect())
    }

    /// What Space sets the selected cells to when they are booleans that can be edited: what comes
    /// after the active cell's value in true, false and, where all of them take it, `NULL`.
    pub(super) fn next_boolean(&self) -> Option<Assign> {
        let (staged, _) = self.staging().ok()?;
        let area = self.ui.area(&self.grid)?;
        let columns = &self.grid.shown_columns()[area.columns];
        let can_be_set =
            |column: &Column| self.form(column) == Form::Bool && staged.check_writable(&column.name).is_ok();
        if !columns.iter().all(can_be_set) {
            return None;
        }
        let nullable = |column: &Column| self.column_info(&column.name).is_some_and(|c| c.nullable);
        let active = self.ui.selection()?.kept_within(self.grid.size())?.active();
        let on = match self.cell(active.row, active.column).value() {
            CellValue::Text(text) => form::boolean(text),
            CellValue::Null | CellValue::Default => None,
        };
        Some(match on {
            Some(true) => Assign::Bool(false),
            Some(false) if columns.iter().all(nullable) => Assign::Null,
            Some(false) | None => Assign::Bool(true),
        })
    }
}

/// `count` random UUIDs.
pub(super) fn uuids(count: usize) -> io::Result<Vec<String>> {
    let mut random = std::fs::File::open(RANDOM)?;
    (0..count)
        .map(|_| {
            let mut bytes = [0; 16];
            random.read_exact(&mut bytes)?;
            Ok(form::uuid_v4(bytes))
        })
        .collect()
}
