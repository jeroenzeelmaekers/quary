//! Pasting cells from the clipboard over those of a table tab, from the selection on. Everything is
//! checked first, so a paste is staged as a whole, as one step of the undo history, or not at all.

mod view;

#[cfg(test)]
mod tests;

use std::ops::Range;

use quary_core::changes::NewValue;
use quary_core::form::Form;
use quary_core::grid::Column;
use quary_core::pasted::{Block, PasteError, Pasted, Reading, check_filling};
use quary_core::selection::{CellAt, Selection};

use super::rows::{counted, stage};
use super::{CellState, NOT_LOADED, On, TableTab};

pub use view::{key, needs_a_row, paste, sheet};

/// The most new rows a paste adds without asking.
const ADDED_UNASKED: usize = 5;
/// The most faults the sheet lists.
const LISTED: usize = 8;
/// The most columns a sentence names.
const NAMED: usize = 3;
/// The most characters of a value a fault shows.
const QUOTED: usize = 40;

const PAGE_CHANGED: &str = "The page was read again, so nothing was pasted";

/// Where a paste goes: what was selected when it was asked for, on the page shown then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    selection: Selection,
    page: u64,
}

/// The sheet over the tab a paste left open.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Sheet {
    Refused(Faults),
    /// Asks whether the lines pasted are one column or CSV.
    Splitting(Box<Commas>),
    /// Asks whether to add the rows that do not fit on the page.
    Adding(Box<Plan>),
}

/// Lines with commas that are to be pasted at `target`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Commas {
    target: Target,
    /// One column, with every line a value.
    lines: Block,
    /// The columns between the commas, or what is wrong with them.
    csv: Result<Block, PasteError>,
}

/// What the lines of [`Commas`] are taken for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Split {
    Lines,
    Csv,
}

/// Why a paste was refused: how many values, and the first of them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Faults {
    pub count: usize,
    pub listed: Vec<String>,
}

impl Faults {
    fn add(&mut self, fault: impl FnOnce() -> String) {
        self.count += 1;
        if self.listed.len() < LISTED {
            self.listed.push(fault());
        }
    }
}

/// A paste that was checked: the cells it goes to and what they get.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    /// The rows it covers, the ones past the end of the grid included.
    pub rows: Range<usize>,
    pub columns: Range<usize>,
    /// What each row gets, over and over when there are more rows than these.
    values: Vec<Vec<NewValue>>,
    /// How many of `rows` are past the end.
    pub added: usize,
    /// Whether the table has rows after those of the page.
    pub goes_on: bool,
    /// What became of the values another program left empty.
    empties: Option<String>,
}

/// Why nothing can be pasted.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Said(String),
    Listed(Faults),
}

/// What a column takes.
struct Taking<'a> {
    column: &'a Column,
    nullable: bool,
    empty_text: bool,
    form: Form,
    /// The values of an enum as they were read, none for another type.
    labels: &'a [String],
}

/// What an empty value of another program becomes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Empty {
    Text,
    Null,
}

impl Taking<'_> {
    /// What an empty value that does not say what it is stands for: empty text where the column takes
    /// that, else `NULL`, `None` when it can be neither.
    fn empty(&self) -> Option<Empty> {
        match (self.empty_text, self.nullable) {
            (true, _) => Some(Empty::Text),
            (false, true) => Some(Empty::Null),
            (false, false) => None,
        }
    }

    /// The value to stage for `pasted`, or why the column cannot hold it, by the rules a typed value
    /// has. The server judges the rest.
    fn value(&self, pasted: &Pasted) -> Result<NewValue, String> {
        match pasted {
            Pasted::Null if !self.nullable => Err("cannot be NULL".to_owned()),
            Pasted::Null => Ok(NewValue::Null),
            Pasted::Blank => match self.empty() {
                Some(Empty::Text) => Ok(NewValue::value("")),
                Some(Empty::Null) => Ok(NewValue::Null),
                None => Err("cannot be empty".to_owned()),
            },
            Pasted::Text(text) if text.is_empty() && !self.empty_text => Err("cannot be empty text".to_owned()),
            Pasted::Text(text) if text.contains('\0') => Err("cannot hold a zero character".to_owned()),
            Pasted::Text(text) => match self.misfit(text) {
                Some(why) => Err(format!("cannot hold {}: {why}", quoted(text))),
                None => Ok(NewValue::Value(text.clone())),
            },
        }
    }

    /// Why `text` is no value of the column's type.
    fn misfit(&self, text: &str) -> Option<String> {
        if !self.labels.is_empty() && !self.labels.iter().any(|label| label == text) {
            return Some("it is not in the list as it was read. Refresh the table if it was added since.".to_owned());
        }
        self.form.check(text).err().map(|why| why.to_string())
    }
}

/// Whether lines with commas are unlikely to be a column of values such as `1,5`, so that a paste asks
/// even where no second column can take them.
fn is_doubtful(csv: &Result<Block, PasteError>) -> bool {
    match csv {
        Ok(csv) => csv.columns() > 2,
        Err(_) => true,
    }
}

/// The start of `text` in quotes, on one line.
fn quoted(text: &str) -> String {
    let shown = text.chars().take(QUOTED);
    let shown: String = shown.map(|c| if c.is_control() { ' ' } else { c }).collect();
    let more = if text.chars().nth(QUOTED).is_some() { "…" } else { "" };
    format!("\"{shown}{more}\"")
}

fn named(columns: &[&str]) -> String {
    let more = columns.len().saturating_sub(NAMED);
    let shown = columns.len() - more;
    let mut parts: Vec<String> = columns[..shown].iter().map(|name| format!("\"{name}\"")).collect();
    if more > 0 {
        parts.push(format!("{more} more"));
    }
    match parts.pop() {
        Some(last) if !parts.is_empty() => format!("{} and {last}", parts.join(", ")),
        last => last.unwrap_or_default(),
    }
}

/// Says what the empty values of `block` became in the columns `taking`.
fn empties(block: &Block, taking: &[Taking]) -> Option<String> {
    let of = |kind: Empty| -> Vec<&str> {
        let columns = taking.iter().enumerate();
        let found = columns.filter(|(i, taking)| {
            taking.empty() == Some(kind) && block.rows().iter().any(|row| row.get(*i) == Some(&Pasted::Blank))
        });
        found.map(|(_, taking)| taking.column.name.as_str()).collect()
    };
    let (texts, nulls) = (of(Empty::Text), of(Empty::Null));
    let parts = [("empty text", texts), ("NULL", nulls)];
    let parts: Vec<String> = parts
        .iter()
        .filter(|(_, columns)| !columns.is_empty())
        .map(|(what, columns)| format!("{what} in {}", named(columns)))
        .collect();
    (!parts.is_empty()).then(|| format!("Empty values became {}.", parts.join(" and ")))
}

impl TableTab {
    /// Where a paste asked for now goes. The error says why nothing can be pasted, and the bottom bar
    /// shows it.
    pub(super) fn paste_target(&mut self) -> Result<Target, String> {
        self.make_ready()?;
        let Some(selection) = self.ui.selection() else {
            return Err("Select the cell to paste at".to_owned());
        };
        if let Err(why) = self.staging().map(|_| ()) {
            return Err(self.refuse(On::Cell(selection.active()), why));
        }
        Ok(Target {
            selection,
            page: self.edits.page,
        })
    }

    /// Pastes what was read from the clipboard at `target`, or asks first whether its lines are one
    /// column or CSV. Returns what to announce, nothing when it asks.
    pub(super) fn paste(
        &mut self,
        target: Target,
        reading: Result<Reading, PasteError>,
    ) -> Result<Option<String>, String> {
        let block = match reading {
            Ok(Reading::Block(block)) => Ok(block),
            Ok(Reading::Commas { lines, csv }) if is_doubtful(&csv) || self.takes_columns(target) => {
                self.make_ready()?;
                if self.edits.page == target.page {
                    self.edits.paste = Some(Sheet::Splitting(Box::new(Commas { target, lines, csv })));
                    return Ok(None);
                }
                Ok(lines)
            }
            Ok(Reading::Commas { lines, .. }) => Ok(lines),
            Err(fault) => Err(fault),
        };
        self.paste_block(target, block)
    }

    /// Whether the column after the first one pasted in can be pasted in as well.
    fn takes_columns(&self, target: Target) -> bool {
        let area = target.selection.area(self.grid.size());
        area.is_some_and(|area| self.check_column(area.columns.start + 1).is_ok())
    }

    /// Pastes the lines the sheet asks about as `split`, `None` when it asks about none.
    pub(super) fn split_paste(&mut self, split: Split) -> Option<Result<Option<String>, String>> {
        let Some(Sheet::Splitting(commas)) = self.edits.paste.take_if(|sheet| matches!(sheet, Sheet::Splitting(_)))
        else {
            return None;
        };
        let block = match split {
            Split::Lines => Ok(commas.lines),
            Split::Csv => commas.csv,
        };
        Some(self.paste_block(commas.target, block))
    }

    /// Stages `block` at `target`. A single value fills the whole selection, any other block starts
    /// at its first cell. A sheet says what is wrong with it, or asks before it adds more than a
    /// handful of rows. Returns what to announce, nothing when it asks.
    fn paste_block(&mut self, target: Target, block: Result<Block, PasteError>) -> Result<Option<String>, String> {
        self.make_ready()?;
        let active = On::Cell(target.selection.active());
        if self.edits.page != target.page {
            return Err(self.refuse(On::Left, PAGE_CHANGED.to_owned()));
        }
        let planned = match block {
            Ok(block) => self.plan(target.selection, &block),
            Err(fault) => Err(Refusal::Said(fault.to_string())),
        };
        let plan = match planned {
            Ok(plan) => plan,
            Err(Refusal::Said(why)) => return Err(self.refuse(active, why)),
            Err(Refusal::Listed(faults)) => {
                let s = if faults.count == 1 { "" } else { "s" };
                let why = format!("Nothing was pasted: {} problem{s}", faults.count);
                self.edits.paste = Some(Sheet::Refused(faults));
                return Err(self.refuse(active, why));
            }
        };
        let starts_new = plan.rows.start >= self.edits.read;
        if plan.added > ADDED_UNASKED || (plan.added > 0 && !starts_new && plan.goes_on) {
            self.edits.paste = Some(Sheet::Adding(Box::new(plan)));
            return Ok(None);
        }
        self.stage_paste(plan).map(Some)
    }

    /// Pastes what the sheet asks about, `None` when it asks nothing.
    pub(super) fn confirm_paste(&mut self) -> Option<Result<String, String>> {
        match self.edits.paste.take()? {
            Sheet::Adding(plan) => Some(self.stage_paste(*plan)),
            Sheet::Refused(_) | Sheet::Splitting(_) => None,
        }
    }

    pub(super) fn close_paste(&mut self) {
        self.edits.paste = None;
    }

    pub(in crate::table_tab) fn has_paste_sheet(&self) -> bool {
        self.edits.paste.is_some()
    }

    /// The page shown is replaced or covered, so a paste asked for before no longer knows its rows.
    pub(super) fn forget_paste(&mut self) {
        self.edits.page += 1;
        if matches!(self.edits.paste, Some(Sheet::Adding(_) | Sheet::Splitting(_))) {
            self.edits.paste = None;
            self.say_left(format!("{PAGE_CHANGED}."));
        }
    }

    /// The cells `block` goes to from `selection` on and what each gets.
    fn plan(&self, selection: Selection, block: &Block) -> Result<Plan, Refusal> {
        let size = self.grid.size();
        let area = selection
            .area(size)
            .ok_or_else(|| Refusal::Said(NOT_LOADED.to_owned()))?;
        if let Some(one) = block.single() {
            let cells = area.rows.len().saturating_mul(area.columns.len());
            check_filling(one, cells).map_err(|fault| Refusal::Said(fault.to_string()))?;
        }
        let filling = block.single().map(|one| Block::filled(one.clone(), area.columns.len()));
        let is_filling = filling.is_some();
        let (rows, columns) = if is_filling {
            (area.rows, area.columns)
        } else {
            let (row, column) = (area.rows.start, area.columns.start);
            (row..row + block.rows().len(), column..column + block.columns())
        };
        let block = filling.as_ref().unwrap_or(block);
        if columns.end > size.columns {
            let fits = size.columns - columns.start;
            return Err(Refusal::Said(format!(
                "Nothing was pasted: the text has {} and only {fits} fit from \"{}\" on",
                counted(columns.len(), "column"),
                self.grid.shown_columns()[columns.start].name
            )));
        }
        for column in columns.clone() {
            if let Err(why) = self.check_column(column) {
                let name = &self.grid.shown_columns()[column].name;
                return Err(Refusal::Said(format!("Nothing was pasted in \"{name}\": {why}")));
            }
        }
        let taking: Vec<Taking> = self.grid.shown_columns()[columns.clone()]
            .iter()
            .map(|column| {
                let info = self.column_info(&column.name);
                Taking {
                    column,
                    nullable: info.is_none_or(|info| info.nullable),
                    empty_text: self.takes_empty_text(column),
                    form: self.form(column),
                    labels: info.map(|info| info.enum_values.as_slice()).unwrap_or_default(),
                }
            })
            .collect();
        let mut faults = Faults::default();
        for row in rows.start..rows.end.min(size.rows) {
            if matches!(self.cell(row, columns.start), CellState::Deleted(_)) {
                let place = if is_filling {
                    format!("Row {}", self.paging.offset() + row as u64 + 1)
                } else {
                    format!("Pasted row {}", row - rows.start + 1)
                };
                faults.add(|| format!("{place}: the row of the table is marked for deletion"));
            }
        }
        let mut values = Vec::with_capacity(block.rows().len());
        for (i, row) in block.rows().iter().enumerate() {
            let mut taken = Vec::with_capacity(taking.len());
            for (taking, pasted) in taking.iter().zip(row) {
                match taking.value(pasted) {
                    Ok(value) => taken.push(value),
                    Err(why) if is_filling => faults.add(|| format!("\"{}\" {why}", taking.column.name)),
                    Err(why) => faults.add(|| format!("Pasted row {}: \"{}\" {why}", i + 1, taking.column.name)),
                }
            }
            values.push(taken);
        }
        if faults.count > 0 {
            return Err(Refusal::Listed(faults));
        }
        Ok(Plan {
            added: rows.end.saturating_sub(size.rows),
            goes_on: self.can_go_next(),
            rows,
            columns,
            values,
            empties: empties(block, &taking),
        })
    }

    fn stage_paste(&mut self, plan: Plan) -> Result<String, String> {
        self.change_rows(|table| {
            let shown = plan.rows.start..plan.rows.end.min(table.grid.len());
            let rows = table.any_rows(shown.clone())?;
            let columns = &table.grid.shown_columns()[plan.columns.clone()];
            let taken = plan.values.len();
            stage(&mut table.edits.staging, "Paste".to_owned(), |edits| {
                for (row, values) in rows.iter().zip(plan.values.iter().cycle()) {
                    for (column, value) in columns.iter().zip(values) {
                        edits.set(row, &column.name, value.clone())?;
                    }
                }
                for values in plan.values.iter().skip(taken.saturating_sub(plan.added)) {
                    let names = columns.iter().map(|column| column.name.as_str());
                    edits.insert(names.zip(values.iter().cloned()))?;
                }
                Ok(())
            })?;
            if plan.added > 0 {
                table.show_rows();
            } else {
                table.mark_rows(shown);
            }
            let first = CellAt::new(plan.rows.start, plan.columns.start);
            let last = CellAt::new(plan.rows.end - 1, plan.columns.end - 1);
            let selected = table.ui.area(&table.grid);
            if selected.is_none_or(|area| area.rows != plan.rows || area.columns != plan.columns) {
                table.ui.select(Selection::cell(first).extended_to(last));
            }
            let cells = plan.rows.len() * plan.columns.len();
            let mut said = format!("{} pasted, not committed", counted(cells, "cell"));
            if plan.added > 0 {
                said = format!("{said}, {} added", counted(plan.added, "new row"));
            }
            Ok(match plan.empties {
                Some(empties) => format!("{said}. {}", table.note(empties)),
                None => said,
            })
        })
    }
}
