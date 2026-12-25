use quary_core::display::CellValue;
use quary_core::driver::Event;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::selection::{CellAt, Selection};
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime, Tx, path_segment};

use super::commands::{APPLY, APPLY_ALL, BY_NULL, BY_VALUE, CLEAR, EXCLUDE_VALUE, FILTER, HIDE};
use super::*;
use crate::session::RunUpdate;
use crate::source::Source;
use crate::state::AppState;
use crate::table_tab::edit::tests as editing;
use crate::table_tab::edit::{Begin, CellState};
use crate::table_tab::tests::{TAB, demo, draw, job_of, page, showing, sql_of, table, window};
use crate::windows;
use crate::workspace::Workspace;

fn total(value: &str) -> Filter {
    Filter::holding("total", Some(value))
}

fn conditions(filters: &[Filter]) -> Conditions {
    Conditions {
        filters: filters.to_vec(),
        ..Conditions::default()
    }
}

/// The bar's row number `n`, counted from 0.
fn row(t: &mut TableTab, n: usize) -> &mut FilterRow {
    &mut t.filter.rows[n]
}

fn shown(s: &AppState) -> &TableTab {
    s.current()
        .and_then(Workspace::active_table)
        .expect("a table tab is active")
}

fn shown_mut(s: &mut AppState) -> &mut TableTab {
    s.current_mut()
        .and_then(Workspace::active_table_mut)
        .expect("a table tab is active")
}

fn focused(rt: &Runtime<AppState>, key: &str) -> bool {
    let key = path_segment(key);
    rt.elements().iter().any(|e| e.focused && e.path.contains(&key))
}

fn is_drawn(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

/// A window on the demo's `orders` that answers the app's keys.
fn answering() -> Runtime<AppState> {
    answering_at((1200.0, 800.0))
}

fn answering_at(size: (f32, f32)) -> Runtime<AppState> {
    let spec = AppSpec {
        on_key: Some(crate::commands::on_key),
        ..AppSpec::new("Quary", size, || AppState::new(None), crate::view::view)
    };
    let mut rt = App::new(spec).headless_runtime(size, Env::new(false, 2.0));
    let id = rt.state.open(Source::demo());
    rt.state.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = rt.state.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    w.open_object(ObjectKind::Table, &table("public", "orders"));
    draw(&mut rt);
    rt
}

fn press(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    draw(rt);
}

#[test]
fn applying_reads_the_first_page_of_the_rows_that_pass() {
    let mut t = showing();
    let job = job_of(&t.go(TAB, 3));
    page(&mut t, job, &["7", "8"]);
    let jobs = t.include_filter(TAB, &total("5"));
    let sql = sql_of(&jobs);
    assert!(sql.contains("\nWHERE \"total\" = 5\n"), "{sql}");
    assert!(sql.ends_with("LIMIT 2"), "{sql}");
    assert!(matches!(jobs.as_slice(), [TabJob::Run(run)] if run.read_only));
    assert_eq!(t.paging.count, RowCount::Unknown, "the estimate is of the whole table");
    page(&mut t, job_of(&jobs), &["1", "2"]);
    assert!(sql_of(&t.next(TAB)).contains("WHERE \"total\" = 5"), "paging keeps it");
}

#[test]
fn only_ticked_rows_with_a_value_count_and_the_switch_joins_them() {
    let mut t = showing();
    t.include_filter(TAB, &total("5"));
    t.include_filter(TAB, &total("6"));
    t.filter.add(None);
    t.filter.combine = Combine::Or;
    let sql = sql_of(&t.apply_filter(TAB)).to_owned();
    assert!(sql.contains("\"total\" = 5 OR \"total\" = 6"), "{sql}");
    assert_eq!(t.active_filters(), 2);
    row(&mut t, 0).enabled = false;
    assert!(t.filter_is_changed());
    assert_eq!(t.active_filters(), 2, "what is applied stays until Apply");
    t.apply_filter(TAB);
    assert_eq!(t.conditions().filters, [total("6")]);
    t.apply_every_filter(TAB);
    assert_eq!(t.conditions().filters, [total("5"), total("6")]);
}

#[test]
fn a_row_waits_for_what_its_operator_needs() {
    let mut bar = FilterBar::default();
    bar.add(None);
    let row = &mut bar.rows[0];
    assert!(!row.is_complete());
    row.column = FilterColumn::Named("note".to_owned());
    row.op = FilterOp::Equal;
    assert!(!row.is_complete());
    row.given = true;
    assert!(row.is_complete(), "empty text is a value to equal");
    row.op = FilterOp::StartsWith;
    assert!(!row.is_complete(), "every text starts with nothing");
    row.op = FilterOp::In;
    row.value = TextEdit::new(" , ");
    assert!(!row.is_complete(), "a list without values holds for no row");
    row.value = TextEdit::new("a, 'b, c'");
    assert_eq!(row.filter().value, FilterValue::many(&["a", "b, c"]));
    row.op = FilterOp::Between;
    row.given = true;
    assert!(!row.is_complete(), "a range has two ends");
    row.upper = TextEdit::new("z");
    assert!(row.is_complete());
    row.op = FilterOp::IsNull;
    row.given = false;
    assert!(row.is_complete() && row.filter().value == FilterValue::None);
}

#[test]
fn the_same_filter_twice_is_one_row_and_a_blank_row_makes_place() {
    let mut t = showing();
    t.show_filter();
    assert_eq!(t.filter.rows.len(), 1);
    t.include_filter(TAB, &total("5"));
    row(&mut t, 0).enabled = false;
    t.include_filter(TAB, &total("5"));
    assert_eq!(t.filter.rows.len(), 1);
    assert_eq!(t.conditions(), conditions(&[total("5")]));
}

/// `t` with `total = 5 OR total = 6` applied.
fn either_of_two(t: &mut TableTab) {
    t.include_filter(TAB, &total("5"));
    t.include_filter(TAB, &total("6"));
    t.filter.combine = Combine::Or;
    t.apply_filter(TAB);
}

#[test]
fn a_cell_s_filter_narrows_what_is_applied_and_not_what_was_typed() {
    let mut t = showing();
    t.include_filter(TAB, &total("5"));
    row(&mut t, 0).value = TextEdit::new("7");
    let id = Filter::excluding("id", Some("1"));
    t.include_filter(TAB, &id);
    assert_eq!(t.conditions(), conditions(&[total("5"), id]));
    assert_eq!(t.filter.conditions().filters.len(), 2, "the bar says what is applied");
    assert!(!row(&mut t, 0).enabled, "what was typed stays, not ticked");
}

#[test]
fn a_cell_s_filter_narrows_alternatives_as_sql() {
    let mut t = showing();
    either_of_two(&mut t);
    let jobs = t.include_filter(TAB, &Filter::excluding("total", Some("6")));
    let narrowed = "(\"total\" = 5 OR \"total\" = 6) AND \"total\" <> 6";
    assert_eq!(t.filter.sql.text, narrowed);
    assert!(sql_of(&jobs).contains(&format!("WHERE (\n{narrowed}\n)")));
    assert!(t.filter.mode == Mode::Sql && t.filter.open && !t.filter_is_changed());
}

#[test]
fn a_cell_s_filter_narrows_sql_and_keeps_it() {
    let mut t = showing();
    t.filter.mode = Mode::Sql;
    t.filter.sql = TextEdit::new(" id > 1 OR total > 5 ");
    t.apply_filter(TAB);
    t.include_filter(TAB, &Filter::holding("total", None));
    let narrowed = "(id > 1 OR total > 5) AND \"total\" IS NULL";
    assert_eq!(t.conditions().raw_where.as_deref(), Some(narrowed));
    assert_eq!(t.filter.sql.text, narrowed);
}

#[test]
fn sql_that_was_typed_is_not_overwritten_without_a_word() {
    for alternatives in [true, false] {
        let mut t = showing();
        if alternatives {
            either_of_two(&mut t);
        } else {
            t.filter.mode = Mode::Sql;
            t.filter.sql = TextEdit::new("total = 5");
            t.apply_filter(TAB);
        }
        let before = t.conditions();
        t.filter.sql = TextEdit::new("total = 5 AND id > 1");
        let id = Filter::holding("id", Some("1"));
        assert!(t.include_filter(TAB, &id).is_empty());
        assert_eq!(t.filter.sql.text, "total = 5 AND id > 1");
        assert_eq!(t.conditions(), before, "what is applied stays");
        assert!(t.filter.mode == Mode::Sql && t.filter.refused.as_deref() == Some(SQL_DRAFT));
        t.apply_filter(TAB);
        assert_eq!(t.filter.refused, None);
        t.include_filter(TAB, &id);
        assert_eq!(t.filter.sql.text, "(total = 5 AND id > 1) AND \"id\" = 1");
    }
}

#[test]
fn a_cell_s_filter_the_bar_had_already_leaves_nothing_to_apply() {
    let mut t = showing();
    t.include_filter(TAB, &total("5"));
    t.include_filter(TAB, &total("6"));
    row(&mut t, 0).enabled = false;
    t.apply_filter(TAB);
    t.include_filter(TAB, &total("5"));
    assert_eq!(t.conditions(), conditions(&[total("5"), total("6")]));
    assert!(!t.filter_is_changed(), "Apply has nothing to do");
}

#[test]
fn one_filter_left_over_from_alternatives_is_narrowed_by_a_row() {
    let mut t = showing();
    either_of_two(&mut t);
    row(&mut t, 1).enabled = false;
    t.apply_filter(TAB);
    let id = Filter::holding("id", Some("1"));
    t.include_filter(TAB, &id);
    assert_eq!(t.conditions(), conditions(&[total("5"), id]));
    assert_eq!((t.filter.mode, t.filter.combine), (Mode::Rows, Combine::And));
}

#[test]
fn a_filter_that_cannot_be_written_changes_nothing_and_says_why() {
    for sql in [false, true] {
        let mut t = showing();
        t.include_filter(TAB, &total("5"));
        if sql {
            t.filter.mode = Mode::Sql;
            t.filter.sql = TextEdit::new("total = 5");
            t.apply_filter(TAB);
        }
        let before = t.conditions();
        assert!(t.include_filter(TAB, &total("five")).is_empty());
        assert_eq!(t.conditions(), before);
        assert!(t.filter.refused.is_some());
        t.apply_filter(TAB);
        assert_eq!(t.filter.refused, None);
    }
}

#[test]
fn removing_down_to_one_row_leaves_no_alternative_behind() {
    let mut t = showing();
    either_of_two(&mut t);
    let (first, second) = (row(&mut t, 0).id, row(&mut t, 1).id);
    let focus = t.filter.remove(first);
    assert_eq!(focus, row(&mut t, 0).focus_key());
    assert_eq!((t.filter.rows.len(), row(&mut t, 0).id), (1, second));
    assert_eq!(t.filter.combine, Combine::And);
    let focus = t.filter.remove(second);
    assert_eq!(t.filter.rows.len(), 1, "a blank row takes the place of the last");
    assert!(!t.filter.says_something());
    assert_eq!(focus, row(&mut t, 0).focus_key());
}

#[test]
fn a_ticked_row_that_waits_for_a_value_is_named() {
    let mut t = showing();
    t.show_filter();
    assert_eq!(t.filter.waiting(), None, "the bar opens with a blank row");
    t.include_filter(TAB, &total("5"));
    t.filter.add(None);
    assert_eq!(t.filter.waiting(), Some(2));
    row(&mut t, 1).enabled = false;
    assert_eq!(t.filter.waiting(), None);
}

#[test]
fn a_filter_whose_page_did_not_arrive_has_no_next_page() {
    let mut t = showing();
    let job = job_of(&t.go(TAB, 3));
    page(&mut t, job, &["7", "8"]);
    assert!(t.can_go_next() && t.can_go_previous());
    for stopped in [true, false] {
        let jobs = t.include_filter(TAB, &total("5"));
        let first = sql_of(&jobs).to_owned();
        if stopped {
            t.stop_loading();
        } else {
            let error = DbError::new("no such column");
            t.apply(TAB, job_of(&jobs), RunUpdate::Event(Event::Failed(error)));
        }
        assert!(t.error().is_some());
        assert!(!t.can_go_next() && !t.can_go_previous());
        assert!(t.next(TAB).is_empty());
        assert_eq!(t.sql().as_deref(), Some(first.as_str()));
    }
    let jobs = t.refresh(TAB);
    assert!(sql_of(&jobs).ends_with("LIMIT 2"));
    page(&mut t, job_of(&jobs), &["1", "2"]);
    assert!(t.can_go_next() && !t.can_go_previous());
}

#[test]
fn a_page_refused_for_changing_data_says_what_to_do() {
    let mut t = showing();
    let error = DbError {
        sqlstate: Some("25006".to_owned()),
        ..DbError::new("cannot execute INSERT in a read-only transaction")
    };
    let job = job_of(&t.go(TAB, 1));
    t.apply(TAB, job, RunUpdate::Event(Event::Failed(error)));
    let said = t.error().unwrap_or_default();
    assert!(
        said.starts_with("cannot execute INSERT") && said.contains("Open SQL in Query Tab"),
        "{said}"
    );
}

#[test]
fn a_column_keeps_the_operator_it_has_too_and_any_column_only_searches() {
    let mut t = showing();
    t.include_filter(TAB, &Filter::new("total", FilterOp::Less, FilterValue::one("5")));
    let id = row(&mut t, 0).id;
    t.choose_filter_column(id, Some(0));
    assert_eq!(row(&mut t, 0).column, FilterColumn::Named("id".to_owned()));
    assert_eq!(row(&mut t, 0).op, FilterOp::Less);
    t.choose_filter_column(id, None);
    assert_eq!(row(&mut t, 0).column, FilterColumn::Any);
    assert_eq!(row(&mut t, 0).op, FilterOp::Contains);
    assert_eq!(row(&mut t, 0).value.text, "5");
}

#[test]
fn the_user_s_own_sql_is_run_read_only_and_leaves_the_rows_alone() {
    let mut t = showing();
    t.include_filter(TAB, &total("5"));
    t.filter.mode = Mode::Sql;
    t.filter.sql = TextEdit::new("total > 5 OR id = 1");
    row(&mut t, 0).enabled = false;
    let jobs = t.apply_every_filter(TAB);
    assert!(!row(&mut t, 0).enabled, "a row that is not shown is not ticked");
    row(&mut t, 0).enabled = true;
    assert!(sql_of(&jobs).contains("WHERE (\ntotal > 5 OR id = 1\n)"));
    assert!(matches!(jobs.as_slice(), [TabJob::Run(run)] if run.read_only));
    t.filter.mode = Mode::Rows;
    t.apply_filter(TAB);
    assert_eq!(t.conditions(), conditions(&[total("5")]));
}

#[test]
fn sql_that_could_leave_its_place_is_refused_under_the_bar() {
    let mut t = showing();
    t.show_filter();
    t.filter.mode = Mode::Sql;
    t.filter.sql = TextEdit::new("true) OR (true; DELETE FROM orders");
    assert!(t.apply_filter(TAB).is_empty(), "nothing is sent");
    assert!(t.filter_error().is_some());
}

#[test]
fn a_server_error_shows_under_the_open_bar_over_the_rows_of_before() {
    let mut t = showing();
    let job = job_of(&t.include_filter(TAB, &total("5")));
    t.apply(
        TAB,
        job,
        RunUpdate::Event(Event::Failed(DbError::new("no such column"))),
    );
    assert_eq!(t.filter_error(), Some("no such column"));
    assert_eq!(t.grid.len(), 2);
    t.filter.open = false;
    assert_eq!(t.filter_error(), None);
    assert_eq!(t.error(), Some("no such column"), "the pane shows it instead");
}

#[test]
fn a_filtered_page_can_be_stopped_and_asked_for_again() {
    let mut t = showing();
    let jobs = t.include_filter(TAB, &Filter::any_column_contains("desk"));
    t.stop_loading();
    assert!(matches!(jobs.as_slice(), [TabJob::Run(run)] if run.stop.is_requested()));
    assert!(!t.is_loading() && t.filter_error().is_some());
    page(&mut t, job_of(&jobs), &["9"]);
    assert_eq!(t.grid.len(), 2, "what it still sends is dropped");
    assert!(matches!(t.refresh(TAB).as_slice(), [TabJob::Run(run)] if !run.stop.is_requested()));
}

#[test]
fn clearing_shows_all_rows_again_and_only_then_reads_them() {
    let mut t = showing();
    t.show_filter();
    assert!(t.clear_filter(TAB).is_empty(), "nothing was applied");
    t.include_filter(TAB, &total("5"));
    let jobs = t.clear_filter(TAB);
    assert!(!sql_of(&jobs).contains("WHERE"));
    assert!(!t.is_filtered() && !t.filter.says_something());
    assert_eq!(t.paging.count, RowCount::Estimate(1_000_000));
}

#[test]
fn a_filter_is_kept_with_what_was_not_applied() {
    let mut t = showing();
    t.include_filter(TAB, &total("5"));
    t.include_filter(TAB, &total("6"));
    row(&mut t, 1).value = TextEdit::new("7");
    row(&mut t, 0).enabled = false;
    let kept = t.kept_filter();
    let mut again = crate::table_tab::tests::fresh();
    again.restore_filter(kept.clone());
    assert_eq!(again.kept_filter(), kept);
    assert_eq!(again.conditions().filters, [total("5"), total("6")]);
    assert_eq!(again.filter.conditions().filters, [total("7")]);
}

#[test]
fn a_table_opened_again_has_its_filter_and_another_table_none() {
    let orders = table("public", "orders");
    let mut w = demo();
    w.open_object(ObjectKind::Table, &orders);
    let filter = Filter::holding("id", Some("5"));
    w.filter_do(|t, tab| t.include_filter(tab, &filter));
    let id = w.active_tab.expect("a tab is active");
    w.close_tab(id);
    w.open_object(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    assert!(!w.active_table().is_some_and(TableTab::is_filtered));
    w.open_object_in_new_tab(ObjectKind::Table, &orders);
    let filtered = |w: &Workspace| w.active_table().map(TableTab::conditions);
    assert_eq!(filtered(&w), Some(conditions(std::slice::from_ref(&filter))));
    let id = w.active_tab.expect("a tab is active");
    w.close_tab(id);
    w.reopen_closed();
    assert_eq!(filtered(&w), Some(conditions(&[filter])));
}

#[test]
fn a_filter_that_was_not_applied_outlives_a_preview_tab() {
    let orders = table("public", "orders");
    let mut w = demo();
    w.open_object(ObjectKind::Table, &orders);
    if let Some(t) = w.active_table_mut() {
        t.show_filter();
        row(t, 0).value = TextEdit::new("desk");
    }
    w.open_object(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    w.open_object(ObjectKind::Table, &orders);
    let t = w.active_table().expect("a table tab is active");
    assert_eq!(
        t.filter.conditions(),
        conditions(&[Filter::any_column_contains("desk")])
    );
    assert!(!t.is_filtered());
}

#[test]
fn a_filter_that_was_taken_back_does_not_return() {
    let (orders, events) = (table("public", "orders"), table("audit", "events"));
    let mut w = demo();
    for (typed, kept) in [("desk", "desk"), ("", "")] {
        w.open_object(ObjectKind::Table, &orders);
        if let Some(t) = w.active_table_mut() {
            t.show_filter();
            row(t, 0).value = TextEdit::new(typed);
        }
        w.open_object(ObjectKind::Table, &events);
        w.open_object(ObjectKind::Table, &orders);
        let t = w.active_table_mut().expect("a table tab is active");
        assert_eq!(row(t, 0).value.text, kept);
        w.open_object(ObjectKind::Table, &events);
    }
}

#[test]
fn a_filtered_table_opens_beside_the_one_in_front_and_only_once() {
    let orders = table("public", "orders");
    let mut w = demo();
    w.open_object(ObjectKind::Table, &orders);
    let first = w.active_tab;
    let wanted = conditions(&[Filter::holding("id", Some("5"))]);
    w.open_filtered(ObjectKind::Table, &orders, wanted.clone());
    let second = w.active_tab;
    assert_ne!(first, second);
    assert_eq!(w.tabs.iter().filter(|tab| tab.is_preview()).count(), 1);
    let t = w.active_table().expect("a table tab is active");
    assert_eq!(t.conditions(), wanted);
    assert!(t.filter.open && !t.filter_is_changed(), "the bar shows what is applied");
    let tabs = w.tabs.len();
    w.active_tab = first;
    w.open_filtered(ObjectKind::Table, &orders, wanted);
    assert_eq!((w.active_tab, w.tabs.len()), (second, tabs));
}

#[test]
fn the_active_cell_filters_by_its_value_against_it_or_by_null() {
    for (command, op) in [
        (BY_VALUE, FilterOp::Equal),
        (EXCLUDE_VALUE, FilterOp::NotEqual),
        (BY_NULL, FilterOp::IsNull),
    ] {
        let mut rt = window();
        let s = &mut rt.state;
        assert!(!crate::commands::is_enabled(s, command), "no cell is active");
        shown_mut(s).ui.select(Selection::cell(CellAt::new(1, 0)));
        assert!(crate::commands::invoke(s, command, &mut Tx::default()));
        let applied = shown(s).conditions().filters;
        assert_eq!(applied.len(), 1);
        assert_eq!(
            (applied[0].op, &applied[0].column),
            (op, &FilterColumn::Named("id".to_owned()))
        );
    }
}

#[test]
fn a_cell_filters_by_the_value_it_shows_and_a_default_by_none() {
    let mut rt = window();
    let s = &mut rt.state;
    let product = CellAt::new(1, 3);
    editing::edit(shown_mut(s), product, "Anvil");
    shown_mut(s).ui.select(Selection::cell(product));
    assert!(crate::commands::invoke(s, BY_VALUE, &mut Tx::default()));
    assert_eq!(
        shown(s).conditions().filters,
        [Filter::holding("product", Some("Anvil"))]
    );

    let mut rt = window();
    let s = &mut rt.state;
    let t = shown_mut(s);
    t.add_row().expect("a row can be added");
    let added = CellAt::new(t.grid.len() - 1, 3);
    t.ui.select(Selection::cell(added));
    assert_eq!(t.cell(added.row, added.column), CellState::New(CellValue::Default));
    assert!(!crate::commands::is_enabled(s, BY_VALUE));
    assert!(!crate::commands::is_enabled(s, EXCLUDE_VALUE));
    assert!(crate::commands::is_enabled(s, BY_NULL));
}

#[test]
fn another_filter_settles_the_editor_and_edits_come_back_with_their_rows() {
    let mut t = editing::showing();
    t.edit_cell(editing::at(0, 1), Begin::Typed("grace".to_owned()))
        .expect("the cell can be edited");
    let jobs = t.include_filter(editing::TAB, &Filter::holding("id", Some("2")));
    assert!(t.editing().is_none());
    assert_eq!(t.edited_rows(), 1);
    let only_two = vec![editing::row("2", None)];
    editing::answer(&mut t, editing::run_of(&jobs).0, editing::columns(&[]), only_two);
    assert_eq!(
        (t.grid.len(), t.edited_rows()),
        (1, 1),
        "the edit stays without its row"
    );
    let jobs = t.clear_filter(editing::TAB);
    let both = vec![editing::row("1", Some("ada")), editing::row("2", None)];
    editing::answer(&mut t, editing::run_of(&jobs).0, editing::columns(&[]), both);
    assert_eq!(t.cell(0, 1).value(), CellValue::Text("grace"));
}

#[test]
fn the_rows_under_a_refused_filter_can_be_edited_until_the_bar_closes() {
    let mut t = editing::showing();
    let jobs = t.include_filter(editing::TAB, &Filter::holding("id", Some("2")));
    let refused = RunUpdate::Event(Event::Failed(DbError::new("no such column")));
    t.apply(editing::TAB, editing::run_of(&jobs).0, refused);
    assert!(t.filter_error().is_some() && t.shows_rows());
    t.edit_cell(editing::at(0, 1), Begin::Typed("grace".to_owned()))
        .expect("the cell can be edited");
    t.hide_filter();
    assert!(!t.shows_rows());
    assert!(t.editing().is_none(), "the error covers the rows");
    assert_eq!(t.edited_rows(), 1);
}

#[test]
fn the_keyboard_opens_fills_applies_and_closes_the_bar() {
    let mut rt = answering();
    assert!(!is_drawn(&rt, BAR));
    press(&mut rt, Key::Command('f'), Mods::CMD);
    let value = shown(&rt.state).filter.rows[0].value_key();
    assert!(is_drawn(&rt, BAR) && focused(&rt, &value));
    press(&mut rt, Key::Text("desk".into()), Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(
        shown(&rt.state).conditions(),
        conditions(&[Filter::any_column_contains("desk")])
    );
    assert!(focused(&rt, &value), "applying leaves the keyboard in the field");
    press(&mut rt, Key::Escape, Mods::NONE);
    assert!(!is_drawn(&rt, BAR) && is_drawn(&rt, "active-filters"));
    assert!(shown(&rt.state).is_filtered(), "closing keeps the filters");
}

#[test]
fn the_keys_of_apply_all_tick_every_row() {
    let mut rt = answering();
    press(&mut rt, Key::Command('f'), Mods::CMD);
    press(&mut rt, Key::Text("desk".into()), Mods::NONE);
    rt.update(|s, _| shown_mut(s).filter.rows[0].enabled = false);
    press(&mut rt, Key::Enter, Mods::CMD);
    assert_eq!(shown(&rt.state).active_filters(), 1);
}

/// Presses the button keyed `key`.
fn click(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    draw(rt);
}

#[test]
fn adding_and_removing_rows_moves_the_keyboard_to_the_row_that_stays() {
    let mut rt = answering();
    press(&mut rt, Key::Command('f'), Mods::CMD);
    let first = shown(&rt.state).filter.rows[0].id;
    click(&mut rt, &format!("filter-{first}/add"));
    let rows = &shown(&rt.state).filter.rows;
    let (second, value) = (rows[1].id, rows[1].value_key());
    assert!(focused(&rt, &value));
    click(&mut rt, &format!("filter-{second}/remove"));
    let value = shown(&rt.state).filter.rows[0].value_key();
    assert!(focused(&rt, &value));
    click(&mut rt, &format!("filter-{first}/remove"));
    let rows = &shown(&rt.state).filter.rows;
    assert!(rows.len() == 1 && rows[0].id != first);
    let value = rows[0].value_key();
    assert!(focused(&rt, &value));
}

#[test]
fn a_row_without_a_value_gives_the_keyboard_to_its_column() {
    let mut rt = answering();
    rt.update(|s, _| {
        if let Some(w) = s.current_mut() {
            w.filter_do(|t, tab| t.include_filter(tab, &Filter::holding("id", None)));
        }
    });
    draw(&mut rt);
    press(&mut rt, Key::Command('f'), Mods::CMD);
    let key = shown(&rt.state).filter.rows[0].focus_key();
    assert!(focused(&rt, &key), "{key} does not have the keyboard");
}

#[test]
fn closing_the_bar_over_a_message_leaves_the_keyboard_on_what_opens_it() {
    let mut rt = answering();
    press(&mut rt, Key::Command('f'), Mods::CMD);
    rt.update(|s, _| {
        let t = shown_mut(s);
        let jobs = t.include_filter(TAB, &Filter::holding("id", Some("5")));
        let refused = RunUpdate::Event(Event::Failed(DbError::new("refused")));
        t.apply(TAB, job_of(&jobs), refused);
    });
    rt.update(|s, tx| {
        crate::commands::press(s, HIDE, tx);
    });
    draw(&mut rt);
    assert!(is_drawn(&rt, "table-error") && focused(&rt, SHOW));
}

/// The left and right edges of the element keyed `key`.
fn sides(rt: &Runtime<AppState>, key: &str) -> (f32, f32) {
    let elements = rt.elements();
    let found = elements.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
    let [x, _, w, _] = found.map(|e| e.rect).unwrap_or_else(|| panic!("{key} is not drawn"));
    (x, x + w)
}

#[test]
fn the_smallest_window_has_room_for_values_and_for_the_bottom_bar() {
    let (width, height) = windows::MIN_SIZE;
    let mut rt = answering_at((width, height));
    press(&mut rt, Key::Command('f'), Mods::CMD);
    rt.update(|s, _| {
        let row = &mut shown_mut(s).filter.rows[0];
        row.column = FilterColumn::Named("id".to_owned());
        row.op = FilterOp::Between;
    });
    draw(&mut rt);
    let id = shown(&rt.state).filter.rows[0].id;
    for field in ["value", "upper"] {
        let (left, right) = sides(&rt, &format!("filter-{id}/{field}"));
        assert!(right - left >= 70.0 && right <= width, "{field}: {left}..{right}");
    }
    rt.update(|s, _| {
        if let Some(w) = s.current_mut() {
            w.filter_do(|t, tab| t.include_filter(tab, &Filter::holding("id", Some("5"))));
        }
        shown_mut(s).filter.open = false;
    });
    draw(&mut rt);
    let (start, _) = sides(&rt, "status");
    for key in ["range", SHOW, "page", crate::table_tab::REFRESH, "table.next_page"] {
        let (left, right) = sides(&rt, key);
        assert!(left >= start && right <= width, "{key}: {left}..{right}");
    }
}

#[test]
fn the_commands_need_a_page_and_most_an_open_bar() {
    let mut rt = window();
    let s = &mut rt.state;
    let enabled = |s: &AppState, id: &str| crate::commands::is_enabled(s, id);
    assert!(enabled(s, FILTER));
    assert!([APPLY, APPLY_ALL, HIDE, CLEAR].iter().all(|id| !enabled(s, id)));
    assert!(crate::commands::invoke(s, FILTER, &mut Tx::default()));
    assert!([APPLY, APPLY_ALL, HIDE].iter().all(|id| enabled(s, id)));
    assert!(!enabled(s, CLEAR), "there is nothing to clear");
    if let Some(w) = s.current_mut() {
        w.open_query_tab();
    }
    assert!([FILTER, APPLY, APPLY_ALL, HIDE].iter().all(|id| !enabled(s, id)));
}

#[test]
fn the_demo_says_that_it_does_not_look_at_the_filter() {
    let mut rt = answering();
    assert_eq!(shown(&rt.state).notice(), None, "nothing was asked that it did not do");
    press(&mut rt, Key::Command('f'), Mods::CMD);
    press(&mut rt, Key::Text("desk".into()), Mods::NONE);
    press(&mut rt, Key::Enter, Mods::NONE);
    let said = shown(&rt.state).notice().unwrap_or_default();
    assert!(said.contains("does not run your SQL"), "{said}");
    assert!(is_drawn(&rt, "table-notice"));
    rt.update(|s, tx| {
        crate::commands::press(s, CLEAR, tx);
    });
    draw(&mut rt);
    assert!(!is_drawn(&rt, "table-notice"));
}

#[test]
fn a_notice_goes_with_the_page_it_came_with() {
    let mut t = showing();
    let job = job_of(&t.include_filter(TAB, &total("5")));
    t.apply(TAB, job, RunUpdate::Event(Event::Notice("WARNING: one".to_owned())));
    assert_eq!(t.notice(), None, "the page of before is still shown");
    t.apply(TAB, job, RunUpdate::Event(Event::Notice("WARNING: two".to_owned())));
    page(&mut t, job, &["1", "2"]);
    assert_eq!(t.notice().as_deref(), Some("WARNING: one (and 1 more)"));
    let job = job_of(&t.next(TAB));
    page(&mut t, job, &["3"]);
    assert_eq!(t.notice(), None);
}
