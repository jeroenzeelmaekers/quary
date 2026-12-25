//! Undo and redo of what is staged in a table tab, one action of the user at a time. A step says by
//! name which column it changed, so it finds its cell again wherever the page shows that column.

use quary_core::changes::{ChangeSet, RowRef, Step};
use quary_core::display::Shown;
use quary_core::grid::thousands;
use quary_core::selection::{CellAt, Selection};

use super::{On, TableTab};

/// The most characters of a column's name a step is called by.
const NAME_CHARS: usize = 40;
/// The most characters of a value that is said aloud.
const VALUE_CHARS: usize = 40;

/// Which way to go through the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walk {
    Undo,
    Redo,
}

impl Walk {
    fn verb(self) -> &'static str {
        match self {
            Walk::Undo => "Undo",
            Walk::Redo => "Redo",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Walk::Undo => "Undone",
            Walk::Redo => "Redone",
        }
    }

    fn back(self) -> Walk {
        match self {
            Walk::Undo => Walk::Redo,
            Walk::Redo => Walk::Undo,
        }
    }
}

/// What the history calls an edit of a cell of `column`.
pub(super) fn edit_of(column: &str) -> String {
    match column.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("Edit of \"{}…\"", &column[..end]),
        None => format!("Edit of \"{column}\""),
    }
}

impl TableTab {
    /// The history, while it can be gone through: not during a commit nor while nobody knows how one
    /// ended, and not in an open editor, whose text has a history of its own.
    fn history(&self) -> Option<&ChangeSet> {
        let is_free = self.commits.flow.locked().is_none() && self.edits.field.is_none();
        self.edits.staged().filter(|_| is_free)
    }

    fn next_step(&self, walk: Walk) -> Option<&Step> {
        let history = self.history()?;
        match walk {
            Walk::Undo => history.next_undo(),
            Walk::Redo => history.next_redo(),
        }
    }

    pub fn can_walk(&self, walk: Walk) -> bool {
        self.next_step(walk).is_some()
    }

    /// Why it cannot go that way now.
    pub fn why_not(&self, walk: Walk) -> Option<&'static str> {
        if self.can_walk(walk) {
            return None;
        }
        let nothing = match walk {
            Walk::Undo => "Nothing to undo",
            Walk::Redo => "Nothing to redo",
        };
        let open = self.edits.field.as_ref().map(|_| "Finish the open edit first");
        Some(self.commits.flow.locked().or(open).unwrap_or(nothing))
    }

    /// What going that way does now: `Undo Edit of "total"`.
    pub fn walk_title(&self, walk: Walk) -> Option<String> {
        let step = self.next_step(walk)?;
        Some(format!("{} {}", walk.verb(), step.name))
    }

    /// Takes the last step back, or brings the last one taken back again. Selects the first cell it
    /// changed that the page shown has, and returns it; when the page has none of its rows, the bottom
    /// bar says which they are. A new row that went is nowhere, and what was selected stays so.
    pub fn walk(&mut self, walk: Walk) -> Option<CellAt> {
        let step = self.next_step(walk)?.clone();
        let is_new = step
            .place
            .as_ref()
            .is_some_and(|place| matches!(place.row, RowRef::Inserted(_)));
        let of_table = |at: &CellAt| at.row < self.edits.read;
        let first = self.place_of_step(&step).filter(of_table);
        let other = self.other_place(&step, walk).filter(of_table);
        let staged = self.edits.staged_mut()?;
        match walk {
            Walk::Undo => staged.undo(),
            Walk::Redo => staged.redo(),
        };
        self.edits.refusal = None;
        self.show_staged();
        let first = first.or_else(|| self.place_of_step(&step));
        let at = first.or(other).or_else(|| self.other_place(&step, walk.back()));
        let done = format!("{}: {}", walk.done(), step.name);
        let is_settled = matches!(self.edits.keys, Some(Ok(_))) && self.loading_page().is_none();
        if let Some(at) = at {
            self.ui.select(Selection::cell(at));
            let value = first.filter(|_| step.is_one_cell && is_settled);
            self.tell(match value.and_then(|at| self.short_value(&step, at)) {
                Some(value) => format!("{done}. It is {value} again."),
                None => done,
            });
        } else if is_settled
            && !is_new
            && let Some(rows) = self.name_rows(&step)
        {
            self.remark(format!("{done}. {rows} not among the rows shown."));
        } else {
            self.tell(done);
        }
        at
    }

    /// Says what became of a change that was made out of sight, aloud and in the bottom bar.
    fn remark(&mut self, what: String) {
        let what = self.note(what);
        self.tell(what);
    }

    /// Has the bottom bar say how a change went that was made as asked, and returns it to be announced.
    pub(super) fn note(&mut self, what: String) -> String {
        let what = self.refuse(On::Left, what);
        if let Some(refusal) = &mut self.edits.refusal {
            refusal.is_remark = true;
        }
        what
    }

    /// Whether what [`TableTab::refusal`] says is that something could not be done.
    pub fn is_refused(&self) -> bool {
        self.edits.refusal.as_ref().is_some_and(|refusal| !refusal.is_remark)
    }

    /// The rows of `step` as the subject of a sentence.
    fn name_rows(&self, step: &Step) -> Option<String> {
        if step.rows > 1 {
            return Some(format!("Its {} rows are", thousands(step.rows as u64)));
        }
        let name = match &step.place.as_ref()?.row {
            RowRef::Read(key) => self.edits.staged()?.name_of(key),
            RowRef::Inserted(_) => None,
        };
        Some(name.map_or_else(|| "Its row is".to_owned(), |name| format!("Its row, {name}, is")))
    }

    /// What the cell `at` that `step` changed shows now, unless that is long.
    fn short_value(&self, step: &Step, at: CellAt) -> Option<String> {
        let column = self.grid.shown_columns().get(at.column)?;
        if step.place.as_ref()?.column.as_ref() != Some(&column.name) {
            return None;
        }
        let text = Shown::new(self.cell(at.row, at.column).value(), column.class).text;
        (text.chars().count() <= VALUE_CHARS).then_some(text)
    }

    /// Where the page shows the first cell `step` changed. Its row has edits on one side of the step,
    /// so it is found before the step is taken or after.
    fn place_of_step(&self, step: &Step) -> Option<CellAt> {
        let row = self.edits.place_of(&step.place.as_ref()?.row)?;
        Some(self.cell_of(step, row))
    }

    /// Where the page shows any row of `step`, which going the way `walk` changes next.
    fn other_place(&self, step: &Step, walk: Walk) -> Option<CellAt> {
        let staged = self.edits.staged()?;
        let changes = |row: &RowRef| match walk {
            Walk::Undo => staged.undo_changes(row),
            Walk::Redo => staged.redo_changes(row),
        };
        let mut marked = self.edits.marked.iter();
        let (&row, _) = marked.find(|(_, marked)| changes(&marked.row))?;
        Some(self.cell_of(step, row))
    }

    /// The cell of the page's row `row` in the column `step` names, or in the active one.
    fn cell_of(&self, step: &Step, row: usize) -> CellAt {
        let named = step.place.as_ref().and_then(|place| place.column.as_deref());
        let column = named.and_then(|name| self.grid.shown_columns().iter().position(|c| c.name == name));
        let active = || self.ui.selection().map_or(0, |selection| selection.active().column);
        CellAt::new(row, column.unwrap_or_else(active))
    }
}
