//! What a table tab can be asked to do: move between pages, load the page again, count the rows,
//! stop either, hand its SQL on, and stop being a preview.

use crate::commands::Command;
use crate::state::AppState;

use super::{TableTab, commit, edit};

pub const NEXT: &str = "table.next_page";
pub const PREVIOUS: &str = "table.previous_page";
pub const REFRESH: &str = "table.refresh";
pub const STOP: &str = "table.stop";
pub const COUNT: &str = "table.count";
pub const STOP_COUNT: &str = "table.stop_count";
pub const COPY_SQL: &str = "table.copy_sql";
pub const OPEN_SQL: &str = "table.open_sql";
pub const KEEP: &str = "table.keep_open";

pub const COMMANDS: &[Command] = &[
    Command {
        id: PREVIOUS,
        title: "Previous Page",
        category: "Table",
        default_keys: "mod+[",
        enabled: |s| on_rows(s).is_some_and(TableTab::can_go_previous),
        run: |s, _| act(s, TableTab::previous),
    },
    Command {
        id: NEXT,
        title: "Next Page",
        category: "Table",
        default_keys: "mod+]",
        enabled: |s| on_rows(s).is_some_and(TableTab::can_go_next),
        run: |s, _| act(s, TableTab::next),
    },
    Command {
        id: REFRESH,
        title: "Refresh Rows",
        category: "Table",
        default_keys: "mod+r",
        enabled: |s| on_rows(s).is_some(),
        run: |s, _| act(s, TableTab::refresh),
    },
    Command {
        id: STOP,
        title: "Stop Loading",
        category: "Table",
        default_keys: "mod+period",
        enabled: |s| on_rows(s).is_some_and(TableTab::is_loading) && missing(s, STOP).is_none(),
        run: |s, _| {
            act(s, |t, _| {
                t.stop_loading();
                Vec::new()
            })
        },
    },
    Command {
        id: COUNT,
        title: "Count Rows",
        category: "Table",
        default_keys: "",
        enabled: |s| on_rows(s).is_some_and(|t| t.has_page() && !t.is_counting()),
        run: |s, _| act(s, |t, tab| t.count(tab).into_iter().collect()),
    },
    Command {
        id: STOP_COUNT,
        title: "Stop Counting",
        category: "Table",
        default_keys: "",
        enabled: |s| active(s).is_some_and(TableTab::is_counting) && missing(s, STOP_COUNT).is_none(),
        run: |s, _| {
            act(s, |t, _| {
                t.stop_count();
                Vec::new()
            })
        },
    },
    Command {
        id: COPY_SQL,
        title: "Copy Page SQL",
        category: "Table",
        default_keys: "",
        enabled: |s| on_rows(s).and_then(TableTab::sql).is_some(),
        run: |s, tx| {
            if let Some(sql) = active(s).and_then(TableTab::sql) {
                tx.copy(sql);
            }
        },
    },
    Command {
        id: OPEN_SQL,
        title: "Open SQL in Query Tab",
        category: "Table",
        default_keys: "",
        enabled: |s| on_rows(s).and_then(TableTab::sql).is_some(),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.open_table_sql();
            }
        },
    },
    Command {
        id: KEEP,
        title: "Keep Tab Open",
        category: "File",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|t| t.preview),
        run: |s, _| {
            if let Some(w) = s.current_mut()
                && let Some(id) = w.active_tab
            {
                w.keep_tab(id);
            }
        },
    },
];

/// Why the database cannot do what `id` asks.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    match id {
        STOP | STOP_COUNT => s.current()?.cannot_stop(),
        _ => commit::missing(s, id).or_else(|| edit::missing(s, id)),
    }
}

pub(super) fn active(s: &AppState) -> Option<&TableTab> {
    s.current()?.active_table()
}

/// The active table tab while it shows its rows, not its structure.
pub(super) fn on_rows(s: &AppState) -> Option<&TableTab> {
    active(s).filter(|table| !table.shows_structure())
}

fn act(s: &mut AppState, act: impl FnOnce(&mut TableTab, crate::workspace::TabId) -> Vec<crate::session::TabJob>) {
    if let Some(w) = s.current_mut() {
        w.active_table_do(act);
    }
}
