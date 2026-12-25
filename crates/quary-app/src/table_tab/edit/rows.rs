//! New rows, copies of rows and deleted ones. The new rows are shown after those of whichever page is
//! shown, in the order they were added, since the server has given them no place yet.

use std::ops::Range;

use quary_core::changes::{AnyRow, ChangeError, ChangeSet, RowRef, Staged};
use quary_core::grid::{Grid, thousands};
use quary_core::query::ReadOnly;
use quary_core::selection::{CellAt, Selection};

use super::{NOT_LOADED, On, PAGE_COMING, TableTab, sentence};

pub(super) fn counted(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", thousands(n as u64))
}

/// What the undo history calls doing `what` to `n` rows.
fn step_name(what: &str, n: usize) -> String {
    if n == 1 {
        format!("{what} Row")
    } else {
        format!("{what} {} Rows", thousands(n as u64))
    }
}

/// Which columns of `copies` copies hold a value again that has to be unique; `None` when no key of
/// `repeated` does.
fn clash(copies: usize, repeated: &[&[String]]) -> Option<String> {
    let quoted = |names: &&[String]| -> String {
        let names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
        match names.as_slice() {
            [one] => one.clone(),
            _ => format!("{} together", names.join(", ")),
        }
    };
    let keys: Vec<String> = repeated.iter().map(quoted).collect();
    let copy = if copies == 1 { "copy repeats" } else { "copies repeat" };
    let unique = if keys.len() == 1 { "has" } else { "have" };
    (!keys.is_empty()).then(|| {
        format!(
            "The {copy} {}, which {unique} to be unique. Change it in the new row.",
            keys.join(" and ")
        )
    })
}

pub(super) fn stage<T>(
    staging: &mut Option<Result<ChangeSet, ReadOnly>>,
    name: String,
    edit: impl FnOnce(&mut Staged) -> Result<T, ChangeError>,
) -> Result<T, String> {
    match staging {
        Some(Ok(staged)) => staged.step(name, edit).map_err(sentence),
        _ => Err(NOT_LOADED.to_owned()),
    }
}

impl TableTab {
    fn new_rows(&self) -> usize {
        self.edits.staged().map_or(0, |staged| staged.counts().inserted)
    }

    /// Puts the new rows after those of `grid`, a page that was just read. Whether the selection then
    /// covers other new rows than before, because the page has more or fewer rows of the table.
    pub(in crate::table_tab) fn end_with_new_rows(&mut self, grid: &mut Grid) -> bool {
        let read = grid.len();
        let before = std::mem::replace(&mut self.edits.read, read);
        let new = self.new_rows();
        if new > 0 {
            grid.end_with_blank(read, new);
        }
        let selected = self.ui.area(&self.grid);
        before != read && selected.is_some_and(|area| area.rows.end > before)
    }

    /// The number of the new row shown at `i` among the new ones, counted from 1.
    pub fn new_row_number(&self, i: usize) -> usize {
        i.saturating_sub(self.edits.read) + 1
    }

    /// Shows the new rows there are now after those that were read, and marks all rows again. When new
    /// rows went, a selection of new rows alone becomes one cell of another new one, or none when there
    /// is no other: the next key would change every row it stayed on, or one of the table.
    pub(in crate::table_tab) fn show_rows(&mut self) {
        let (read, new) = (self.edits.read, self.new_rows());
        let went = self.grid.len() > read + new;
        let on_new = self.ui.area(&self.grid).filter(|area| went && area.rows.start >= read);
        if self.grid.len() != read + new {
            self.grid.end_with_blank(read, new);
        }
        self.mark_edits();
        match self.ui.selection().and_then(|s| s.kept_within(self.grid.size())) {
            Some(selection) => self.ui.select(selection),
            None => self.ui.clear(),
        }
        if let (Some(area), Some(selection)) = (on_new, self.ui.selection()) {
            let row = area.rows.start.min((read + new).saturating_sub(1));
            if new == 0 {
                self.ui.clear();
            } else {
                let column = selection.active().column;
                self.ui.select(Selection::cell(CellAt::new(row, column)));
            }
        }
    }

    /// The rows `rows` shown, to stage edits of.
    pub(super) fn any_rows(&self, rows: Range<usize>) -> Result<Vec<AnyRow>, String> {
        let read = self.edits.read;
        let of_table = self.read_rows(rows.start..rows.end.min(read))?;
        let new = self.edits.marked.range(rows.start.max(read).min(rows.end)..rows.end);
        let new = new.filter_map(|(_, marked)| match marked.row {
            RowRef::Inserted(id) => Some(AnyRow::Inserted(id)),
            RowRef::Read(_) => None,
        });
        Ok(of_table.into_iter().map(AnyRow::Read).chain(new).collect())
    }

    /// Where the row `row` is now, `None` when it is not shown.
    pub(super) fn place_of(&self, row: &AnyRow) -> Option<usize> {
        match row {
            AnyRow::Inserted(id) => self.edits.place_of(&RowRef::Inserted(*id)),
            AnyRow::Read(row) => {
                let (_, keys) = self.tracked().ok()?;
                let is_it = |&i: &usize| {
                    let key = self.grid.shared_row(i).and_then(|row| keys.key_of(&row).ok());
                    key.is_some_and(|key| key == *row.key())
                };
                (0..self.edits.read).find(is_it)
            }
        }
    }

    /// Closes the editor with its text staged, or says why the rows cannot be changed now.
    pub(super) fn make_ready(&mut self) -> Result<(), String> {
        if let Some(why) = self.commits.flow.locked() {
            return Err(why.to_owned());
        }
        self.settle_edit()?;
        self.edits.refusal = None;
        if self.is_leaving_page() {
            return Err(self.refuse_here(PAGE_COMING.to_owned()));
        }
        Ok(())
    }

    /// Notes why the selected cells or rows cannot be changed.
    fn refuse_here(&mut self, why: String) -> String {
        match self.ui.selection() {
            Some(selection) => self.refuse(On::Cell(selection.active()), why),
            None => why,
        }
    }

    /// Does `change` to the rows once the editor is closed. A preview tab stays open, since it is in
    /// use.
    pub(super) fn change_rows(
        &mut self,
        change: impl FnOnce(&mut TableTab) -> Result<String, String>,
    ) -> Result<String, String> {
        self.make_ready()?;
        let done = change(self).map_err(|why| self.refuse_here(why))?;
        self.preview = false;
        self.edits_changed();
        Ok(done)
    }

    /// The rows the selection is on, to do `what` to, unless it is of columns: those cover every row
    /// without anyone having picked them.
    fn selected_rows(&self, what: &str) -> Result<Range<usize>, String> {
        self.staging()?;
        let selection = self.ui.selection().filter(|s| !s.is_of_columns());
        let area = selection.and_then(|s| s.area(self.grid.size()));
        area.map(|area| area.rows)
            .ok_or_else(|| format!("Select rows to {what} them"))
    }

    /// Adds a row at the end with every column at its default, and selects the first cell of it that
    /// can be edited. Returns what to announce, as the others here do.
    pub fn add_row(&mut self) -> Result<String, String> {
        self.change_rows(|table| {
            table.staging()?;
            stage(&mut table.edits.staging, step_name("Add", 1), |edits| {
                edits.insert(std::iter::empty())
            })?;
            table.show_rows();
            let mut columns = 0..table.grid.shown_columns().len();
            let first = columns.find(|&column| table.check_column(column).is_ok());
            let last = table.grid.len().saturating_sub(1);
            table
                .ui
                .select(Selection::cell(CellAt::new(last, first.unwrap_or_default())));
            Ok("New row added, not committed".to_owned())
        })
    }

    /// Adds a copy of each selected row at the end and selects the copies. The bottom bar says so when
    /// a copy holds a value again that has to be unique.
    pub fn duplicate_rows(&mut self) -> Result<String, String> {
        self.change_rows(|table| {
            let rows = table.any_rows(table.selected_rows("duplicate")?)?;
            let copies = rows.len();
            let Some(plan) = &table.edits.copying else {
                return Err(NOT_LOADED.to_owned());
            };
            let repeated = stage(&mut table.edits.staging, step_name("Duplicate", copies), |edits| {
                edits.duplicate(&rows, plan)
            })?;
            let clash = clash(copies, &repeated);
            table.show_rows();
            let end = table.grid.len();
            let first = Selection::row(end.saturating_sub(copies));
            table
                .ui
                .select(first.extended_to(CellAt::new(end.saturating_sub(1), 0)));
            let added = format!("{} duplicated, not committed", counted(copies, "row"));
            Ok(match clash {
                Some(clash) => format!("{added}. {}", table.refuse(On::Left, clash)),
                None => added,
            })
        })
    }

    /// Whether every row the selection is on is staged to be deleted, so that deleting them again keeps
    /// them.
    pub fn has_only_deleted_selected(&self) -> bool {
        self.selected_rows("").is_ok_and(|rows| self.are_deleted(rows))
    }

    fn are_deleted(&self, rows: Range<usize>) -> bool {
        let marked = self.edits.marked.range(rows.clone());
        marked.filter(|(_, marked)| marked.is_deleted).count() == rows.len()
    }

    /// Stages the deletion of the selected rows, which stay in sight; when all of them were staged to
    /// be deleted, they are kept again instead. A new row just goes. The bottom bar names the tables
    /// whose rows the server deletes or changes along.
    pub fn delete_rows(&mut self) -> Result<String, String> {
        self.change_rows(|table| {
            let selected = table.selected_rows("delete")?;
            if table.are_deleted(selected.clone()) {
                return table.restore_rows(selected);
            }
            let rows = table.any_rows(selected.clone())?;
            stage(
                &mut table.edits.staging,
                step_name("Delete", rows.len()),
                |edits| -> Result<(), ChangeError> {
                    for row in &rows {
                        match row {
                            AnyRow::Read(row) => edits.delete(row),
                            AnyRow::Inserted(id) => edits.remove_inserted(*id)?,
                        }
                    }
                    Ok(())
                },
            )?;
            let removed = rows.iter().filter(|row| matches!(row, AnyRow::Inserted(_))).count();
            let deleted = rows.len() - removed;
            if removed == 0 {
                table.mark_rows(selected);
            } else {
                table.show_rows();
            }
            let deleted_rows = format!("{} deleted, not committed", counted(deleted, "row"));
            let removed_rows = format!("{} removed", counted(removed, "new row"));
            let said = match (deleted, removed) {
                (0, _) => return Ok(removed_rows),
                (_, 0) => deleted_rows,
                _ => format!("{deleted_rows}, {removed_rows}"),
            };
            Ok(match table.deletes_also() {
                Some(also) => format!("{said}. {}", table.refuse(On::Left, also)),
                None => said,
            })
        })
    }

    fn restore_rows(&mut self, rows: Range<usize>) -> Result<String, String> {
        let marked = self.edits.marked.range(rows.clone());
        stage(&mut self.edits.staging, step_name("Restore", rows.len()), |edits| {
            for (_, marked) in marked {
                if let RowRef::Read(key) = &marked.row {
                    edits.restore(key);
                }
            }
            Ok(())
        })?;
        let restored = format!("{} restored", counted(rows.len(), "row"));
        self.mark_rows(rows);
        Ok(restored)
    }
}
