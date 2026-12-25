//! The states of a definition's tab the headless scenes show, on a demo workspace. The demo has no
//! server that changes or refuses a definition, so the scenes answer the runs themselves.

use quary_core::driver::Event;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{DefinitionTarget, SchemaObject};
use quary_core::split::{Flavor, RunScope};
use rune::TextEdit;

use crate::session::{Concern, DefinitionUpdate, Held, RunUpdate};
use crate::workspace::Workspace;

fn order_total() -> DefinitionTarget {
    DefinitionTarget::Object(SchemaObject {
        object: ObjectRef::new(Some("public"), "order_total"),
        kind: ObjectKind::Function,
        estimated_rows: None,
        comment: None,
        arguments: Some("bigint".to_owned()),
        returns: Some("numeric".to_owned()),
    })
}

/// Opens the function with `from` in its text changed to `to`, runs it and answers with `updates`.
fn edited(w: &mut Workspace, from: &str, to: &str, updates: Vec<RunUpdate>) {
    w.open_definition(order_total());
    let Some(tab) = w.active_tab else { return };
    let Some(q) = w.active_query_mut() else { return };
    q.sql = TextEdit::new(q.sql.text.replace(from, to));
    let Some(job) = q.start(tab, RunScope::All, Flavor::Postgres).map(|run| run.job) else {
        return;
    };
    for update in updates {
        q.apply(job, update);
    }
    q.apply(job, RunUpdate::Ended(Ok(())));
}

/// A function's definition, as it opens.
pub fn opened(w: &mut Workspace) {
    w.open_definition(order_total());
}

/// A save held back: someone else changed the function, and the edited text has no schema.
pub fn changed(w: &mut Workspace) {
    let held = Held {
        concerns: vec![Concern::Changed, Concern::Another],
        seen: vec![Some("CREATE OR REPLACE FUNCTION public.order_total(bigint)".to_owned())],
    };
    let updates = vec![RunUpdate::Definition(DefinitionUpdate::Held(held))];
    edited(w, "public.order_total", "order_total", updates);
}

/// A save held back because it is the first on a new connection.
pub fn reconnected(w: &mut Workspace) {
    let held = Held {
        concerns: vec![Concern::Reconnected],
        seen: Vec::new(),
    };
    let updates = vec![RunUpdate::Definition(DefinitionUpdate::Held(held))];
    edited(w, "numeric", "numeric(12, 2)", updates);
}

/// The server refused a new return type.
pub fn refused(w: &mut Workspace) {
    let error = DbError {
        sqlstate: Some("42P13".into()),
        hint: Some("Use DROP FUNCTION order_total(bigint) first.".into()),
        ..DbError::new("cannot change return type of existing function")
    };
    let updates = vec![
        RunUpdate::Event(Event::Statement(0)),
        RunUpdate::Event(Event::Failed(error)),
        RunUpdate::Definition(DefinitionUpdate::Refused),
    ];
    edited(w, "RETURNS numeric", "RETURNS text", updates);
}

/// The template of a new view.
pub fn new(w: &mut Workspace) {
    w.new_definition(ObjectKind::View);
}
