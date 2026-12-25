//! What the pages of a table tab are sorted by: the user picks columns on the headers, the server
//! sorts, and the order that keeps pages stable breaks the ties that are left.

use quary_core::grid::SortDir;
use quary_core::query::Sort;
use rune::Tx;

use crate::commands::Command;
use crate::grid;
use crate::session::TabJob;
use crate::state::AppState;
use crate::ui::cells::Sorted;
use crate::workspace::TabId;

use super::commands::on_rows;
use super::{GRID, TableTab, edit};

pub const ASCENDING: &str = "table.sort_ascending";
pub const DESCENDING: &str = "table.sort_descending";
pub const CLEAR: &str = "table.clear_sort";

/// The commands that sort, for the context menu of a header.
pub const HEADER: [&str; 3] = [ASCENDING, DESCENDING, CLEAR];

const fn command(
    id: &'static str,
    title: &'static str,
    enabled: fn(&AppState) -> bool,
    run: fn(&mut AppState, &mut Tx),
) -> Command {
    Command {
        id,
        title,
        category: "Table",
        default_keys: "",
        enabled,
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    command(ASCENDING, "Sort Ascending", can_sort, |s, tx| {
        sort_by(s, SortDir::Ascending, tx);
    }),
    command(DESCENDING, "Sort Descending", can_sort, |s, tx| {
        sort_by(s, SortDir::Descending, tx);
    }),
    command(
        CLEAR,
        "Clear Sort",
        |s| on_rows(s).is_some_and(|table| !table.sort.is_empty()),
        |s, tx| {
            if keeps_editor(s, tx) {
                return;
            }
            act(s, TableTab::clear_sort);
            to_top(tx);
        },
    ),
];

fn act(s: &mut AppState, act: impl FnOnce(&mut TableTab, TabId) -> Vec<TabJob>) {
    if let Some(w) = s.current_mut() {
        w.active_table_do(act);
    }
}

/// The column the commands sort by: the one the menu was asked for on, else the active cell's.
fn target(table: &TableTab) -> Option<&str> {
    let column = table.ui.target_column(table.grid.size())?;
    let name = &table.grid.shown_columns().get(column)?.name;
    table.can_sort(name).then_some(name.as_str())
}

fn can_sort(s: &AppState) -> bool {
    on_rows(s).and_then(target).is_some()
}

/// Whether the editor stays open with a text its column refuses, which another order would drop. A
/// message in place of the rows has no editor to ask.
fn keeps_editor(s: &mut AppState, tx: &mut Tx) -> bool {
    on_rows(s).is_some_and(TableTab::shows_rows)
        && grid::active(s).is_some_and(|at| edit::says_it_stays_open(s, at, tx))
}

/// Scrolls to the first row, which is another one in another order.
pub(super) fn to_top(tx: &mut Tx) {
    tx.scroll_to_y(grid::viewport(GRID), 0.0);
}

fn sort_by(s: &mut AppState, dir: SortDir, tx: &mut Tx) {
    let Some(column) = on_rows(s).and_then(target).map(str::to_owned) else {
        return;
    };
    if keeps_editor(s, tx) {
        return;
    }
    act(s, |table, tab| table.sort_by(tab, vec![Sort::new(&column, dir)]));
    to_top(tx);
}

impl TableTab {
    /// Whether the server can sort by the column `name`.
    pub fn can_sort(&self, name: &str) -> bool {
        self.structure
            .as_ref()
            .and_then(|table| table.column(name))
            .is_some_and(|column| column.orderable)
    }

    /// How the header of the column `name` says it is sorted: its place counts when there are more.
    pub fn sorted(&self, name: &str) -> Option<Sorted> {
        let at = self.sort.iter().position(|sort| sort.column == name)?;
        Some(Sorted {
            dir: self.sort[at].dir,
            place: (self.sort.len() > 1).then_some(at + 1),
        })
    }

    /// A click on the header of the column `name`: it goes from ascending to descending to not
    /// sorted. The other columns stop sorting, unless the click is to add this one to them.
    pub fn click_header(&mut self, tab: TabId, name: &str, add: bool) -> Vec<TabJob> {
        if !self.can_sort(name) {
            return Vec::new();
        }
        let at = self.sort.iter().position(|sort| sort.column == name);
        let next = match at.map(|at| self.sort[at].dir) {
            None => Some(SortDir::Ascending),
            Some(SortDir::Ascending) => Some(SortDir::Descending),
            Some(SortDir::Descending) => None,
        };
        let next = next.map(|dir| Sort::new(name, dir));
        let mut sort = if add { self.sort.clone() } else { Vec::new() };
        match (at.filter(|_| add), next) {
            (Some(at), Some(next)) => sort[at] = next,
            (Some(at), None) => {
                sort.remove(at);
            }
            (None, next) => sort.extend(next),
        }
        self.sort_by(tab, sort)
    }

    pub fn clear_sort(&mut self, tab: TabId) -> Vec<TabJob> {
        self.sort_by(tab, Vec::new())
    }

    /// Reads the first page again in the order `sort`, and keeps a preview tab open since it is in
    /// use. How many rows there are does not change, so a count goes on.
    fn sort_by(&mut self, tab: TabId, sort: Vec<Sort>) -> Vec<TabJob> {
        if sort == self.sort {
            return Vec::new();
        }
        self.preview = false;
        self.is_sorting = !sort.is_empty();
        self.sort = sort;
        self.start_over(tab)
    }
}

#[cfg(test)]
mod tests {
    use quary_core::selection::{CellAt, Selection};

    use quary_core::driver::Event;
    use quary_core::error::DbError;
    use quary_core::query::Filter;
    use rune::{Mods, PhysicalInput, Runtime};

    use super::*;
    use crate::session::RunUpdate;
    use crate::table_tab::tests::{TAB, draw, job_of, page, showing, sql_of, structure, window};
    use crate::workspace::Workspace;

    fn order(t: &TableTab) -> String {
        let sql = t.page_sql(0).expect("the page can be written");
        let (_, order) = sql.split_once("ORDER BY ").expect("pages are ordered");
        order.lines().next().unwrap_or_default().to_owned()
    }

    fn shown(s: &AppState) -> &TableTab {
        s.current()
            .and_then(Workspace::active_table)
            .expect("a table tab is active")
    }

    #[test]
    fn a_header_goes_from_ascending_to_descending_to_the_order_of_the_key() {
        let mut t = showing();
        for expected in ["\"total\" ASC, \"id\" ASC", "\"total\" DESC, \"id\" ASC", "\"id\" ASC"] {
            let jobs = t.click_header(TAB, "total", false);
            assert!(sql_of(&jobs).contains(expected));
            assert_eq!(order(&t), expected);
        }
    }

    #[test]
    fn sorting_reads_the_first_page_and_paging_keeps_the_order() {
        let mut t = showing();
        t.preview = true;
        let job = job_of(&t.go(TAB, 3));
        page(&mut t, job, &["7", "8"]);
        let jobs = t.click_header(TAB, "total", false);
        assert!(sql_of(&jobs).ends_with("LIMIT 2"));
        assert!(!t.preview, "a sorted preview tab is in use");
        page(&mut t, job_of(&jobs), &["1", "2"]);
        let sql = sql_of(&t.next(TAB)).to_owned();
        assert!(
            sql.ends_with("ORDER BY \"total\" ASC, \"id\" ASC\nLIMIT 2 OFFSET 2"),
            "{sql}"
        );
    }

    #[test]
    fn adding_a_column_sorts_the_ties_of_the_ones_before() {
        let mut t = showing();
        t.click_header(TAB, "total", false);
        assert_eq!(t.sorted("total").and_then(|sorted| sorted.place), None);
        t.click_header(TAB, "id", true);
        t.click_header(TAB, "total", true);
        assert_eq!(order(&t), "\"total\" DESC, \"id\" ASC");
        let place = |t: &TableTab, name: &str| t.sorted(name).and_then(|sorted| sorted.place);
        assert_eq!((place(&t, "total"), place(&t, "id")), (Some(1), Some(2)));
        t.click_header(TAB, "total", true);
        assert_eq!(t.sort, [Sort::new("id", SortDir::Ascending)]);
        t.click_header(TAB, "total", true);
        t.click_header(TAB, "id", false);
        assert_eq!(
            t.sort,
            [Sort::new("id", SortDir::Descending)],
            "a plain click sorts by it alone"
        );
    }

    #[test]
    fn a_sort_whose_page_did_not_arrive_has_no_next_page() {
        let mut t = showing();
        t.click_header(TAB, "total", false);
        t.stop_loading();
        assert!(!t.can_go_next(), "the rows shown are in another order");
        assert_eq!(order(&t), "\"total\" ASC, \"id\" ASC");
        assert!(sql_of(&t.refresh(TAB)).ends_with("LIMIT 2"));
    }

    #[test]
    fn a_column_the_server_cannot_sort_is_left_alone() {
        let mut t = showing();
        let mut table = structure();
        table.columns[1].orderable = false;
        t.structure = Some(table);
        assert!(t.click_header(TAB, "total", false).is_empty());
        assert!(t.click_header(TAB, "nothing", false).is_empty());
        assert!(t.sort.is_empty());
    }

    #[test]
    fn a_filter_and_a_sort_go_together_and_clearing_one_keeps_the_other() {
        let mut t = showing();
        t.click_header(TAB, "total", false);
        let filter = Filter::holding("total", Some("5"));
        let sql = sql_of(&t.include_filter(TAB, &filter)).to_owned();
        assert!(
            sql.contains("WHERE \"total\" = 5\nORDER BY \"total\" ASC, \"id\" ASC"),
            "{sql}"
        );
        assert!(sql_of(&t.clear_sort(TAB)).contains("WHERE \"total\" = 5\nORDER BY \"id\" ASC"));
        assert!(t.clear_sort(TAB).is_empty(), "there is no sort left");
    }

    #[test]
    fn a_sort_that_did_not_arrive_is_not_blamed_on_the_filter() {
        for stopped in [true, false] {
            let mut t = showing();
            let job = job_of(&t.include_filter(TAB, &Filter::holding("total", Some("5"))));
            page(&mut t, job, &["1", "2"]);
            let mut jobs = t.click_header(TAB, "total", false);
            for _ in 0..2 {
                if stopped {
                    t.stop_loading();
                } else {
                    let refused = RunUpdate::Event(Event::Failed(DbError::new("statement timeout")));
                    t.apply(TAB, job_of(&jobs), refused);
                }
                assert!(t.filter.open && t.error().is_some());
                assert!(t.filter_error().is_none() && !t.shows_rows());
                jobs = t.retry(TAB);
            }
            jobs = t.clear_sort(TAB);
            page(&mut t, job_of(&jobs), &["1", "2"]);
            assert!(t.shows_rows());
            let job = job_of(&t.include_filter(TAB, &Filter::holding("id", Some("5"))));
            t.apply(TAB, job, RunUpdate::Ended(Err(DbError::new("no such column"))));
            assert!(t.filter_error().is_some(), "the next filter answers for itself");
        }
    }

    fn is_drawn(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key))
    }

    #[test]
    fn a_sort_that_failed_offers_to_clear_it_beside_the_filter() {
        let mut rt = window();
        rt.update(|s, _| {
            let t = s.current_mut().and_then(Workspace::active_table_mut);
            let t = t.expect("a table tab is active");
            let job = job_of(&t.include_filter(TAB, &Filter::holding("quantity", Some("5"))));
            page(t, job, &["1", "2"]);
            let job = job_of(&t.click_header(TAB, "order_id", false));
            t.apply(TAB, job, RunUpdate::Ended(Err(DbError::new("statement timeout"))));
        });
        draw(&mut rt);
        assert!(is_drawn(&rt, "table-error") && is_drawn(&rt, CLEAR));
        assert!(is_drawn(&rt, crate::table_tab::filter::BAR) && !is_drawn(&rt, "filter-error"));
    }

    #[test]
    fn the_commands_sort_by_the_active_cell_s_column() {
        let mut rt = window();
        let s = &mut rt.state;
        assert!(!crate::commands::is_enabled(s, ASCENDING) && !crate::commands::is_enabled(s, CLEAR));
        if let Some(t) = s.current_mut().and_then(Workspace::active_table_mut) {
            t.ui.select(Selection::cell(CellAt::new(0, 1)));
        }
        assert!(crate::commands::invoke(s, DESCENDING, &mut Tx::default()));
        assert_eq!(shown(s).sort, [Sort::new("order_id", SortDir::Descending)]);
        assert!(crate::commands::invoke(s, CLEAR, &mut Tx::default()));
        assert!(shown(s).sort.is_empty());
    }

    #[test]
    fn a_click_on_a_header_sorts_and_the_header_says_so() {
        let mut rt = window();
        for (name, dir) in [
            ("order_id", Some(SortDir::Ascending)),
            ("order_id, sorted ascending", Some(SortDir::Descending)),
            ("order_id, sorted descending", None),
        ] {
            rt.click_by_role("columnheader", name);
            draw(&mut rt);
            let sorted = shown(&rt.state).sorted("order_id");
            assert_eq!(sorted.map(|sorted| sorted.dir), dir, "after a click on {name}");
            let says = shown(&rt.state).notice().is_some();
            assert_eq!(says, dir.is_some(), "the demo says that it does not sort");
        }
        assert_eq!(shown(&rt.state).table.sort(), None, "the kit draws no arrow of its own");
    }

    /// The middle of the header named `name`.
    fn header(rt: &Runtime<AppState>, name: &str) -> (f32, f32) {
        let found = rt.find_all_by_role("columnheader", name);
        let [x, y, w, h] = found.first().unwrap_or_else(|| panic!("{name} has no header")).rect;
        (x + w / 2.0, y + h / 2.0)
    }

    /// Clicks the header named `name` with `mods` held.
    fn click(rt: &mut Runtime<AppState>, name: &str, mods: Mods) {
        let (x, y) = header(rt, name);
        rt.physical_input(PhysicalInput::Modifiers(mods));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        draw(rt);
        rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
        draw(rt);
    }

    const SHIFT: Mods = Mods {
        shift: true,
        ..Mods::NONE
    };

    #[test]
    fn a_shift_click_on_a_second_header_sorts_by_both() {
        let mut rt = window();
        click(&mut rt, "order_id", Mods::NONE);
        click(&mut rt, "sku", SHIFT);
        let by = |name| Sort::new(name, SortDir::Ascending);
        assert_eq!(shown(&rt.state).sort, [by("order_id"), by("sku")]);
        click(&mut rt, "product", Mods::NONE);
        assert_eq!(shown(&rt.state).sort, [by("product")]);
    }

    #[test]
    fn a_click_on_a_header_gives_the_grid_the_keyboard_and_shows_the_first_row() {
        let mut rt = window();
        rt.update(|s, tx| {
            crate::commands::press(s, crate::table_tab::FILTER, tx);
            tx.scroll_to_y(grid::viewport(GRID), 5_000.0);
        });
        draw(&mut rt);
        let has_keyboard = |rt: &Runtime<AppState>| rt.elements().iter().any(|e| e.focused && e.path.contains(GRID));
        let first_row = |rt: &Runtime<AppState>| {
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("0") && e.path.contains(GRID))
        };
        assert!(!has_keyboard(&rt) && !first_row(&rt));
        click(&mut rt, "order_id", Mods::NONE);
        assert!(has_keyboard(&rt) && first_row(&rt));
    }

    #[test]
    fn the_menu_of_a_header_sorts_by_its_column_and_not_the_active_cell_s() {
        let mut rt = window();
        rt.update(|s, _| {
            if let Some(t) = s.current_mut().and_then(Workspace::active_table_mut) {
                t.ui.select(Selection::cell(CellAt::new(0, 0)));
            }
        });
        draw(&mut rt);
        let (x, y) = header(&rt, "order_id");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        draw(&mut rt);
        rt.click(&format!("grid-menu/{DESCENDING}"));
        draw(&mut rt);
        assert_eq!(shown(&rt.state).sort, [Sort::new("order_id", SortDir::Descending)]);
    }
}
