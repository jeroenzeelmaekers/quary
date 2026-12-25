//! What can be done with the staged edits of the table tab in front: commit them, read them as SQL
//! first, discard them, and find out about a commit that failed or that nobody confirmed.

use quary_core::selection::Selection;
use rune::{LiveRegion, Tx};

use crate::commands::Command;
use crate::grid;
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::commands::on_rows;
use crate::table_tab::edit::{self, Begin};
use crate::workspace::TabAt;

pub const COMMIT: &str = "table.commit";
pub const PREVIEW: &str = "table.preview";
pub const DISCARD: &str = "table.discard";
pub const STOP: &str = "table.stop_commit";
pub const COMPARE: &str = "table.compare";
pub const SHOW_REFUSED: &str = "table.show_refused";
pub const KEEP_MINE: &str = "table.keep_mine";
pub const USE_THEIRS: &str = "table.use_theirs";

const fn command(
    id: &'static str,
    title: &'static str,
    default_keys: &'static str,
    enabled: fn(&AppState) -> bool,
    run: fn(&mut AppState, &mut Tx),
) -> Command {
    Command {
        id,
        title,
        category: "Table",
        default_keys,
        enabled,
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    command(
        COMMIT,
        "Commit Changes",
        "mod+s",
        |s| on_rows(s).is_some_and(TableTab::can_commit),
        |s, tx| {
            if let Some(at) = in_front(s) {
                commit(s, at, tx);
            }
        },
    ),
    command(
        PREVIEW,
        "Preview Changes…",
        "mod+shift+p",
        |s| on_rows(s).is_some_and(TableTab::can_commit),
        |s, tx| {
            let Some(at) = in_front(s) else { return };
            let opened = active_mut(s).map_or(Ok(()), TableTab::open_preview);
            if let Err(why) = opened {
                refuse(s, at, why, tx);
            }
        },
    ),
    command(
        DISCARD,
        "Discard Changes…",
        "mod+shift+backspace",
        |s| on_rows(s).is_some_and(TableTab::can_discard),
        |s, _| {
            if let Some(table) = active_mut(s) {
                table.ask_discard();
            }
        },
    ),
    command(
        STOP,
        "Stop Commit",
        "",
        |s| active(s).is_some_and(TableTab::waits_for_commit) && missing(s, STOP).is_none(),
        |s, _| {
            if let Some(w) = s.current_mut()
                && let Some(id) = w.active_tab
            {
                w.stop_commit(id);
            }
        },
    ),
    command(
        COMPARE,
        "Compare Rows",
        "",
        |s| on_rows(s).is_some_and(TableTab::can_compare),
        |s, tx| {
            let mut refused = None;
            if let Some(w) = s.current_mut() {
                w.active_table_do(|table, tab| {
                    table.compare(tab).unwrap_or_else(|why| {
                        refused = Some(why);
                        Vec::new()
                    })
                });
            }
            if let Some(why) = refused {
                tx.announce(why, LiveRegion::Polite);
            }
        },
    ),
    command(
        SHOW_REFUSED,
        "Show Refused Row",
        "",
        |s| on_rows(s).is_some_and(|table| table.failed_place().is_some()),
        show_refused,
    ),
    command(
        KEEP_MINE,
        "Keep My Edit",
        "",
        |s| on_rows(s).is_some_and(TableTab::can_keep_mine),
        |s, tx| {
            if let Some(w) = s.current_mut() {
                w.active_table_do(TableTab::keep_mine);
            }
            focus_grid(s, tx);
        },
    ),
    command(
        USE_THEIRS,
        "Use Theirs",
        "",
        |s| on_rows(s).is_some_and(TableTab::can_use_theirs),
        |s, tx| {
            let mut refused = None;
            if let Some(w) = s.current_mut() {
                w.active_table_do(|table, tab| {
                    table.use_theirs(tab).unwrap_or_else(|why| {
                        refused = Some(why);
                        Vec::new()
                    })
                });
            }
            if let Some(why) = refused {
                tx.announce(why, LiveRegion::Polite);
            }
            focus_grid(s, tx);
        },
    ),
];

/// Why the database cannot do what `id` asks.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    (id == STOP).then(|| s.current()?.cannot_stop()).flatten()
}

fn active(s: &AppState) -> Option<&TableTab> {
    s.current()?.active_table()
}

fn active_mut(s: &mut AppState) -> Option<&mut TableTab> {
    s.current_mut()?.active_table_mut()
}

fn in_front(s: &AppState) -> Option<TabAt> {
    let w = s.current()?;
    Some(TabAt {
        workspace: w.id,
        tab: w.active_tab?,
    })
}

/// Commits the edits of the table tab at `at`, or says why nothing was sent.
pub fn commit(s: &mut AppState, at: TabAt, tx: &mut Tx) {
    let Some(w) = s.workspace_mut(at.workspace) else {
        return;
    };
    if let Err(why) = w.request_commit(at.tab) {
        refuse(s, at, why, tx);
    }
}

/// Says why nothing was sent. When that is a text a cell refuses, its editor is still open and gets
/// the focus back.
fn refuse(s: &mut AppState, at: TabAt, why: String, tx: &mut Tx) {
    let table = s.tab(at).and_then(|tab| tab.as_table());
    if table.is_some_and(|table| table.editing().is_some()) {
        edit::begin(s, at, Begin::Value, tx);
    } else {
        tx.announce(why, LiveRegion::Assertive);
    }
}

/// Gives the grid the focus, in place of a button that went away.
fn focus_grid(s: &AppState, tx: &mut Tx) {
    if let Some(layout) = active(s).and_then(|table| table.ui.layout()) {
        tx.focus(layout.key(), false);
    }
}

/// Selects what the last commit failed on, and scrolls to it.
fn show_refused(s: &mut AppState, tx: &mut Tx) {
    if grid::active(s).is_some_and(|at| edit::says_it_stays_open(s, at, tx)) {
        return;
    }
    let Some(table) = active_mut(s) else { return };
    let Some(cell) = table.failed_cell() else { return };
    table.ui.select(Selection::cell(cell));
    if let Some(layout) = table.ui.layout() {
        layout.scroll_to(cell, tx);
        tx.focus(layout.key(), false);
    }
}
