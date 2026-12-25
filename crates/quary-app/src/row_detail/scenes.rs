//! The states of the row detail panel the headless scenes show.

use quary_core::driver::{Event, Finish};
use quary_core::grid::{Column, Row};
use quary_core::selection::{CellAt, Selection};
use quary_core::split::{Flavor, RunScope};
use quary_core::type_class::TypeClass;
use rune::TextEdit;

use crate::grid;
use crate::session::RunUpdate;
use crate::state::AppState;
use crate::workspace::Workspace;

use super::open;

/// An order line with a note and a discount, which most have not, among its fourteen columns.
const WIDE_ROW: usize = 18;

const PROFILE: &str = r#"{"name":"Ada Lovelace","tags":["analyst","vip"],"address":{"city":"London","floor":null},"active":true,"score":9.50,"orders":[],"note":"Prefers a call before delivery, and a second one when the driver is ten minutes away"}"#;

/// A row of values that each need their own way of showing: laid out JSON, bytes, long text, and
/// the two kinds of nothing.
const VALUES: [(&str, &str, TypeClass, Option<&str>); 7] = [
    (
        "id",
        "uuid",
        TypeClass::Uuid,
        Some("5f0c1c1e-8a0b-4b7e-9d59-0d1a3a7c2b11"),
    ),
    ("active", "bool", TypeClass::Bool, Some("t")),
    ("profile", "jsonb", TypeClass::Json, Some(PROFILE)),
    ("nickname", "text", TypeClass::Text, Some("")),
    ("deleted_at", "timestamptz", TypeClass::DateTime, None),
    (
        "avatar",
        "bytea",
        TypeClass::Binary,
        Some("\\x89504e470d0a1a0a0000000d49484452"),
    ),
    ("score", "numeric", TypeClass::Number, Some("9.50")),
];

fn shown(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        open(w);
    }
}

/// One row of a wide table.
pub fn row(s: &mut AppState) {
    grid::scenes::select(s, Selection::cell(CellAt::new(WIDE_ROW, 3)));
    shown(s);
}

/// Several rows, of which only a summary shows.
pub fn rows(s: &mut AppState) {
    grid::scenes::select(s, Selection::row(2).extended_to(CellAt::new(6, 0)));
    shown(s);
}

/// Nothing selected.
pub fn nothing(s: &mut AppState) {
    shown(s);
}

/// A result of one row, [`VALUES`].
pub fn json(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        answer(w, &VALUES, 1);
    }
    grid::scenes::select(s, Selection::cell(CellAt::new(0, 2)));
    shown(s);
}

/// Shows `rows` rows of `values` as a query's result in a new tab.
pub(super) fn answer(w: &mut Workspace, values: &[(&str, &str, TypeClass, Option<&str>)], rows: usize) {
    let tab = w.open_query_tab();
    let Some(q) = w.active_query_mut() else { return };
    q.sql = TextEdit::new("SELECT * FROM customers WHERE id = 1");
    q.mark_saved();
    let Some(job) = q.start(tab, RunScope::All, Flavor::Postgres).map(|job| job.job) else {
        return;
    };
    let columns = values.iter().enumerate();
    let columns = columns.map(|(i, &(name, ty, class, _))| Column::new(i, name, ty, class));
    let row: Row = values.iter().map(|(.., value)| value.map(Box::from)).collect();
    for event in [
        Event::Statement(0),
        Event::Begin(columns.collect()),
        Event::Rows(vec![row; rows]),
        Event::Finished(Finish::Done(std::time::Duration::from_millis(3))),
    ] {
        q.apply(job, RunUpdate::Event(event));
    }
    q.apply(job, RunUpdate::Ended(Ok(())));
}
