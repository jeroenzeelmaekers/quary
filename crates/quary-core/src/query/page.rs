//! How a table tab pages through a table: the order that keeps its pages stable, where the page
//! it shows starts, and what it knows of the number of rows.
//!
//! # The stable order
//!
//! `LIMIT`/`OFFSET` pages only hold together when every row has one place in the order: the
//! server's sort is not stable, so rows that tie can come back in another order on every page,
//! and a page then repeats a row of another and skips one. [`stable_order`] takes the columns
//! that address a row ([`TableStructure::row_key`]: the primary key, else a unique key over
//! `NOT NULL` columns), followed by the row locator below when inheriting tables can repeat a key.
//! A relation with neither is ordered by every column the server can sort
//! ([`ColumnInfo::orderable`](crate::schema::ColumnInfo::orderable)), in table order, and then:
//!
//! - by the dialect's row locator where it has one ([`Dialect::row_locator`]: Postgres's
//!   `tableoid, ctid` for tables and materialized views). That makes the order total within one
//!   snapshot; a row updated between two pages gets a new place and can still move. A table with
//!   a foreign partition or inheriting table gets none, since a foreign table's row places are
//!   the remote server's and need not be unique, and its order is never total.
//!   A place that stays with its row ([`RowLocator::stays`]: SQLite's `rowid`) is the whole order,
//!   without the columns: it needs no sort, which a large table would wait for on every page.
//! - else, when every column is sorted, by nothing more: rows that tie then hold the same value
//!   in every column, so a page may show one where its twin belongs and no one can tell.
//! - else (a view with a column the server cannot sort) no order is total, and
//!   [`StableOrder::total`] is false so the tab can say that pages may repeat or skip rows.

use crate::dialect::{Dialect, RowLocator};
use crate::grid::{SortDir, thousands};
use crate::object::ObjectKind;
use crate::schema::TableStructure;

use super::{QueryColumn, Sort};

/// How many rows a page holds unless the settings say otherwise.
pub const PAGE_SIZE: u64 = 1_000;

/// The page sizes the bottom bar offers.
pub const PAGE_SIZES: [u64; 5] = [100, 500, 1_000, 5_000, 10_000];

/// A table whose estimate is at most this many rows is counted exactly as soon as it opens.
pub const CHEAP_COUNT: u64 = 50_000;

/// The order a table tab pages in, as the [module](self) describes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StableOrder {
    pub sort: Vec<Sort>,
    /// The kind to ask the dialect's row locator for, as [`TableQuery::tiebreak`](super::TableQuery::tiebreak).
    pub tiebreak: Option<ObjectKind>,
    /// Whether every row has one place, so pages neither repeat nor skip rows.
    pub total: bool,
}

/// The order that gives every row of a relation of `kind` one place, as far as `dialect`
/// allows; see the [module](self).
pub fn stable_order(structure: &TableStructure, kind: ObjectKind, dialect: &dyn Dialect) -> StableOrder {
    let locator = row_locator(structure, kind, dialect);
    let located = locator.is_some();
    if let Some(key) = structure.row_key() {
        let repeats = structure.has_inheriting_tables;
        return StableOrder {
            sort: key.iter().map(|name| Sort::new(name, SortDir::Ascending)).collect(),
            tiebreak: (repeats && located).then_some(kind),
            total: !repeats || located,
        };
    }
    if locator.is_some_and(|locator| locator.stays) {
        return StableOrder {
            sort: Vec::new(),
            tiebreak: Some(kind),
            total: true,
        };
    }
    let sort = structure
        .columns
        .iter()
        .filter(|column| column.orderable)
        .map(|column| Sort::new(&column.name, SortDir::Ascending))
        .collect();
    if located {
        return StableOrder {
            sort,
            tiebreak: Some(kind),
            total: true,
        };
    }
    StableOrder {
        sort,
        tiebreak: None,
        total: !structure.has_foreign_parts && structure.columns.iter().all(|column| column.orderable),
    }
}

/// The dialect's row locator for a relation of `kind`, `None` when it does not reach all the rows or when
/// some of them live on another server, whose row places need not be unique.
pub(super) fn row_locator(structure: &TableStructure, kind: ObjectKind, dialect: &dyn Dialect) -> Option<RowLocator> {
    dialect
        .row_locator(kind)
        .filter(|_| !structure.has_foreign_parts && !structure.has_no_locator)
}

/// The table's columns as a [`TableQuery`](super::TableQuery) selects them, in table order.
pub fn query_columns(structure: &TableStructure) -> Vec<QueryColumn> {
    structure
        .columns
        .iter()
        .map(|column| QueryColumn::new(&column.name, &column.type_name, column.type_class))
        .collect()
}

/// The user's sort first, then the stable order's columns it leaves out, so ties still page.
pub fn with_stable_order(chosen: &[Sort], stable: &[Sort]) -> Vec<Sort> {
    let named = |column: &str| chosen.iter().any(|sort| sort.column == column);
    chosen
        .iter()
        .cloned()
        .chain(stable.iter().filter(|sort| !named(&sort.column)).cloned())
        .collect()
}

/// What is known of how many rows a table holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowCount {
    #[default]
    Unknown,
    /// The server's statistics, which may be stale.
    Estimate(u64),
    Exact(u64),
}

/// Which page of a table a tab shows, and how many rows it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paging {
    /// Rows per page, at least 1.
    pub size: u64,
    /// The page shown, counted from 0.
    pub page: u64,
    /// The rows the page shown holds.
    pub shown: u64,
    pub count: RowCount,
}

impl Default for Paging {
    fn default() -> Paging {
        Paging::new(PAGE_SIZE)
    }
}

impl Paging {
    pub fn new(size: u64) -> Paging {
        Paging {
            size: size.max(1),
            page: 0,
            shown: 0,
            count: RowCount::Unknown,
        }
    }

    /// The rows before page `page`.
    pub fn offset_of(&self, page: u64) -> u64 {
        page.saturating_mul(self.size)
    }

    /// The rows before the page shown.
    pub fn offset(&self) -> u64 {
        self.offset_of(self.page)
    }

    pub fn has_previous(&self) -> bool {
        self.page > 0
    }

    /// Whether a page follows the one shown: by the exact count when there is one, else by
    /// whether the page shown is full.
    pub fn has_next(&self) -> bool {
        match self.count {
            RowCount::Exact(total) => self.offset().saturating_add(self.shown) < total,
            RowCount::Unknown | RowCount::Estimate(_) => self.shown >= self.size,
        }
    }

    /// The page holding row `offset`, counted from 0, once the page size changes to `size`.
    pub fn resized(&self, size: u64) -> Paging {
        let size = size.max(1);
        Paging {
            size,
            page: self.offset() / size,
            ..*self
        }
    }

    /// Takes what page `page` held once it arrived. A page that is not full ends the table, so
    /// it tells the exact count without asking the server.
    pub fn arrived(&mut self, page: u64, shown: u64) {
        self.page = page;
        self.shown = shown;
        if shown < self.size && (shown > 0 || page == 0) {
            self.count = RowCount::Exact(self.offset() + shown);
        }
    }

    /// Whether to ask the server for the exact count without being asked: the estimate says the
    /// table is small.
    pub fn wants_count(&self) -> bool {
        matches!(self.count, RowCount::Estimate(n) if n <= CHEAP_COUNT)
    }

    /// The rows shown and how many there are: `rows 1–1,000 of ~1.2M`, `rows 1–3 of 3`, `no rows`.
    pub fn range_label(&self) -> String {
        let total = match self.count {
            RowCount::Unknown => None,
            RowCount::Estimate(n) => Some(approximate(n)),
            RowCount::Exact(n) => Some(thousands(n)),
        };
        if self.shown == 0 {
            return match (self.count, self.page) {
                (RowCount::Exact(0), _) => "no rows".to_owned(),
                (_, 0) => "no rows".to_owned(),
                _ => format!("no rows past row {}", thousands(self.offset())),
            };
        }
        let first = thousands(self.offset() + 1);
        let last = thousands(self.offset() + self.shown);
        match total {
            Some(total) => format!("rows {first}–{last} of {total}"),
            None => format!("rows {first}–{last}"),
        }
    }
}

/// A row estimate as the bottom bar shows it: `~950`, `~12K`, `~1.2M`.
pub fn approximate(n: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")];
    for (unit, suffix) in UNITS {
        if n >= unit {
            let tenths = (n.saturating_mul(10) + unit / 2) / unit;
            return if tenths >= 100 || tenths.is_multiple_of(10) {
                format!("~{}{suffix}", (tenths + 5) / 10)
            } else {
                format!("~{}.{}{suffix}", tenths / 10, tenths % 10)
            };
        }
    }
    format!("~{n}")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::dialect::{AnsiDialect, LocatorColumn};
    use crate::schema::{ColumnInfo, Key};
    use crate::type_class::TypeClass;

    /// Standard SQL for a server that keeps a table's rows at a `ctid` of a file.
    pub(in crate::query) struct Located;

    const LOCATOR: RowLocator = RowLocator {
        place: &["ctid"],
        columns: &[
            LocatorColumn::system("ctid"),
            LocatorColumn {
                name: "file",
                sql: "file_of(ctid)",
            },
        ],
        stays: false,
    };

    impl Dialect for Located {
        fn quote_ident(&self, name: &str) -> String {
            AnsiDialect.quote_ident(name)
        }
        fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
            AnsiDialect.literal(value, class)
        }
        fn limit_offset(&self, limit: u64, offset: u64) -> String {
            AnsiDialect.limit_offset(limit, offset)
        }
        fn placeholder(&self, position: usize) -> String {
            AnsiDialect.placeholder(position)
        }
        fn as_text(&self, expr: &str, class: TypeClass) -> String {
            AnsiDialect.as_text(expr, class)
        }
        fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
            AnsiDialect.comparable(expr, class, type_name)
        }
        fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
            AnsiDialect.like_ignoring_case(text, pattern)
        }
        fn row_locator(&self, kind: ObjectKind) -> Option<RowLocator> {
            (kind == ObjectKind::Table).then_some(LOCATOR)
        }
    }

    /// Standard SQL for a database whose rows carry a number.
    pub(in crate::query) struct Numbered;

    impl Dialect for Numbered {
        fn quote_ident(&self, name: &str) -> String {
            AnsiDialect.quote_ident(name)
        }
        fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
            AnsiDialect.literal(value, class)
        }
        fn limit_offset(&self, limit: u64, offset: u64) -> String {
            AnsiDialect.limit_offset(limit, offset)
        }
        fn placeholder(&self, position: usize) -> String {
            AnsiDialect.placeholder(position)
        }
        fn as_text(&self, expr: &str, class: TypeClass) -> String {
            AnsiDialect.as_text(expr, class)
        }
        fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
            AnsiDialect.comparable(expr, class, type_name)
        }
        fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
            AnsiDialect.like_ignoring_case(text, pattern)
        }
        fn row_locator(&self, _: ObjectKind) -> Option<RowLocator> {
            Some(RowLocator {
                place: &["rowid"],
                columns: &[LocatorColumn::system("rowid")],
                stays: true,
            })
        }
    }

    pub(in crate::query) fn column(name: &str, class: TypeClass, nullable: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.to_owned(),
            number: None,
            type_name: String::new(),
            type_class: class,
            orderable: class != TypeClass::Other,
            loses_type: false,
            nullable,
            default: None,
            identity: None,
            generated: None,
            comment: None,
            enum_values: Vec::new(),
        }
    }

    pub(in crate::query) fn key(columns: &[&str]) -> Key {
        Key {
            name: "k".to_owned(),
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    fn structure() -> TableStructure {
        TableStructure {
            columns: vec![
                column("tenant", TypeClass::Number, false),
                column("id", TypeClass::Number, false),
                column("email", TypeClass::Text, true),
                column("tags", TypeClass::Array, true),
                column("place", TypeClass::Other, true),
                column("doc", TypeClass::Json, true),
            ],
            ..TableStructure::default()
        }
    }

    fn names(order: &[Sort]) -> Vec<&str> {
        order.iter().map(|s| s.column.as_str()).collect()
    }

    fn order(table: &TableStructure, kind: ObjectKind, dialect: &dyn Dialect) -> StableOrder {
        stable_order(table, kind, dialect)
    }

    #[test]
    fn a_primary_key_orders_the_pages_in_its_column_order() {
        let mut table = structure();
        table.primary_key = Some(key(&["tenant", "id"]));
        table.unique_keys = vec![key(&["email"])];
        let order = order(&table, ObjectKind::Table, &Located);
        assert_eq!(names(&order.sort), ["tenant", "id"]);
        assert!(order.sort.iter().all(|s| s.dir == SortDir::Ascending));
        assert_eq!((order.tiebreak, order.total), (None, true));
    }

    #[test]
    fn a_key_that_inheriting_tables_can_repeat_needs_the_locator_too() {
        let mut table = structure();
        table.primary_key = Some(key(&["id"]));
        table.has_inheriting_tables = true;
        let located = order(&table, ObjectKind::Table, &Located);
        assert_eq!(names(&located.sort), ["id"]);
        assert_eq!((located.tiebreak, located.total), (Some(ObjectKind::Table), true));
        table.has_foreign_parts = true;
        let foreign = order(&table, ObjectKind::Table, &Located);
        assert_eq!((foreign.tiebreak, foreign.total), (None, false));
    }

    #[test]
    fn without_a_primary_key_a_unique_key_over_not_null_columns_orders_them() {
        let mut table = structure();
        table.unique_keys = vec![key(&["email"]), key(&["id"])];
        assert_eq!(names(&order(&table, ObjectKind::View, &AnsiDialect).sort), ["id"]);
    }

    #[test]
    fn without_a_key_every_sortable_column_then_the_row_locator_orders_them() {
        let mut table = structure();
        table.unique_keys = vec![key(&["email"])];
        let located = order(&table, ObjectKind::Table, &Located);
        assert_eq!(names(&located.sort), ["tenant", "id", "email", "tags", "doc"]);
        assert_eq!((located.tiebreak, located.total), (Some(ObjectKind::Table), true));
        let empty = order(&TableStructure::default(), ObjectKind::Table, &Located);
        assert!(empty.sort.is_empty() && empty.total);
        assert_eq!(empty.tiebreak, Some(ObjectKind::Table));
    }

    #[test]
    fn a_place_that_stays_with_its_row_orders_the_pages_alone() {
        let mut table = structure();
        let numbered = order(&table, ObjectKind::Table, &Numbered);
        assert!(numbered.sort.is_empty() && numbered.total);
        assert_eq!(numbered.tiebreak, Some(ObjectKind::Table));
        table.has_no_locator = true;
        let unreached = order(&table, ObjectKind::Table, &Numbered);
        assert_eq!(names(&unreached.sort), ["tenant", "id", "email", "tags", "doc"]);
        assert_eq!((unreached.tiebreak, unreached.total), (None, false));
        table.primary_key = Some(key(&["id"]));
        assert_eq!(names(&order(&table, ObjectKind::Table, &Numbered).sort), ["id"]);
    }

    #[test]
    fn a_table_with_a_foreign_part_has_no_locator_and_no_total_order() {
        let mut table = structure();
        table.has_foreign_parts = true;
        let foreign = order(&table, ObjectKind::Table, &Located);
        assert_eq!(names(&foreign.sort), ["tenant", "id", "email", "tags", "doc"]);
        assert_eq!((foreign.tiebreak, foreign.total), (None, false));
        table.columns.retain(|c| c.orderable);
        assert!(!order(&table, ObjectKind::PartitionedTable, &Located).total);
        table.primary_key = Some(key(&["id"]));
        assert!(order(&table, ObjectKind::Table, &Located).total);
    }

    #[test]
    fn a_keyless_relation_without_a_locator_is_total_only_when_every_column_sorts() {
        let unsortable = order(&structure(), ObjectKind::View, &Located);
        assert_eq!(names(&unsortable.sort), ["tenant", "id", "email", "tags", "doc"]);
        assert_eq!((unsortable.tiebreak, unsortable.total), (None, false));
        let mut sortable = structure();
        sortable.columns.retain(|c| c.orderable);
        assert!(order(&sortable, ObjectKind::Table, &AnsiDialect).total);
        let mut nothing_sorts = structure();
        nothing_sorts.columns.retain(|c| !c.orderable);
        let none = order(&nothing_sorts, ObjectKind::View, &AnsiDialect);
        assert!(none.sort.is_empty() && !none.total);
    }

    #[test]
    fn the_query_selects_every_column_in_table_order() {
        let columns = query_columns(&structure());
        assert_eq!(columns.len(), 6);
        assert_eq!(columns[2], QueryColumn::new("email", "", TypeClass::Text));
    }

    #[test]
    fn a_chosen_sort_comes_first_and_the_key_breaks_its_ties() {
        let stable = vec![Sort::new("id", SortDir::Ascending)];
        let chosen = vec![Sort::new("email", SortDir::Descending)];
        assert_eq!(
            with_stable_order(&chosen, &stable),
            [
                Sort::new("email", SortDir::Descending),
                Sort::new("id", SortDir::Ascending)
            ]
        );
        let by_key = vec![Sort::new("id", SortDir::Descending)];
        assert_eq!(with_stable_order(&by_key, &stable), by_key);
        assert_eq!(with_stable_order(&[], &stable), stable);
    }

    #[test]
    fn pages_move_by_their_size_and_stop_at_the_ends() {
        let mut p = Paging::new(1_000);
        assert_eq!(p.offset(), 0);
        assert!(!p.has_previous() && !p.has_next());
        p.count = RowCount::Estimate(1_200_000);
        p.arrived(0, 1_000);
        assert!(p.has_next() && !p.has_previous());
        p.arrived(2, 1_000);
        assert_eq!(p.offset(), 2_000);
        assert!(p.has_previous() && p.has_next());
        p.arrived(3, 400);
        assert_eq!(p.count, RowCount::Exact(3_400));
        assert!(!p.has_next());
    }

    #[test]
    fn an_exact_count_says_whether_another_page_follows_a_full_one() {
        let mut p = Paging::new(100);
        p.count = RowCount::Exact(200);
        p.arrived(0, 100);
        assert!(p.has_next());
        p.arrived(1, 100);
        assert!(!p.has_next());
        assert_eq!(p.count, RowCount::Exact(200));
    }

    #[test]
    fn an_empty_page_past_the_first_leaves_the_count_alone() {
        let mut p = Paging::new(100);
        p.count = RowCount::Estimate(150);
        p.arrived(3, 0);
        assert_eq!(p.count, RowCount::Estimate(150));
        assert_eq!(p.range_label(), "no rows past row 300");
        p.arrived(0, 0);
        assert_eq!(p.count, RowCount::Exact(0));
        assert_eq!(p.range_label(), "no rows");
    }

    #[test]
    fn resizing_keeps_the_first_row_shown_on_screen() {
        let mut p = Paging::new(1_000);
        p.arrived(4, 1_000);
        let resized = p.resized(500);
        assert_eq!((resized.size, resized.page), (500, 8));
        assert_eq!(p.resized(5_000).page, 0);
        assert_eq!(p.resized(0).size, 1);
    }

    #[test]
    fn only_a_small_estimate_is_counted_without_asking() {
        let mut p = Paging::new(1_000);
        assert!(!p.wants_count());
        p.count = RowCount::Estimate(CHEAP_COUNT);
        assert!(p.wants_count());
        p.count = RowCount::Estimate(CHEAP_COUNT + 1);
        assert!(!p.wants_count());
        p.count = RowCount::Exact(10);
        assert!(!p.wants_count());
    }

    #[test]
    fn the_range_reads_with_the_estimate_or_the_exact_count() {
        let mut p = Paging::new(1_000);
        p.count = RowCount::Estimate(1_234_567);
        p.arrived(0, 1_000);
        assert_eq!(p.range_label(), "rows 1–1,000 of ~1.2M");
        p.count = RowCount::Unknown;
        p.arrived(1, 1_000);
        assert_eq!(p.range_label(), "rows 1,001–2,000");
        p.count = RowCount::Exact(100_000);
        assert_eq!(p.range_label(), "rows 1,001–2,000 of 100,000");
    }

    #[test]
    fn estimates_round_to_one_decimal_below_ten() {
        assert_eq!(approximate(0), "~0");
        assert_eq!(approximate(950), "~950");
        assert_eq!(approximate(1_000), "~1K");
        assert_eq!(approximate(1_249), "~1.2K");
        assert_eq!(approximate(12_400), "~12K");
        assert_eq!(approximate(99_960), "~100K");
        assert_eq!(approximate(1_234_567), "~1.2M");
        assert_eq!(approximate(3_000_000_000), "~3B");
    }
}
