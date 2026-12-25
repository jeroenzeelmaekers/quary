use quary_core::dialect::AnsiDialect;
use quary_core::driver::Finish;
use quary_core::grid::Column;
use quary_core::selection::{CellAt, Selection};
use quary_core::type_class::TypeClass;
use quary_core::widths;
use rune::{Env, Runtime};

use super::*;
use crate::source::Source;
use crate::state::AppState;
use crate::windows;
use crate::workspace::{Tab, Workspace, WorkspaceId};

pub(super) const TAB: TabId = TabId(7);

pub(super) fn demo() -> Workspace {
    let mut w = Workspace::new(WorkspaceId(0), Source::demo(), None);
    w.connect();
    w
}

pub(super) fn table(schema: &str, name: &str) -> ObjectRef {
    ObjectRef::new(Some(schema), name)
}

fn opened(schema: &str, name: &str) -> Workspace {
    let mut w = demo();
    w.open_object(ObjectKind::Table, &table(schema, name));
    w
}

fn active(w: &Workspace) -> &TableTab {
    w.active_table().expect("a table tab is active")
}

fn first_id(w: &Workspace) -> Option<&str> {
    active(w).grid.value(0, 0)
}

fn titles(w: &Workspace) -> Vec<&str> {
    w.tabs.iter().map(|t| t.title.as_str()).collect()
}

pub(super) fn fresh() -> TableTab {
    TableTab::new(ObjectKind::Table, table("public", "orders"), &AnsiDialect, 2)
}

pub(super) fn structure() -> TableStructure {
    let column = |name: &str| quary_core::schema::ColumnInfo {
        name: name.to_owned(),
        type_name: "int4".to_owned(),
        type_class: TypeClass::Number,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: false,
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    };
    TableStructure {
        columns: vec![column("id"), column("total")],
        primary_key: Some(quary_core::schema::Key {
            name: "orders_pkey".into(),
            columns: vec!["id".into()],
        }),
        estimated_rows: Some(1_000_000),
        ..TableStructure::default()
    }
}

pub(super) fn job_of(jobs: &[TabJob]) -> u64 {
    match jobs.first() {
        Some(TabJob::Run(run) | TabJob::Count(run)) => run.job,
        Some(TabJob::Structure(structure)) => structure.job,
        _ => panic!("a job was asked for"),
    }
}

pub(super) fn sql_of(jobs: &[TabJob]) -> &str {
    match jobs.first() {
        Some(TabJob::Run(run)) => &run.sql,
        _ => panic!("a page was asked for"),
    }
}

pub(super) fn page(t: &mut TableTab, job: u64, values: &[&str]) -> Vec<TabJob> {
    let columns = vec![
        Column::new(0, "id", "int4", TypeClass::Number),
        Column::new(1, "total", "int4", TypeClass::Number),
    ];
    t.apply(TAB, job, RunUpdate::Event(Event::Begin(columns)));
    let rows = values.iter().map(|v| Box::from([Some(Box::from(*v)), None])).collect();
    t.apply(TAB, job, RunUpdate::Event(Event::Rows(rows)));
    t.apply(
        TAB,
        job,
        RunUpdate::Event(Event::Finished(Finish::Done(Duration::from_millis(3)))),
    );
    t.apply(TAB, job, RunUpdate::Ended(Ok(())))
}

/// A tab showing its first page of two rows.
pub(super) fn showing() -> TableTab {
    let mut t = fresh();
    let jobs = t.open(TAB);
    let jobs = t.described(TAB, job_of(&jobs), Ok(structure()));
    page(&mut t, job_of(&jobs), &["1", "2"]);
    t
}

#[test]
fn opening_reads_the_structure_then_one_page_ordered_by_the_primary_key() {
    let mut t = fresh();
    let jobs = t.open(TAB);
    assert!(matches!(jobs.as_slice(), [TabJob::Structure(s)] if s.table == table("public", "orders")));
    assert!(t.is_loading() && !t.has_page());
    let jobs = t.described(TAB, job_of(&jobs), Ok(structure()));
    assert_eq!(
        sql_of(&jobs),
        "SELECT \"id\", \"total\"\nFROM \"public\".\"orders\"\nORDER BY \"id\" ASC\nLIMIT 2"
    );
    assert!(matches!(jobs.as_slice(), [TabJob::Run(run)] if run.row_cap == Some(2)));
    assert_eq!(t.paging.count, RowCount::Estimate(1_000_000));
    page(&mut t, job_of(&jobs), &["1", "2"]);
    assert!(!t.is_loading());
    assert_eq!(t.grid.len(), 2);
    assert_eq!(t.took, Some(Duration::from_millis(3)));
    assert_eq!(t.paging.range_label(), "rows 1–2 of ~1M");
}

#[test]
fn the_rows_shown_stay_until_the_next_page_has_all_arrived() {
    let mut t = showing();
    let jobs = t.next(TAB);
    assert!(sql_of(&jobs).ends_with("LIMIT 2 OFFSET 2"));
    assert_eq!(t.loading_page(), Some(1));
    let job = job_of(&jobs);
    t.apply(
        TAB,
        job,
        RunUpdate::Event(Event::Begin(vec![Column::new(0, "id", "int4", TypeClass::Number)])),
    );
    assert_eq!(t.grid.value(0, 0), Some("1"));
    assert_eq!(t.paging.page, 0);
    page(&mut t, job, &["3"]);
    assert_eq!(t.grid.value(0, 0), Some("3"));
    assert_eq!(t.paging.page, 1);
    assert_eq!(t.paging.count, RowCount::Exact(3));
    assert!(!t.can_go_next() && t.can_go_previous());
}

#[test]
fn what_a_replaced_page_or_structure_sends_is_dropped() {
    let mut t = fresh();
    let job = job_of(&t.open(TAB));
    t.retry(TAB);
    assert!(t.described(TAB, job + 100, Ok(structure())).is_empty());
    let jobs = t.described(TAB, job, Ok(structure()));
    let first = job_of(&jobs);
    page(&mut t, first, &["1", "2"]);
    let replaced = job_of(&t.next(TAB));
    let jobs = t.go(TAB, 5);
    let current = job_of(&jobs);
    assert!(matches!(jobs.as_slice(), [TabJob::Run(run)] if !run.stop.is_requested()));
    page(&mut t, replaced, &["9", "9"]);
    assert_eq!(t.grid.value(0, 0), Some("1"));
    page(&mut t, current, &["11", "12"]);
    assert_eq!((t.paging.page, t.grid.value(0, 0)), (5, Some("11")));
}

#[test]
fn a_refresh_finds_the_selected_row_by_a_unique_key_when_there_is_no_primary_key() {
    let mut keyed = structure();
    keyed.unique_keys = keyed.primary_key.take().into_iter().collect();
    let mut t = fresh();
    let jobs = t.open(TAB);
    let jobs = t.described(TAB, job_of(&jobs), Ok(keyed));
    page(&mut t, job_of(&jobs), &["1", "2"]);
    let first = Selection::cell(CellAt::new(0, 1));
    t.ui.select(first);
    let job = job_of(&t.refresh(TAB));
    let columns = vec![
        Column::new(0, "id", "int4", TypeClass::Number),
        Column::new(1, "total", "int4", TypeClass::Number),
    ];
    t.apply(TAB, job, RunUpdate::Event(Event::Begin(columns)));
    let changed = vec![Box::from([Some(Box::from("1")), Some(Box::from("9"))])];
    t.apply(TAB, job, RunUpdate::Event(Event::Rows(changed)));
    t.apply(TAB, job, RunUpdate::Ended(Ok(())));
    assert_eq!(t.grid.value(0, 1), Some("9"));
    assert_eq!(t.ui.selection(), Some(first), "it is still the row of id 1");
    let job = job_of(&t.refresh(TAB));
    page(&mut t, job, &["0", "1"]);
    assert_eq!(t.ui.selection(), None);
}

#[test]
fn a_page_that_failed_shows_why_and_refresh_retries_that_page() {
    let mut t = showing();
    let job = job_of(&t.next(TAB));
    t.apply(TAB, job, RunUpdate::Ended(Err(DbError::new("statement timeout"))));
    assert_eq!(t.error(), Some("statement timeout"));
    assert_eq!(t.grid.value(0, 0), Some("1"));
    let jobs = t.refresh(TAB);
    assert!(sql_of(&jobs).ends_with("OFFSET 2"));
    assert_eq!(t.error(), None);
}

#[test]
fn a_page_that_missed_a_column_reads_the_structure_again_and_keeps_the_rest() {
    let missing = || DbError {
        sqlstate: Some("42703".to_owned()),
        ..DbError::new("column \"total\" does not exist")
    };
    for refreshes in [true, false] {
        let again = |t: &mut TableTab| if refreshes { t.refresh(TAB) } else { t.retry(TAB) };
        let mut t = showing();
        let job = job_of(&t.click_header(TAB, "id", false));
        page(&mut t, job, &["1", "2"]);
        let job = job_of(&t.next(TAB));
        t.apply(TAB, job, RunUpdate::Ended(Err(missing())));
        let jobs = again(&mut t);
        assert!(matches!(jobs.as_slice(), [TabJob::Structure(_)]));
        let mut changed = structure();
        changed.columns.pop();
        let jobs = t.described(TAB, job_of(&jobs), Ok(changed));
        assert_eq!(
            sql_of(&jobs),
            "SELECT \"id\"\nFROM \"public\".\"orders\"\nORDER BY \"id\" ASC\nLIMIT 2 OFFSET 2"
        );
        t.apply(TAB, job_of(&jobs), RunUpdate::Ended(Err(DbError::new("timeout"))));
        assert!(
            matches!(again(&mut t).as_slice(), [TabJob::Run(_)]),
            "nothing was missing now"
        );
    }
}

#[test]
fn a_sort_by_a_column_that_went_says_so_until_it_is_cleared() {
    let mut t = showing();
    let job = job_of(&t.click_header(TAB, "total", false));
    t.apply(
        TAB,
        job,
        RunUpdate::Ended(Err(DbError {
            sqlstate: Some("42703".to_owned()),
            ..DbError::new("column \"total\" does not exist")
        })),
    );
    let jobs = t.retry(TAB);
    let mut changed = structure();
    changed.columns.pop();
    assert!(t.described(TAB, job_of(&jobs), Ok(changed)).is_empty());
    assert!(t.error().is_some_and(|error| error.contains("total")));
    assert!(
        matches!(t.retry(TAB).as_slice(), [TabJob::Structure(_)]),
        "it may be back"
    );
    t.stop_loading();
    assert!(t.sort.len() == 1 && t.error().is_some());
}

#[test]
fn a_structure_that_could_not_be_read_is_read_again_on_refresh() {
    let mut t = fresh();
    let job = job_of(&t.open(TAB));
    assert!(t.described(TAB, job, Err(DbError::new("permission denied"))).is_empty());
    assert_eq!(t.error(), Some("permission denied"));
    assert!(t.next(TAB).is_empty());
    assert!(matches!(t.refresh(TAB).as_slice(), [TabJob::Structure(_)]));
}

#[test]
fn counting_runs_beside_the_pages_and_a_page_change_leaves_it_going() {
    let mut t = showing();
    let Some(TabJob::Count(count)) = t.count(TAB) else {
        panic!("the count is asked for on the counting session");
    };
    assert_eq!(count.sql, "SELECT COUNT(*)\nFROM \"public\".\"orders\"");
    assert!(t.is_counting());
    let jobs = t.next(TAB);
    assert!(!count.stop.is_requested(), "the page change left the count going");
    assert!(
        matches!(jobs.as_slice(), [TabJob::Run(_)]),
        "only the page is asked for"
    );
    t.apply(
        TAB,
        count.job,
        RunUpdate::Event(Event::Rows(vec![Box::from([Some(Box::from("12"))])])),
    );
    t.apply(TAB, count.job, RunUpdate::Ended(Ok(())));
    assert_eq!(t.paging.count, RowCount::Exact(12));
    assert!(!t.is_counting());
}

#[test]
fn a_count_can_be_stopped_and_what_it_still_sends_is_dropped() {
    let mut t = showing();
    let Some(TabJob::Count(count)) = t.count(TAB) else {
        panic!("the count is asked for");
    };
    t.stop_count();
    assert!(count.stop.is_requested() && !t.is_counting());
    t.apply(
        TAB,
        count.job,
        RunUpdate::Event(Event::Rows(vec![Box::from([Some(Box::from("12"))])])),
    );
    t.apply(TAB, count.job, RunUpdate::Ended(Ok(())));
    assert_eq!(t.paging.count, RowCount::Estimate(1_000_000));
    let Some(TabJob::Count(again)) = t.count(TAB) else {
        panic!("the count is asked for again");
    };
    assert!(!again.stop.is_requested());
    let refreshed = t.refresh(TAB);
    assert!(again.stop.is_requested(), "a refresh counts afresh");
    assert!(matches!(refreshed.as_slice(), [TabJob::Run(_), TabJob::Count(_)]));
}

#[test]
fn a_failed_count_keeps_the_estimate_and_says_why() {
    let mut t = showing();
    let Some(TabJob::Count(count)) = t.count(TAB) else {
        panic!("the count is asked for");
    };
    t.apply(TAB, count.job, RunUpdate::Ended(Err(DbError::new("canceled"))));
    assert_eq!(t.paging.count, RowCount::Estimate(1_000_000));
    assert_eq!(t.count_error.as_deref(), Some("canceled"));
}

#[test]
fn a_new_page_size_keeps_the_first_row_shown() {
    let mut t = showing();
    let job = job_of(&t.go(TAB, 3));
    page(&mut t, job, &["7", "8"]);
    let jobs = t.set_page_size(TAB, 4);
    assert!(sql_of(&jobs).ends_with("LIMIT 4 OFFSET 4"));
    assert!(t.set_page_size(TAB, 4).is_empty());
}

#[test]
fn a_worker_that_could_not_start_fails_the_load() {
    let mut t = fresh();
    t.open(TAB);
    t.worker_failed("no threads");
    assert_eq!(t.error(), Some("could not start a worker thread: no threads"));
}

#[test]
fn a_demo_table_shows_one_page_at_a_time_forward_and_back() {
    let mut w = opened("public", "order_lines");
    let t = active(&w);
    assert_eq!(t.grid.len(), 1_000);
    assert_eq!(first_id(&w), Some("1"));
    assert_eq!(active(&w).paging.range_label(), "rows 1–1,000 of ~100K");
    w.active_table_do(TableTab::next);
    w.active_table_do(TableTab::next);
    assert_eq!(first_id(&w), Some("2001"));
    assert_eq!(active(&w).grid.len(), 1_000);
    w.active_table_do(TableTab::previous);
    assert_eq!(first_id(&w), Some("1001"));
    assert_eq!(active(&w).paging.range_label(), "rows 1,001–2,000 of ~100K");
}

#[test]
fn a_demo_table_without_a_key_pages_by_every_sortable_column_and_says_the_order_is_unstable() {
    let w = opened("audit", "events");
    let sql = active(&w).sql().expect("the page has SQL");
    assert!(sql.contains("ORDER BY \"id\" ASC, \"order_id\" ASC"), "{sql}");
    assert!(!sql.contains("\"metadata\" ASC"), "{sql}");
    assert!(!active(&w).order_is_stable());
    assert!(
        opened("public", "orders")
            .active_table()
            .is_some_and(TableTab::order_is_stable)
    );
}

#[test]
fn paging_or_resizing_a_preview_tab_keeps_it_open() {
    let mut w = opened("public", "orders");
    w.active_table_do(TableTab::next);
    assert!(!w.active().is_some_and(Tab::is_preview));
    let mut w = opened("public", "orders");
    w.active_table_do(|t, tab| t.set_page_size(tab, 100));
    assert!(!w.active().is_some_and(Tab::is_preview));
    w.open_object(ObjectKind::Table, &table("public", "products"));
    assert_eq!(titles(&w), ["orders", "products"]);
}

#[test]
fn a_small_table_is_counted_as_it_opens() {
    let w = opened("public", "customers");
    assert_eq!(active(&w).paging.count, RowCount::Exact(2_500));
    let w = opened("public", "products");
    assert_eq!(active(&w).paging.count, RowCount::Exact(480));
    let mut w = opened("public", "order_lines");
    assert_eq!(active(&w).paging.count, RowCount::Estimate(100_000));
    w.active_table_do(|t, tab| t.count(tab).into_iter().collect());
    assert_eq!(active(&w).paging.count, RowCount::Exact(100_000));
}

#[test]
fn the_next_table_opened_replaces_the_preview_tab_until_it_is_kept() {
    let mut w = opened("public", "orders");
    assert_eq!(titles(&w), ["orders"]);
    assert!(w.active().is_some_and(Tab::is_preview));
    w.open_object(ObjectKind::Table, &table("public", "products"));
    assert_eq!(titles(&w), ["products"]);
    let products = w.active_tab.expect("a tab is active");
    w.keep_tab(products);
    w.open_object(ObjectKind::Table, &table("public", "orders"));
    assert_eq!(titles(&w), ["products", "orders"]);
    w.open_object(ObjectKind::Table, &table("public", "products"));
    assert_eq!(titles(&w), ["products", "orders"]);
    assert_eq!(w.active_tab, Some(products));
    w.open_object_in_new_tab(ObjectKind::Table, &table("public", "products"));
    assert_eq!(titles(&w), ["products", "orders", "products"]);
    assert!(!w.active().is_some_and(Tab::is_preview));
}

#[test]
fn a_preview_tab_never_replaces_an_edited_query() {
    let mut w = demo();
    if let Some(q) = w.active_query_mut() {
        q.sql = rune::TextEdit::new("SELECT 1");
    }
    w.open_object(ObjectKind::View, &table("public", "order_totals"));
    assert_eq!(titles(&w), ["Query", "order_totals"]);
}

#[test]
fn the_page_sql_opens_in_a_query_tab() {
    let mut w = opened("public", "orders");
    w.open_table_sql();
    let q = w.active_query().expect("a query tab opened");
    assert!(q.sql.text.starts_with("SELECT \"id\", \"order_id\""));
    assert!(q.sql.text.ends_with("ORDER BY \"id\" ASC\nLIMIT 1000"));
    assert_eq!(titles(&w), ["orders", "Query"]);
}

#[test]
fn a_closed_table_tab_reopens_kept_and_loaded() {
    let mut w = opened("public", "orders");
    let id = w.active_tab.expect("a tab is active");
    w.close_tab(id);
    w.reopen_closed();
    assert_eq!(titles(&w), ["orders"]);
    assert!(!w.active().is_some_and(Tab::is_preview));
    assert_eq!(active(&w).grid.len(), 1_000);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_tab_pages_the_fixture_s_big_table_and_its_keyless_table() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let mut w = Workspace::new(WorkspaceId(0), Source::postgres(url), None);
    w.connect();
    w.open_object(ObjectKind::Table, &table("public", "big_table"));
    assert_eq!(active(&w).error(), None);
    assert_eq!(active(&w).grid.len(), 1_000);
    assert_eq!(first_id(&w), Some("1"));
    w.active_table_do(TableTab::next);
    assert_eq!(first_id(&w), Some("1001"));
    w.active_table_do(TableTab::previous);
    assert_eq!(first_id(&w), Some("1"));
    w.active_table_do(|t, tab| t.count(tab).into_iter().collect());
    assert_eq!(active(&w).paging.count, RowCount::Exact(100_000));
    w.open_object(ObjectKind::Table, &table("public", "event_log"));
    assert_eq!(titles(&w), ["big_table", "event_log"]);
    assert!(active(&w).order_is_stable());
    assert!(active(&w).sql().is_some_and(|sql| sql.contains("tableoid, ctid")));
    assert_eq!(active(&w).grid.len(), 3);
    assert_eq!(active(&w).paging.count, RowCount::Exact(3));
}

/// Every element of a window of `width` points that shows `audit.events`, which has no stable order.
fn drawn(width: f32, setup: fn(&mut Workspace)) -> Vec<rune::ElementInfo> {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    if let Some(w) = s.workspace_mut(id) {
        w.connect();
        w.open_object(ObjectKind::Table, &table("audit", "events"));
        setup(w);
    }
    let mut rt = rune::Runtime::new(s, crate::view::view, (width, 720.0), rune::Env::new(false, 2.0));
    rt.frame(0.0);
    rt.frame(1.0);
    rt.elements()
}

fn element_reading<'a>(elements: &'a [rune::ElementInfo], text: &str) -> &'a rune::ElementInfo {
    let found = elements.iter().find(|e| e.text.as_deref() == Some(text));
    found.unwrap_or_else(|| panic!("{text:?} is drawn"))
}

#[test]
fn the_side_switch_and_the_row_order_warning_read_whole_at_every_width() {
    for width in [windows::SIZE.0, windows::MIN_SIZE.0] {
        let elements = drawn(width, |_| {});
        for text in ["Data", "Structure", view::UNSTABLE] {
            let shown = element_reading(&elements, text);
            assert!(!shown.text_cut, "{text:?} is cut at {width}: {:?}", shown.rect);
        }
        let warning = element_reading(&elements, view::UNSTABLE);
        assert!(
            warning
                .help
                .as_deref()
                .is_some_and(|help| help.starts_with(view::UNSTABLE))
        );
        assert!(warning.description.as_deref().is_some_and(|why| why.contains("No key")));
        let elements = drawn(width, |w| w.active_structure_do(TableTab::show_structure));
        assert!(!element_reading(&elements, "Structure").text_cut, "cut at {width}");
    }
}

/// A window on the demo's `orders`, which has a primary key.
pub(super) fn window() -> Runtime<AppState> {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    w.open_object(ObjectKind::Table, &table("public", "orders"));
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    draw(&mut rt);
    rt
}

pub(super) fn draw(rt: &mut Runtime<AppState>) {
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

fn is_read(rt: &Runtime<AppState>, name: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.accessible_name.as_deref() == Some(name))
}

#[test]
fn the_header_of_a_key_column_says_so_and_has_room_for_its_glyph() {
    let rt = window();
    let headers: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| e.role == "columnheader")
        .filter_map(|e| e.accessible_name.clone())
        .collect();
    assert!(headers.iter().any(|h| h == "id, primary key"), "{headers:?}");
    assert!(headers.iter().any(|h| h == "order_id"), "{headers:?}");
    let grid = rt.state.current().and_then(|w| w.active_table()).map(|t| &t.grid);
    let id = grid
        .and_then(|g| g.shown_columns().first())
        .expect("the page has columns");
    assert!(id.name == "id" && id.width >= widths::header("id", 1));
}

#[test]
fn a_cell_that_was_drawn_follows_its_value() {
    let mut rt = window();
    let mut before = None;
    for (value, read) in [
        (Some("first value"), "first value"),
        (Some("other value"), "other value"),
        (Some(""), "empty text"),
        (None, "null value"),
    ] {
        rt.update(|s, _| {
            let t = s.current_mut().and_then(|w| w.active_table_mut());
            let t = t.expect("the table's tab is active");
            t.grid.begin(vec![Column::new(0, "note", "text", TypeClass::Text)]);
            t.grid.push(vec![Box::from([value.map(Box::from)])]);
        });
        draw(&mut rt);
        assert!(is_read(&rt, read), "{read} is not drawn");
        if let Some(before) = before.replace(read) {
            assert!(!is_read(&rt, before), "{before} is still drawn");
        }
    }
}
