//! The history panel's headless scenes, over made-up entries at fixed times.

use quary_core::connection::Timestamp;
use quary_core::history::Entry;
use rune::TextEdit;

use crate::workspace::Workspace;

use super::listing::Clock;
use super::{Journal, Panel};

/// 14:45 on Thursday 12 March 2026, in UTC.
const NOW: u64 = 1_773_326_700_000;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

fn entry(before: u64, sql: &str, took_ms: u64, rows: Option<u64>) -> Entry {
    Entry {
        at: Timestamp::from_unix_millis(NOW - before),
        sql: sql.to_owned(),
        database: Some("demo".to_owned()),
        took_ms,
        rows,
        error: None,
        cancelled: false,
    }
}

fn entries() -> Vec<Entry> {
    vec![
        entry(
            100 * DAY,
            "CREATE INDEX orders_status_idx ON orders (status)",
            2_340,
            None,
        ),
        entry(
            6 * DAY,
            "SELECT * FROM customers WHERE email LIKE '%@example.com'",
            31,
            Some(1_204),
        ),
        entry(DAY + 3 * HOUR, "VACUUM ANALYZE order_lines", 8_120, None),
        entry(
            DAY + 2 * HOUR,
            "UPDATE orders SET status = 'shipped' WHERE id = 4211",
            4,
            Some(1),
        ),
        Entry {
            cancelled: true,
            ..entry(2 * HOUR, "SELECT * FROM events, order_lines", 12_600, None)
        },
        Entry {
            error: Some("relation \"order_line\" does not exist".to_owned()),
            ..entry(40 * MINUTE, "SELECT * FROM order_line", 2, None)
        },
        entry(
            12 * MINUTE,
            "SELECT status, count(*)\nFROM orders\nGROUP BY status\nORDER BY 2 DESC",
            18,
            Some(5),
        ),
        entry(3 * MINUTE, "SELECT * FROM products WHERE note IS NULL", 12, Some(480)),
    ]
}

/// The panel open over `entries`, beside an empty query tab.
fn open(w: &mut Workspace, entries: Vec<Entry>) {
    w.open_query_tab();
    let journal = Journal::in_memory();
    for entry in entries {
        journal.record(entry);
    }
    let mut panel = Panel::new(journal);
    panel.clock = Clock::Stopped(NOW);
    panel.pane.set_open(true);
    panel.search.focused = true;
    w.history = panel;
}

/// Statements of today, yesterday and before, one failed and one stopped.
pub fn populated(w: &mut Workspace) {
    open(w, entries());
}

/// The entries whose SQL holds the words searched for.
pub fn searching(w: &mut Workspace) {
    populated(w);
    w.history.search = TextEdit::new("orders status");
    w.history.search.focused = true;
}

/// Nothing ran yet.
pub fn empty(w: &mut Workspace) {
    open(w, Vec::new());
}

/// Clearing the history asks first.
pub fn clearing(w: &mut Workspace) {
    populated(w);
    w.history.clearing = true;
}
