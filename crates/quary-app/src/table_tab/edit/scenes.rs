//! The states of editing the headless scenes show, set up on a demo whose active tab is a table
//! on its first page.

use std::ops::Range;
use std::time::Duration;

use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{Event, Finish};
use quary_core::form::Moment;
use quary_core::grid::{Column, Row};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::pasted::Reading;
use quary_core::schema::{ColumnInfo, Key, TableStructure};
use quary_core::selection::{CellAt, Selection};
use quary_core::type_class::TypeClass;

use crate::session::{RunUpdate, TabJob};
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::workspace::TabId;

use super::{Assign, Begin, Then};

fn on_table(s: &mut AppState, change: impl FnOnce(&mut TableTab)) {
    if let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) {
        change(table);
    }
}

fn typed(table: &mut TableTab, at: CellAt, text: &str) {
    if table.edit_cell(at, Begin::Typed(text.to_owned())).is_ok() {
        let _ = table.finish_edit(Then::Stay);
    }
}

fn assigned(table: &mut TableTab, at: CellAt, what: Assign) {
    table.ui.select(Selection::cell(at));
    let _ = table.assign(what);
}

/// The editor open on a cell, with an edit staged on a row above it.
pub fn editing(s: &mut AppState) {
    on_table(s, |table| {
        typed(table, CellAt::new(2, 4), "12");
        let _ = table.edit_cell(CellAt::new(4, 3), Begin::Value);
    });
}

/// Staged edits of every kind: a number, a text, a `NULL`, empty text and a default.
pub fn edited(s: &mut AppState) {
    on_table(s, |table| {
        typed(table, CellAt::new(1, 4), "12");
        typed(table, CellAt::new(3, 3), "Standing desk");
        assigned(table, CellAt::new(4, 5), Assign::Null);
        assigned(table, CellAt::new(6, 2), Assign::Empty);
        assigned(table, CellAt::new(7, 4), Assign::Default);
        table
            .ui
            .select(Selection::cell(CellAt::new(3, 3)).extended_to(CellAt::new(5, 4)));
    });
}

/// A page of ten rows, so that the new rows after it are in sight.
fn on_short_page(s: &mut AppState, change: impl FnOnce(&mut TableTab)) {
    if let Some(w) = s.current_mut() {
        w.active_table_do(|table, tab| table.set_page_size(tab, 10));
    }
    on_table(s, change);
}

fn deleted(table: &mut TableTab, rows: Range<usize>) {
    let first = Selection::row(rows.start);
    table.ui.select(first.extended_to(CellAt::new(rows.end - 1, 0)));
    let _ = table.delete_rows();
}

/// Two new rows, the first with a few values and the second just added.
pub fn rows_added(s: &mut AppState) {
    on_short_page(s, |table| {
        let _ = table.add_row();
        typed(table, CellAt::new(10, 0), "100001");
        typed(table, CellAt::new(10, 3), "Standing desk");
        assigned(table, CellAt::new(10, 4), Assign::Null);
        let _ = table.add_row();
    });
}

/// Rows staged to be deleted, the last ones still selected.
pub fn rows_deleted(s: &mut AppState) {
    on_short_page(s, |table| {
        deleted(table, 7..8);
        deleted(table, 2..5);
    });
}

/// An edited cell, a deleted row, a new one, and a copy of a row that repeats its key.
pub fn rows_mixed(s: &mut AppState) {
    on_short_page(s, |table| {
        typed(table, CellAt::new(1, 4), "12");
        deleted(table, 3..4);
        let _ = table.add_row();
        typed(table, CellAt::new(10, 3), "Standing desk");
        table.ui.select(Selection::row(6));
        let _ = table.duplicate_rows();
    });
}

/// Pastes `text`, as another program copies it, from the cell `at` on.
fn pasted(table: &mut TableTab, at: CellAt, text: &str) {
    table.ui.select(Selection::cell(at));
    if let Ok(target) = table.paste_target() {
        let _ = table.paste(target, Reading::of(text, false));
    }
}

/// Three rows of three cells pasted from a spreadsheet, one of them empty.
pub fn cells_pasted(s: &mut AppState) {
    on_table(s, |table| {
        let text = "Oak desk\t12\t1449.00\nDesk lamp\t24\t1039.95\n\"Cable tray, 60\"\"\"\t36\t\n";
        pasted(table, CellAt::new(2, 3), text);
    });
}

/// A paste refused for the values it has no place for.
pub fn paste_refused(s: &mut AppState) {
    on_table(s, |table| {
        deleted(table, 4..5);
        pasted(table, CellAt::new(2, 0), "100001\t7\n\t7\n100003\t8\n\t9\n");
    });
}

/// A paste of one spreadsheet column whose values hold commas, which could be CSV as well.
pub fn paste_splitting(s: &mut AppState) {
    on_table(s, |table| {
        pasted(table, CellAt::new(2, 3), "Desk, oak\nLamp, brass\nTray, steel\n");
    });
}

/// A paste of more rows than the page has left.
pub fn paste_adding(s: &mut AppState) {
    on_short_page(s, |table| {
        pasted(
            table,
            CellAt::new(8, 3),
            "Standing desk\nDesk lamp\nCable tray\nMonitor arm\n",
        );
    });
}

/// An edit refused on a table whose rows nothing tells apart.
pub fn read_only(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    }
    on_table(s, |table| {
        let _ = table.edit_cell(CellAt::new(3, 3), Begin::Value);
    });
}

/// The columns of the accounts, one for every kind of editor. Only `id` and `name` need a value.
const ACCOUNTS: [(&str, &str, TypeClass); 8] = [
    ("id", "int4", TypeClass::Number),
    ("name", "text", TypeClass::Text),
    ("active", "bool", TypeClass::Bool),
    ("plan", "plan", TypeClass::Enum),
    ("balance", "numeric", TypeClass::Number),
    ("opened_on", "date", TypeClass::DateTime),
    ("seen_at", "timestamptz", TypeClass::DateTime),
    ("token", "uuid", TypeClass::Uuid),
];
const PLANS: [&str; 4] = [
    "free",
    "team",
    "enterprise_with_email_support",
    "enterprise_with_onsite_support",
];

pub(super) const ACTIVE: usize = 2;
pub(super) const PLAN: usize = 3;
pub(super) const BALANCE: usize = 4;
pub(super) const OPENED_ON: usize = 5;
pub(super) const SEEN_AT: usize = 6;
pub(super) const TOKEN: usize = 7;

/// The moment the scenes call now.
const NOW: Moment = Moment {
    year: 2026,
    month: 7,
    day: 4,
    hour: 9,
    minute: 5,
    second: 3,
    offset: 7_200,
};

pub(super) fn accounts_structure() -> TableStructure {
    let columns = ACCOUNTS.map(|(name, ty, class)| ColumnInfo {
        name: name.to_owned(),
        type_name: ty.to_owned(),
        type_class: class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: !["id", "name"].contains(&name),
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: match class {
            TypeClass::Enum => PLANS.map(str::to_owned).to_vec(),
            _ => Vec::new(),
        },
    });
    TableStructure {
        columns: columns.to_vec(),
        primary_key: Some(Key {
            name: "accounts_pkey".to_owned(),
            columns: vec!["id".to_owned()],
        }),
        estimated_rows: Some(3),
        ..TableStructure::default()
    }
}

fn accounts_rows() -> Vec<Row> {
    let row = |values: [Option<&str>; 8]| -> Row { Box::new(values.map(|value| value.map(Box::from))) };
    vec![
        row([
            Some("1"),
            Some("Ada"),
            Some("t"),
            Some("team"),
            Some("120.50"),
            Some("2024-02-29"),
            Some("2026-07-01 12:30:00+02"),
            Some("6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"),
        ]),
        row([
            Some("2"),
            Some("Grace"),
            Some("f"),
            Some("free"),
            Some("0.00"),
            Some("2025-11-08"),
            None,
            Some("0b9d7a52-3c1e-4d6f-8a2b-5e4f3c2d1b0a"),
        ]),
        row([
            Some("3"),
            Some("Alan"),
            None,
            Some("enterprise_with_onsite_support"),
            Some("9400.00"),
            Some("2023-05-17"),
            Some("2026-06-30 08:00:00+02"),
            None,
        ]),
    ]
}

/// The tab `tab` on the table `name`, read whole: its structure, then `rows`. `None` when it asks for
/// anything else.
pub(super) fn read_whole(
    tab: TabId,
    dialect: &'static dyn Dialect,
    name: &str,
    structure: TableStructure,
    rows: Vec<Row>,
) -> Option<TableTab> {
    let object = ObjectRef::new(Some("public"), name);
    let mut table = TableTab::new(ObjectKind::Table, object, dialect, 1_000);
    let columns = structure.columns.iter().enumerate();
    let columns = columns.map(|(i, c)| Column::new(i, &c.name, &c.type_name, c.type_class));
    let columns = columns.collect();
    let jobs = table.open(tab);
    let Some(TabJob::Structure(asked)) = jobs.first() else {
        return None;
    };
    let jobs = table.described(tab, asked.job, Ok(structure));
    let Some(TabJob::Run(page)) = jobs.first() else {
        return None;
    };
    for event in [
        Event::Begin(columns),
        Event::Rows(rows),
        Event::Finished(Finish::Done(Duration::ZERO)),
    ] {
        table.apply(tab, page.job, RunUpdate::Event(event));
    }
    table.apply(tab, page.job, RunUpdate::Ended(Ok(())));
    Some(table)
}

/// The tab `tab` on a table with a column of every type that has an editor of its own, and its three
/// rows.
pub(super) fn accounts(tab: TabId, dialect: &'static dyn Dialect) -> Option<TableTab> {
    read_whole(tab, dialect, "accounts", accounts_structure(), accounts_rows())
}

/// Shows the table `make` reads in a tab called `title`, changed by `change`.
pub(super) fn on_table_of(
    s: &mut AppState,
    title: &str,
    make: fn(TabId, &'static dyn Dialect) -> Option<TableTab>,
    change: impl FnOnce(&mut TableTab, TabId),
) {
    let Some(w) = s.current_mut() else { return };
    w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("public"), "customers"));
    let Some(tab) = w.active_tab else { return };
    let made = make(tab, &AnsiDialect);
    if let Some(tab) = w.active_mut() {
        title.clone_into(&mut tab.title);
    }
    if let (Some(table), Some(made)) = (w.active_table_mut(), made) {
        *table = made;
        change(table, tab);
    }
}

fn on_accounts(s: &mut AppState, change: impl FnOnce(&mut TableTab)) {
    on_table_of(s, "accounts", accounts, |table, _| change(table));
}

/// The editor of a boolean, with the values it can have.
pub fn boolean(s: &mut AppState) {
    on_accounts(s, |table| {
        let _ = table.edit_cell(CellAt::new(1, ACTIVE), Begin::Value);
    });
}

/// The editor of an enum, with the values that hold what was typed, longer than their column.
pub fn choosing(s: &mut AppState) {
    on_accounts(s, |table| {
        let _ = table.edit_cell(CellAt::new(0, PLAN), Begin::Typed("ent".to_owned()));
    });
}

/// A text that is no number, refused, with a date and a time set to now and a UUID staged beside it.
pub fn refused(s: &mut AppState) {
    on_accounts(s, |table| {
        assigned(table, CellAt::new(0, OPENED_ON), Assign::Now(NOW));
        assigned(table, CellAt::new(1, SEEN_AT), Assign::Now(NOW));
        typed(table, CellAt::new(2, TOKEN), "3d2c1b0a-5e4f-4a2b-8d6f-3c1e0b9d7a52");
        typed(table, CellAt::new(1, BALANCE), "12 apples");
    });
}
