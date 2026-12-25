//! What a commit needs of the staged edits: which rows they are on, where the page shows those, and
//! the values it will have once they are saved.

use quary_core::changes::{ChangeSet, NewValue, RowRef};
use quary_core::grid::{Grid, Value};

use super::Edits;

/// The values cells of a page have once a commit saved them, each with its row and column.
type Written = Vec<(usize, usize, Value)>;

impl Edits {
    pub(in crate::table_tab) fn staged(&self) -> Option<&ChangeSet> {
        self.staging.as_ref()?.as_ref().ok()
    }

    pub(in crate::table_tab) fn staged_mut(&mut self) -> Option<&mut ChangeSet> {
        self.staging.as_mut()?.as_mut().ok()
    }

    /// Where the page shown has `row`, which has staged edits.
    pub(in crate::table_tab) fn place_of(&self, row: &RowRef) -> Option<usize> {
        let mut marked = self.marked.iter();
        marked.find(|(_, marked)| marked.row == *row).map(|(&i, _)| i)
    }

    /// The rows with staged edits the page shown has.
    pub(in crate::table_tab) fn rows_here(&self) -> impl Iterator<Item = &RowRef> {
        self.marked.values().map(|marked| &marked.row)
    }

    /// The rows of the page have other keys by now.
    pub(in crate::table_tab) fn forget_keys(&mut self) {
        self.keys = None;
    }

    /// The table is another by now, and so is what can be staged on it.
    pub(in crate::table_tab) fn forget_table(&mut self) {
        self.staging = None;
        self.keys = None;
    }

    /// The staged values of the cells of the page `grid`, without those only the server knows.
    pub(in crate::table_tab) fn written(&self, grid: &Grid) -> Written {
        let Some(staged) = self.staged() else {
            return Vec::new();
        };
        let cells = self.marked.iter().flat_map(|(&row, marked)| {
            let columns = marked.columns.iter();
            columns.map(move |&column| (row, column, &marked.row))
        });
        cells
            .filter_map(|(row, column, of)| {
                let value = match staged.cell(of, &grid.columns.get(column)?.name)? {
                    NewValue::Value(text) => Some(text.clone()),
                    NewValue::Null => None,
                    NewValue::Default | NewValue::Expr(_) => return None,
                };
                Some((row, column, value))
            })
            .collect()
    }
}
