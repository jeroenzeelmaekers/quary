//! Setting, reverting and copying the cells a selection is on.

use quary_core::changes::{NewValue, RowRef};
use quary_core::display::CellValue;
use quary_core::grid::Snapshot;
use quary_core::selection::Area;

use super::{CellState, On, TableTab, sentence};

/// What a command sets the selected cells to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assign {
    Null,
    Empty,
    Default,
    /// The value that was read, or the default in a new row. A row staged to be deleted stays.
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

impl TableTab {
    /// Sets every selected cell as `what` says, in one step of the undo history; when one of them
    /// cannot be, none is, and the error says why. An editor open on one of them closes without its
    /// text, which this replaces, and one on another cell is settled first.
    pub fn assign(&mut self, what: Assign) -> Result<(), String> {
        let Some(area) = self.ui.area(&self.grid) else {
            return Ok(());
        };
        if let Some(why) = self.commits.flow.locked() {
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
        let rows = self.any_rows(area.rows.clone())?;
        let columns = &self.grid.columns[area.columns.clone()];
        let Some(Ok(staged)) = &mut self.edits.staging else {
            return Ok(());
        };
        staged
            .step(what.name(), |edits| {
                for row in &rows {
                    for column in columns {
                        edits.set(row, &column.name, new.clone())?;
                    }
                }
                Ok(())
            })
            .map_err(sentence)
    }

    /// Takes the edits of the cells in `area` back, from the rows that have any. A row staged to be
    /// deleted is kept again, with the edits it had.
    fn revert_in(&mut self, area: &Area) -> Result<(), String> {
        let Some(Ok(staged)) = &mut self.edits.staging else {
            return Ok(());
        };
        let marked = self.edits.marked.range(area.rows.clone());
        let columns = &self.grid.columns;
        staged
            .step(Assign::Read.name(), |edits| {
                for (_, marked) in marked {
                    if let (true, RowRef::Read(key)) = (marked.is_deleted, &marked.row) {
                        edits.restore(key);
                        continue;
                    }
                    for &column in marked.columns.iter().filter(|&column| area.columns.contains(column)) {
                        edits.revert_cell(&marked.row, &columns[column].name)?;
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

    /// Whether a selected row of the page has staged edits.
    pub fn has_edited_row_selected(&self) -> bool {
        let area = self.ui.area(&self.grid);
        area.is_some_and(|area| self.edits.marked.range(area.rows).next().is_some())
    }

    /// Whether a selected cell has a staged edit or is of a row staged to be deleted.
    pub fn has_edit_selected(&self) -> bool {
        self.ui.area(&self.grid).is_some_and(|area| {
            let mut rows = self.edits.marked.range(area.rows);
            rows.any(|(_, marked)| {
                marked.is_deleted || marked.columns.iter().any(|column| area.columns.contains(column))
            })
        })
    }

    /// The cells of the row `row` of the page that show something else than was read, each with its
    /// column: all of them in a new row.
    pub fn staged_cells(&self, row: usize) -> impl Iterator<Item = (usize, CellValue<'_>)> {
        (0..self.grid.columns.len()).filter_map(move |column| match self.cell(row, column) {
            CellState::Edited(changed) => Some((column, changed.value)),
            CellState::New(value) => Some((column, value)),
            CellState::Read(_) | CellState::Deleted(_) => None,
        })
    }

    /// Puts the staged edits in `rows`, a snapshot of the cells of `area`, so what is copied is
    /// what is shown. A cell set to its default has no value yet, which only an `INSERT` can say.
    pub fn put_edits(&self, area: &Area, rows: &mut Snapshot) {
        for (&row, marked) in self.edits.marked.range(area.rows.clone()) {
            for &column in marked.columns.iter().filter(|&column| area.columns.contains(column)) {
                let at = row - area.rows.start;
                match self.cell(row, column).value() {
                    CellValue::Text(text) => rows.set(at, column, Some(text.into())),
                    CellValue::Null => rows.set(at, column, None),
                    CellValue::Default => rows.set_default(at, column),
                }
            }
        }
    }
}
