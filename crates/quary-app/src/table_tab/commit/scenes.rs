//! The states of a commit the headless scenes show, set up on a demo whose active tab is a table on
//! its first page. The server's replies are generated here.

use quary_core::changes::{ApplyError, CommitError};
use quary_core::error::{DbError, ErrorPlace};
use quary_core::selection::CellAt;

use crate::session::TabJob;
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::edit::{Begin, Then};
use crate::workspace::TabId;

fn typed(table: &mut TableTab, at: CellAt, text: &str) {
    if table.edit_cell(at, Begin::Typed(text.to_owned())).is_ok() {
        let _ = table.finish_edit(Then::Stay);
    }
}

fn on_table(s: &mut AppState, change: impl FnOnce(&mut TableTab, TabId)) {
    let Some(w) = s.current_mut() else { return };
    let Some(tab) = w.active_tab else { return };
    if let Some(table) = w.active_table_mut() {
        change(table, tab);
    }
}

/// Two rows of the page shown with edits, and one of the page after it.
fn edited(s: &mut AppState) {
    if let Some(w) = s.current_mut() {
        w.active_table_do(TableTab::next);
        if let Some(table) = w.active_table_mut() {
            typed(table, CellAt::new(5, 4), "3");
        }
        w.active_table_do(TableTab::previous);
    }
    on_table(s, |table, _| {
        typed(table, CellAt::new(2, 4), "12");
        typed(table, CellAt::new(4, 3), "Standing desk, walnut");
        typed(table, CellAt::new(4, 4), "2");
    });
}

/// Sends the edits, and returns the job the server is to answer.
fn sent(table: &mut TableTab, tab: TabId) -> Option<u64> {
    let jobs = table.start_commit(tab).ok()?;
    jobs.iter().find_map(|job| match job {
        TabJob::Apply(apply) => Some(apply.job),
        _ => None,
    })
}

fn answered(s: &mut AppState, error: ApplyError) {
    edited(s);
    on_table(s, |table, tab| {
        if let Some(job) = sent(table, tab) {
            table.applied(tab, job, Err(CommitError::Failed(error)));
        }
    });
}

/// The SQL of the edits, before they are committed.
pub fn preview(s: &mut AppState) {
    edited(s);
    on_table(s, |table, _| {
        let _ = table.open_preview();
    });
}

/// The edits on this page and on another, before they are dropped.
pub fn discard(s: &mut AppState) {
    edited(s);
    on_table(s, |table, _| table.ask_discard());
}

/// The server has not answered yet.
pub fn running(s: &mut AppState) {
    edited(s);
    on_table(s, |table, tab| {
        let _ = table.start_commit(tab);
    });
}

/// The server refused a value of one of the rows.
pub fn refused(s: &mut AppState) {
    let error = DbError {
        sqlstate: Some("22001".to_owned()),
        hint: Some("Shorten the name of the product.".to_owned()),
        ..DbError::new("value too long for type character varying(20)")
    }
    .with_place(ErrorPlace {
        column: Some("product".to_owned()),
        ..ErrorPlace::default()
    });
    answered(
        s,
        ApplyError::Refused {
            index: 2,
            error: Box::new(error),
            updates_wait: false,
        },
    );
}

/// Someone else changed one of the rows meanwhile.
pub fn conflict(s: &mut AppState) {
    edited(s);
    on_table(s, |table, tab| {
        let Ok(jobs) = table.start_commit(tab) else { return };
        let Some(TabJob::Apply(apply)) = jobs.first() else {
            return;
        };
        let Some(mut theirs) = table.grid.row(4).map(|row| row.to_vec()) else {
            return;
        };
        let index = 2;
        let Some(statement) = apply.commit.statements.get(index) else {
            return;
        };
        let missed = ApplyError::WrongRowCount {
            index,
            change: statement.change.clone(),
            rows: 0,
            expected: 1,
        };
        for (column, value) in [(3, "Standing desk, oak"), (4, "5")] {
            if let Some(held) = theirs.get_mut(column) {
                *held = Some(value.into());
            }
        }
        for job in table.applied(tab, apply.job, Err(CommitError::Failed(missed))) {
            if let TabJob::Look(look) = job {
                table.looked(look.job, Ok(Some(theirs.clone().into())));
            }
        }
    });
}

/// The connection dropped before the server confirmed the commit.
pub fn unknown(s: &mut AppState) {
    answered(s, ApplyError::Unconfirmed(Box::new(DbError::new("connection closed"))));
}

/// Closing the tab of a table with edits asks what to do with them.
pub fn close(s: &mut AppState) {
    edited(s);
    if let Some(w) = s.current_mut()
        && let Some(id) = w.active_tab
    {
        w.request_close(id);
    }
}
