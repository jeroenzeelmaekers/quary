//! What a commit needs of the staged edits: which rows they are on, where the page shows those, and
//! the values it will have once they are saved.

use quary_core::changes::{ChangeSet, NewValue, RowRef};
use quary_core::grid::{Grid, Ordinal, Value};

use super::Edits;

/// The values cells of a page have once a commit saved them, each with its row and where that holds it.
type Written = Vec<(usize, Ordinal, Value)>;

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

    /// Whether the page shown has `row` at the position `i`.
    pub(in crate::table_tab) fn is_at(&self, row: &RowRef, i: usize) -> bool {
        self.marked.get(&i).is_some_and(|marked| marked.row == *row)
    }

    /// Takes the `rows` rows shown for rows of the table, the new ones among them too.
    pub(in crate::table_tab) fn all_are_read(&mut self, rows: usize) {
        self.read = rows;
    }

    /// Where the page shown has rows staged to be deleted, in order.
    pub(in crate::table_tab) fn deleted_here(&self) -> Vec<usize> {
        let marked = self.marked.iter().filter(|(_, marked)| marked.is_deleted);
        marked.map(|(&i, _)| i).collect()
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
        self.copying = None;
    }

    /// The staged values of the cells of the page `grid`, without those only the server knows.
    pub(in crate::table_tab) fn written(&self, grid: &Grid) -> Written {
        let Some(staged) = self.staged() else {
            return Vec::new();
        };
        let cells = self.marked.iter().flat_map(|(&row, marked)| {
            let columns = marked.columns.iter();
            columns.map(move |name| (row, name, &marked.row))
        });
        cells
            .filter_map(|(row, name, of)| {
                let ordinal = grid.column(name)?.ordinal();
                let value = match staged.cell(of, name)? {
                    NewValue::Value(text) => Some(text.clone()),
                    NewValue::Null => None,
                    NewValue::Default | NewValue::Expr(_) => return None,
                };
                Some((row, ordinal, value))
            })
            .collect()
    }
}
