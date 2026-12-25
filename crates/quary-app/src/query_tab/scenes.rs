//! The query tab's headless scenes of a script's run: several result sets, the messages with a
//! notice and a failure, and the place the server pointed at; and of the suggestions under the
//! caret. The server's replies are generated here, so the scenes need no database and never change
//! with the machine.

use std::time::Duration;

use quary_core::driver::{Event, Finish, Transaction};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::ObjectRef;
use quary_core::schema::{ForeignKey, ReferentialAction, TableStructure};
use quary_core::script::OnError;
use quary_core::split::{Flavor, RunScope};
use quary_core::type_class::TypeClass;
use rune::TextEdit;

use crate::session::RunUpdate;
use crate::workspace::Workspace;

use super::{QueryTab, Shown, suggest};

/// Two queries, an update, a block that raises a notice, a query on a table that does not
/// exist, and a query the failure leaves unrun.
const SCRIPT: &str = "SELECT id, name, city FROM customers ORDER BY id LIMIT 3;\n\
UPDATE orders SET status = 'shipped' WHERE id <= 4;\n\
DO $$ BEGIN RAISE NOTICE 'orders shipped: 4'; END $$;\n\
SELECT sku, quantity FROM order_lines WHERE order_id = 2;\n\
SELECT count(*) FROM order_line;\n\
SELECT now();";

/// Where Postgres points in the failing statement: `order_line`, counted in characters from 1.
const MISSING_AT: u32 = 22;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn columns(names: &[(&str, &str, TypeClass)]) -> Vec<Column> {
    names
        .iter()
        .enumerate()
        .map(|(i, (name, ty, class))| Column::new(i, name, ty, *class))
        .collect()
}

fn rows(values: &[&[&str]]) -> Vec<Row> {
    values
        .iter()
        .map(|row| row.iter().map(|v| Some(Box::from(*v))).collect())
        .collect()
}

fn missing() -> DbError {
    DbError {
        position: Some(MISSING_AT),
        sqlstate: Some("42P01".into()),
        ..DbError::new("relation \"order_line\" does not exist")
    }
}

/// What the server answers to each statement of [`SCRIPT`], up to the failure.
fn replies() -> Vec<Event> {
    let number = TypeClass::Number;
    let text = TypeClass::Text;
    vec![
        Event::Statement(0),
        Event::Begin(columns(&[
            ("id", "int4", number),
            ("name", "text", text),
            ("city", "text", text),
        ])),
        Event::Rows(rows(&[
            &["1", "Ada Lovelace", "London"],
            &["2", "Grace Hopper", "Arlington"],
            &["3", "Edsger Dijkstra", "Nuenen"],
        ])),
        Event::Finished(Finish::Done(ms(3))),
        Event::Statement(1),
        Event::Finished(Finish::Changed(4, ms(2))),
        Event::Statement(2),
        Event::Notice("NOTICE: orders shipped: 4".into()),
        Event::Finished(Finish::Changed(0, ms(1))),
        Event::Statement(3),
        Event::Begin(columns(&[("sku", "text", text), ("quantity", "int4", number)])),
        Event::Rows(rows(&[&["DESK-WAL", "1"], &["LAMP-TSK", "2"]])),
        Event::Finished(Finish::Done(ms(2))),
        Event::Statement(4),
        Event::Failed(missing()),
    ]
}

/// Runs [`SCRIPT`] in a new query tab of `w`, answered by [`replies`].
fn ran(w: &mut Workspace) -> Option<&mut QueryTab> {
    let tab = w.open_query_tab();
    let q = w.active_query_mut()?;
    q.sql = TextEdit::new(SCRIPT);
    q.mark_saved();
    let job = q.start(tab, RunScope::All, Flavor::Postgres)?.job;
    for event in replies() {
        q.apply(job, RunUpdate::Event(event));
    }
    q.apply(job, RunUpdate::Ended(Ok(())));
    Some(q)
}

/// The script ran: its second result set is on screen, among the tabs of the others.
pub fn results(w: &mut Workspace) {
    let Some(q) = ran(w) else { return };
    if let Some(second) = q.output.sets.get(1).map(|set| set.id) {
        q.output.show(Shown::Result(second));
    }
    if let Some(first) = q.output.sets.first_mut() {
        first.pinned = true;
    }
}

/// The script's messages: what each statement did, the notice, the failure and the statement it
/// left unrun, with the failure marked in the editor.
pub fn messages(w: &mut Workspace) {
    ran(w);
}

/// A selection in the middle of a script, after multibyte text, failed: the caret stands where
/// the server pointed.
pub fn error_position(w: &mut Workspace) {
    let tab = w.open_query_tab();
    let Some(q) = w.active_query_mut() else { return };
    let script = "-- Bestellingen per café, één regel per klant\n\
SELECT 'café' AS plek, count(*) FROM orders;\n\
SELECT 'één' AS label,\n       totaal / aantal AS gemiddeld\nFROM order_totals;\n\
SELECT 1;";
    q.sql = TextEdit::new(script);
    q.mark_saved();
    let from = script.find("SELECT 'één'").unwrap_or(0);
    let to = script.find("SELECT 1").unwrap_or(script.len());
    q.sql.set_selection(from, to);
    let Some(job) = q.start(tab, RunScope::Selection, Flavor::Postgres) else {
        return;
    };
    let error = DbError {
        position: Some(31),
        sqlstate: Some("42703".into()),
        hint: Some("Perhaps you meant to reference the column \"order_totals.total\".".into()),
        ..DbError::new("column \"totaal\" does not exist")
    };
    q.apply(job.job, RunUpdate::Event(Event::Statement(0)));
    q.apply(job.job, RunUpdate::Event(Event::Failed(error)));
    q.apply(job.job, RunUpdate::Ended(Ok(())));
    q.jump_to_error();
}

/// A script that goes on after a failure: its `COMMIT` of the failed transaction rolled back,
/// and the transaction it began after that is still open.
const TRANSACTION: &str = "BEGIN;\n\
INSERT INTO orders (customer_id, status) VALUES (7, 'pending');\n\
SELECT nope FROM orders;\n\
COMMIT;\n\
BEGIN;\n\
UPDATE orders SET status = 'packed' WHERE customer_id = 7;";

pub fn transaction(w: &mut Workspace) {
    let tab = w.open_query_tab();
    let Some(q) = w.active_query_mut() else { return };
    q.sql = TextEdit::new(TRANSACTION);
    q.mark_saved();
    q.on_error = OnError::Continue;
    let Some(job) = q.start(tab, RunScope::All, Flavor::Postgres) else {
        return;
    };
    let missing = DbError {
        position: Some(8),
        sqlstate: Some("42703".into()),
        ..DbError::new("column \"nope\" does not exist")
    };
    let replies = [
        Event::Statement(0),
        Event::Transaction(Transaction::Open),
        Event::Finished(Finish::Changed(0, ms(1))),
        Event::Statement(1),
        Event::Transaction(Transaction::Open),
        Event::Finished(Finish::Changed(1, ms(2))),
        Event::Statement(2),
        Event::Transaction(Transaction::Failed),
        Event::Failed(missing),
        Event::Statement(3),
        Event::Transaction(Transaction::Idle),
        Event::Finished(Finish::RolledBack(ms(1))),
        Event::Statement(4),
        Event::Transaction(Transaction::Open),
        Event::Finished(Finish::Changed(0, ms(1))),
        Event::Statement(5),
        Event::Transaction(Transaction::Open),
        Event::Finished(Finish::Changed(3, ms(2))),
    ];
    for event in replies {
        q.apply(job.job, RunUpdate::Event(event));
    }
    q.apply(job.job, RunUpdate::Ended(Ok(())));
}

/// A query tab that holds `sql`, where the user asked for suggestions at byte `caret`.
fn suggesting(w: &mut Workspace, sql: &str, caret: usize) {
    w.open_query_tab();
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new(sql);
        q.mark_saved();
        q.sql.set_caret(caret);
    }
    suggest::ask(w);
}

/// The tables, views and schemas that fit `ord` after `FROM`.
pub fn suggest_tables(w: &mut Workspace) {
    let sql = "SELECT *\nFROM ord";
    suggesting(w, sql, sql.len());
}

/// The columns of the relation behind an alias, in the middle of a statement.
pub fn suggest_columns(w: &mut Workspace) {
    let before = "SELECT o.id, o.";
    suggesting(w, &format!("{before}\nFROM public.orders o"), before.len());
}

/// The condition a foreign key gives a join, before the keywords that may follow.
pub fn suggest_join(w: &mut Workspace) {
    let orders = ObjectRef::new(Some("public"), "orders");
    if let Some(ticket) = w.catalog.load_structure(&orders) {
        let key = ForeignKey {
            name: "orders_customer_id_fkey".to_owned(),
            table: orders.clone(),
            columns: vec!["customer_id".to_owned()],
            referenced_table: ObjectRef::new(Some("public"), "customers"),
            referenced_columns: vec!["id".to_owned()],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        };
        let structure = TableStructure {
            foreign_keys: vec![key],
            ..TableStructure::default()
        };
        w.catalog.store_structure(ticket, &orders, Ok(structure));
    }
    let sql = "SELECT *\nFROM public.orders o\nJOIN public.customers c ";
    suggesting(w, sql, sql.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query_tab::Outcome;
    use crate::source::Source;
    use crate::workspace::WorkspaceId;

    fn workspace() -> Workspace {
        Workspace::new(WorkspaceId(0), Source::demo(), None)
    }

    #[test]
    fn the_script_scene_holds_every_kind_of_outcome() {
        let mut w = workspace();
        messages(&mut w);
        let q = w.active_query().expect("the scene opened a query tab");
        let outcomes: Vec<&Outcome> = q.output.statements.iter().map(|s| &s.outcome).collect();
        assert!(matches!(
            outcomes[..],
            [
                Outcome::Rows { rows: 3, .. },
                Outcome::Affected(4, _),
                Outcome::Ok(_),
                Outcome::Rows { rows: 2, .. },
                Outcome::Failed(_),
                Outcome::Skipped
            ]
        ));
        assert_eq!(q.output.statements[2].notices, ["NOTICE: orders shipped: 4"]);
        let (_, at) = q.error_mark().expect("the failure is marked");
        let at = at.expect("the server gave a position");
        assert!(SCRIPT[at..].starts_with("order_line;"));
        assert_eq!(q.output.shown(), Shown::Messages);
    }

    #[test]
    fn the_transaction_scene_shows_the_rollback_and_the_transaction_left_open() {
        let mut w = workspace();
        transaction(&mut w);
        let q = w.active_query().expect("the scene opened a query tab");
        assert!(matches!(q.output.statements[3].outcome, Outcome::RolledBack(_)));
        assert!(matches!(q.output.statements[5].outcome, Outcome::Affected(3, _)));
        assert_eq!(q.transaction_label(), Some("Transaction open"));
    }

    #[test]
    fn the_error_position_scene_puts_the_caret_on_the_missing_column() {
        let mut w = workspace();
        error_position(&mut w);
        let q = w.active_query().expect("the scene opened a query tab");
        let (caret, _) = q.sql.range();
        assert!(q.sql.text[caret..].starts_with("totaal / aantal"));
    }
}
