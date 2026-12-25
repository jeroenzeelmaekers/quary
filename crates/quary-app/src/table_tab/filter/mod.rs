//! The filter bar of a table tab: conditions put together row by row or written as SQL, and the
//! ones the table's pages are read with, which stay in [`TableTab::query`] until others are
//! applied.

pub mod commands;
#[cfg(test)]
mod tests;
mod view;

use quary_core::dialect::Dialect;
use quary_core::query::page::{CHEAP_COUNT, RowCount};
use quary_core::query::{
    Combine, Filter, FilterColumn, FilterOp, FilterValue, Operands, QueryColumn, TableQuery, list,
};
use rune::TextEdit;
use rune_kit::{ComboboxState, SelectState};

use crate::session::TabJob;
use crate::workspace::TabId;

use super::TableTab;

pub use view::{bar, indicator, problem};

/// The key of the bar.
pub const BAR: &str = "filter-bar";
/// The key of the button that opens the bar when the rows are filtered.
const SHOW: &str = "show-filters";
/// The key of the editor for a condition in SQL.
const SQL: &str = "filter-sql";

/// Said when a cell's filter would have to be written over SQL that was typed.
const SQL_DRAFT: &str = "This SQL is not applied, and the filter would be written over it. \
Apply it or clear it, then filter by the cell again.";

/// Which of its two forms the bar shows, and applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Rows,
    Sql,
}

/// What a table's rows are filtered by.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conditions {
    pub filters: Vec<Filter>,
    pub combine: Combine,
    /// The user's own `WHERE`.
    pub raw_where: Option<String>,
}

impl Conditions {
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty() && self.raw_where.is_none()
    }

    /// Whether one more filter can join them as a row and narrow them: rows are all joined the same way.
    fn take_another_row(&self) -> bool {
        self.raw_where.is_none() && (self.combine == Combine::And || self.filters.len() < 2)
    }
}

/// One condition as the bar edits it.
pub struct FilterRow {
    id: u64,
    pub enabled: bool,
    pub column: FilterColumn,
    pub op: FilterOp,
    pub value: TextEdit,
    /// The end of a range.
    upper: TextEdit,
    /// Whether its value was given, if only as empty text. A row that still waits for one
    /// filters nothing.
    given: bool,
    columns: ComboboxState,
    ops: SelectState,
}

impl FilterRow {
    fn blank(id: u64) -> FilterRow {
        FilterRow::of(id, &Filter::any_column_contains(""), true, false)
    }

    fn of(id: u64, filter: &Filter, enabled: bool, given: bool) -> FilterRow {
        let (value, upper) = match &filter.value {
            FilterValue::None => (String::new(), String::new()),
            FilterValue::One(value) => (value.clone(), String::new()),
            FilterValue::Many(values) => (list::listed(values), String::new()),
            FilterValue::Range(low, high) => (low.clone(), high.clone()),
        };
        FilterRow {
            id,
            enabled,
            column: filter.column.clone(),
            op: filter.op,
            value: TextEdit::new(value),
            upper: TextEdit::new(upper),
            given,
            columns: ComboboxState::default(),
            ops: SelectState::default(),
        }
    }

    fn filter(&self) -> Filter {
        let value = match self.op.operands() {
            Operands::None => FilterValue::None,
            Operands::One => FilterValue::one(&self.value.text),
            Operands::Many => FilterValue::Many(list::values(&self.value.text)),
            Operands::Range => FilterValue::range(&self.value.text, &self.upper.text),
        };
        Filter {
            column: self.column.clone(),
            op: self.op,
            value,
        }
    }

    /// Whether there is something to filter by. Empty text is a value to equal, but text to find,
    /// a list and both ends of a range have to hold something.
    fn is_complete(&self) -> bool {
        match self.op {
            FilterOp::IsNull | FilterOp::IsNotNull => true,
            FilterOp::Contains | FilterOp::StartsWith | FilterOp::EndsWith => !self.value.text.is_empty(),
            FilterOp::In | FilterOp::NotIn => !list::values(&self.value.text).is_empty(),
            FilterOp::Between => !self.value.text.is_empty() && !self.upper.text.is_empty(),
            _ => self.given,
        }
    }

    /// ↩ in one of its fields means it as it stands.
    fn enter(&mut self) {
        self.enabled = true;
        self.given = true;
    }

    /// The operators to pick from: those that make sense for the column, and the one in use.
    fn operators(&self, columns: &[QueryColumn], dialect: &dyn Dialect) -> Vec<FilterOp> {
        let mut ops = operators(&self.column, columns, dialect).to_vec();
        if !ops.contains(&self.op) {
            ops.push(self.op);
        }
        ops
    }

    fn set_column(&mut self, column: FilterColumn, columns: &[QueryColumn], dialect: &dyn Dialect) {
        let ops = operators(&column, columns, dialect);
        if !ops.contains(&self.op) {
            self.op = ops.first().copied().unwrap_or(FilterOp::Equal);
        }
        self.column = column;
    }

    fn value_key(&self) -> String {
        format!("filter-{}/value", self.id)
    }

    fn column_key(&self) -> String {
        format!("filter-{}/column", self.id)
    }

    /// What the keyboard goes to when the row takes focus: its value, or its column when its
    /// operator takes none.
    fn focus_key(&self) -> String {
        match self.op.operands() {
            Operands::None => format!("{}-value-trigger", self.column_key()),
            _ => self.value_key(),
        }
    }
}

fn operators(column: &FilterColumn, columns: &[QueryColumn], dialect: &dyn Dialect) -> &'static [FilterOp] {
    match column {
        FilterColumn::Any => &[FilterOp::Contains],
        FilterColumn::Named(name) => columns
            .iter()
            .find(|column| column.name == *name)
            .map_or(&[], |column| column.operators(dialect)),
    }
}

/// The bar as the user left it, whether or not it was applied.
#[derive(Default)]
pub struct FilterBar {
    pub open: bool,
    pub mode: Mode,
    pub rows: Vec<FilterRow>,
    pub combine: Combine,
    pub sql: TextEdit,
    /// Why a filter asked for from a cell was not added, until something else is applied.
    pub refused: Option<String>,
    next_row: u64,
}

impl FilterBar {
    /// Whether one of its pickers is open over the window.
    pub fn has_open_picker(&self) -> bool {
        self.open && self.rows.iter().any(|row| row.columns.is_open() || row.ops.is_open())
    }

    fn is_composing(&self) -> bool {
        self.sql.is_composing()
            || self
                .rows
                .iter()
                .any(|row| row.value.is_composing() || row.upper.is_composing())
    }

    /// Whether it holds anything to clear.
    fn says_something(&self) -> bool {
        self.rows.len() > 1
            || self.rows.iter().any(|row| row.given || row.column != FilterColumn::Any)
            || !self.sql.text.is_empty()
    }

    /// The number of the first ticked row that waits for a value, counted from 1, unless it is the one
    /// blank row the bar opens with.
    pub fn waiting(&self) -> Option<usize> {
        let blank = matches!(self.rows.as_slice(), [row] if row.column == FilterColumn::Any);
        if blank || self.mode == Mode::Sql {
            return None;
        }
        let at = self.rows.iter().position(|row| row.enabled && !row.is_complete())?;
        Some(at + 1)
    }

    /// What it filters by once applied: its ticked rows that are filled in, or its SQL.
    pub fn conditions(&self) -> Conditions {
        match self.mode {
            Mode::Rows => {
                let used = self.rows.iter().filter(|row| row.enabled && row.is_complete());
                let filters: Vec<Filter> = used.map(FilterRow::filter).collect();
                Conditions {
                    combine: if filters.is_empty() { Combine::And } else { self.combine },
                    filters,
                    raw_where: None,
                }
            }
            Mode::Sql => Conditions {
                raw_where: Some(self.sql.text.clone()).filter(|sql| !sql.trim().is_empty()),
                ..Conditions::default()
            },
        }
    }

    #[cfg(test)]
    pub fn open_a_picker(&mut self) {
        if let Some(row) = self.rows.first_mut() {
            row.ops.open();
        }
    }

    pub fn row_mut(&mut self, id: u64) -> Option<&mut FilterRow> {
        self.rows.iter_mut().find(|row| row.id == id)
    }

    fn next_id(&mut self) -> u64 {
        self.next_row += 1;
        self.next_row
    }

    /// Adds a blank row under the row `after`, or under them all, and says what takes focus.
    pub fn add(&mut self, after: Option<u64>) -> String {
        let row = FilterRow::blank(self.next_id());
        let key = row.focus_key();
        let at = after
            .and_then(|id| self.rows.iter().position(|row| row.id == id))
            .map_or(self.rows.len(), |at| at + 1);
        self.rows.insert(at, row);
        key
    }

    /// Takes the row `id` away, leaving a blank one in place of the last, and says what takes
    /// focus. A row on its own joins nothing, so an OR is not kept for the next one to be added.
    pub fn remove(&mut self, id: u64) -> String {
        let at = self.rows.iter().position(|row| row.id == id);
        if let Some(at) = at {
            self.rows.remove(at);
        }
        if self.rows.len() < 2 {
            self.combine = Combine::And;
        }
        let near = at.unwrap_or_default().min(self.rows.len().saturating_sub(1));
        match self.rows.get(near) {
            Some(row) => row.focus_key(),
            None => self.add(None),
        }
    }

    /// Says `filters`, joined by AND, and nothing else: rows that say one of them are ticked, the others
    /// are not, and those that wait for a value make place.
    fn say(&mut self, mut filters: Vec<Filter>) {
        self.mode = Mode::Rows;
        self.combine = Combine::And;
        self.rows.retain(FilterRow::is_complete);
        for row in &mut self.rows {
            let said = row.filter();
            let at = filters.iter().position(|filter| *filter == said);
            row.enabled = at.is_some();
            if let Some(at) = at {
                filters.remove(at);
            }
        }
        for filter in filters {
            let id = self.next_id();
            self.rows.push(FilterRow::of(id, &filter, true, true));
        }
    }

    fn focus_key(&mut self) -> String {
        match self.mode {
            Mode::Sql => SQL.to_owned(),
            Mode::Rows => match self.rows.first() {
                Some(row) => row.focus_key(),
                None => self.add(None),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeptRow {
    filter: Filter,
    enabled: bool,
    given: bool,
}

/// A table's filter while no tab shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    applied: Conditions,
    open: bool,
    mode: Mode,
    rows: Vec<KeptRow>,
    combine: Combine,
    sql: String,
    /// Whether the bar said something that was not applied.
    is_changed: bool,
}

impl Kept {
    /// Whether it holds a draft that a tab filtered by `applied` started from, and so may replace.
    pub fn is_draft_over(&self, applied: &Conditions) -> bool {
        self.is_changed && self.applied == *applied
    }

    /// A filter by `applied` alone, with the bar open to show it.
    pub fn applying(applied: Conditions) -> Kept {
        Kept {
            open: !applied.is_empty(),
            mode: if applied.raw_where.is_some() {
                Mode::Sql
            } else {
                Mode::Rows
            },
            rows: applied
                .filters
                .iter()
                .map(|filter| KeptRow {
                    filter: filter.clone(),
                    enabled: true,
                    given: true,
                })
                .collect(),
            combine: applied.combine,
            sql: applied.raw_where.clone().unwrap_or_default(),
            is_changed: false,
            applied,
        }
    }
}

impl TableTab {
    /// What the pages are filtered by.
    pub fn conditions(&self) -> Conditions {
        Conditions {
            filters: self.query.filters.clone(),
            combine: self.query.combine,
            raw_where: self.query.raw_where.clone(),
        }
    }

    pub fn is_filtered(&self) -> bool {
        self.active_filters() > 0
    }

    /// How many conditions the pages are filtered by.
    pub fn active_filters(&self) -> usize {
        self.query.filters.len() + usize::from(self.query.raw_where.is_some())
    }

    /// Whether the bar says something else than what is applied.
    pub fn filter_is_changed(&self) -> bool {
        self.filter.conditions() != self.conditions()
    }

    /// What went wrong loading, when the open bar is where to put it right.
    pub fn filter_error(&self) -> Option<&str> {
        self.error()
            .filter(|_| self.filter.open && self.is_filtered() && !self.is_sorting && !self.grid.is_empty())
    }

    /// Makes the row `id` one on the column at `index`, or on any column.
    fn choose_filter_column(&mut self, id: u64, index: Option<usize>) {
        let column = match index.and_then(|index| self.query.columns.get(index)) {
            Some(column) => FilterColumn::Named(column.name.clone()),
            None => FilterColumn::Any,
        };
        if let Some(row) = self.filter.row_mut(id) {
            row.set_column(column, &self.query.columns, self.dialect);
        }
    }

    /// Opens the bar and says what takes focus.
    pub fn show_filter(&mut self) -> String {
        self.filter.open = true;
        self.filter.focus_key()
    }

    /// Closes the bar and keeps its filters. An error that showed under it covers the rows from then on.
    pub fn hide_filter(&mut self) {
        self.filter.open = false;
        self.leave_covered_page();
    }

    /// Reads the first page again by what the bar says.
    pub fn apply_filter(&mut self, tab: TabId) -> Vec<TabJob> {
        let conditions = self.filter.conditions();
        self.filter_by(tab, conditions)
    }

    /// [`TableTab::apply_filter`] with every row ticked, when the bar shows them.
    pub fn apply_every_filter(&mut self, tab: TabId) -> Vec<TabJob> {
        if self.filter.mode == Mode::Rows {
            for row in &mut self.filter.rows {
                row.enabled = true;
            }
        }
        self.apply_filter(tab)
    }

    /// Forgets every condition, applied or not, and shows all rows again.
    pub fn clear_filter(&mut self, tab: TabId) -> Vec<TabJob> {
        self.filter.rows.clear();
        self.filter.add(None);
        self.filter.sql = TextEdit::default();
        self.filter.combine = Combine::And;
        self.filter.refused = None;
        if self.is_filtered() {
            self.apply_filter(tab)
        } else {
            Vec::new()
        }
    }

    /// Shows, of the rows that pass now, the ones `filter` holds for, with the bar open to say so. What
    /// is applied stays: conditions that rows cannot narrow become SQL that does, unless that would take
    /// the place of SQL that was typed and not applied.
    pub fn include_filter(&mut self, tab: TabId, filter: &Filter) -> Vec<TabJob> {
        self.filter.open = true;
        let applied = self.conditions();
        let narrowed = if applied.take_another_row() {
            let mut filters = applied.filters;
            if !filters.contains(filter) {
                filters.push(filter.clone());
            }
            let wanted = TableQuery {
                filters: filters.clone(),
                ..self.query.clone()
            };
            wanted.count_sql(self.dialect).map(|_| {
                self.filter.say(filters);
                self.filter.conditions()
            })
        } else if self.has_sql_draft() {
            self.filter.mode = Mode::Sql;
            self.filter.refused = Some(SQL_DRAFT.to_owned());
            return Vec::new();
        } else {
            self.query.narrowed(filter, self.dialect).map(|sql| {
                self.filter.mode = Mode::Sql;
                self.filter.sql = TextEdit::new(sql.clone());
                Conditions {
                    raw_where: Some(sql),
                    ..Conditions::default()
                }
            })
        };
        match narrowed {
            Ok(conditions) => self.filter_by(tab, conditions),
            Err(err) => {
                self.filter.refused = Some(err.to_string());
                Vec::new()
            }
        }
    }

    /// Whether the editor holds SQL that is not applied.
    fn has_sql_draft(&self) -> bool {
        let sql = &self.filter.sql.text;
        !sql.trim().is_empty() && self.query.raw_where.as_ref() != Some(sql)
    }

    fn filter_by(&mut self, tab: TabId, conditions: Conditions) -> Vec<TabJob> {
        self.preview = false;
        self.filter.refused = None;
        self.set_conditions(conditions);
        self.stop_count();
        self.counted = None;
        self.count_error = None;
        self.paging.count = self.count_before_reading();
        self.start_over(tab)
    }

    fn set_conditions(&mut self, conditions: Conditions) {
        self.query.filters = conditions.filters;
        self.query.combine = conditions.combine;
        self.query.raw_where = conditions.raw_where;
    }

    /// How many rows there are to page through, as far as the server's statistics tell: they
    /// say nothing of how many pass a filter.
    pub(super) fn count_before_reading(&self) -> RowCount {
        self.structure
            .as_ref()
            .and_then(|structure| structure.estimated_rows)
            .filter(|_| !self.is_filtered())
            .map_or(RowCount::Unknown, RowCount::Estimate)
    }

    /// Whether to count the rows that pass the filter without being asked: the whole table is
    /// small, and no count failed yet.
    pub(super) fn wants_filtered_count(&self) -> bool {
        let rows = self.structure.as_ref().and_then(|structure| structure.estimated_rows);
        self.is_filtered()
            && self.paging.count == RowCount::Unknown
            && self.count_error.is_none()
            && rows.is_some_and(|rows| rows <= CHEAP_COUNT)
    }

    /// The filter to give the table back when it is opened again.
    pub fn kept_filter(&self) -> Kept {
        let bar = &self.filter;
        let rows = bar.rows.iter().map(|row| KeptRow {
            filter: row.filter(),
            enabled: row.enabled,
            given: row.given,
        });
        Kept {
            applied: self.conditions(),
            open: bar.open,
            mode: bar.mode,
            rows: rows.collect(),
            combine: bar.combine,
            sql: bar.sql.text.clone(),
            is_changed: self.filter_is_changed(),
        }
    }

    /// Takes a filter back, for a tab that has not been opened yet.
    pub fn restore_filter(&mut self, kept: Kept) {
        self.set_conditions(kept.applied);
        self.filter = FilterBar {
            open: kept.open,
            mode: kept.mode,
            combine: kept.combine,
            sql: TextEdit::new(kept.sql),
            ..FilterBar::default()
        };
        for row in kept.rows {
            let id = self.filter.next_id();
            self.filter
                .rows
                .push(FilterRow::of(id, &row.filter, row.enabled, row.given));
        }
    }
}
