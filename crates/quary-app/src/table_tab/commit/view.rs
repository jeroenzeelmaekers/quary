//! What a table tab shows of its commits: the line over the bottom bar, and the sheets with the SQL
//! and with the edits to discard.

use rune::{El, LiveRegion};

use crate::commands;
use crate::commit::{DiscardSheet, PreviewSheet, Strip};
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::edit::after_edits;
use crate::table_tab::structure::SHOW_DATA;
use crate::table_tab::view::command_button;
use crate::ui::Theme;
use crate::workspace::{Tab, TabAt};

use super::commands::{COMPARE, DISCARD, KEEP_MINE, SHOW_REFUSED, STOP, USE_THEIRS, commit};
use super::{Sheet, rows_label};

fn table_mut(s: &mut AppState, at: TabAt) -> Option<&mut TableTab> {
    s.tab_mut(at).and_then(Tab::as_table_mut)
}

/// The line that says how the commit in flight or the last one goes, with what can be done about it.
/// That takes the rows, so on the structure side a button brings them back.
pub fn strip(s: &AppState, tt: &TableTab, t: &Theme) -> Option<El> {
    let line = tt.commit_line()?;
    let failure = tt.commits.flow.failure().into_iter();
    let details = failure.flat_map(|failure| failure.details.clone());
    let button = |id, title: &str| command_button(s, id, title, t);
    let mut buttons = Vec::new();
    if tt.waits_for_commit() {
        let stop = button(STOP, "Stop");
        buttons.push(match commands::missing(s, STOP) {
            Some(why) => stop.help(why),
            None => stop,
        });
    }
    let on_structure = tt.shows_structure();
    if on_structure {
        buttons.push(button(SHOW_DATA, "Show Data"));
    }
    if !on_structure && tt.failed_place().is_some() {
        buttons.push(button(SHOW_REFUSED, "Show Row"));
    }
    if !on_structure && tt.can_keep_mine() {
        buttons.push(button(KEEP_MINE, "Keep My Edit"));
    }
    if !on_structure && tt.can_use_theirs() {
        buttons.push(button(USE_THEIRS, tt.theirs_title()));
    }
    if !on_structure && tt.can_compare() {
        buttons.push(button(COMPARE, "Compare Rows"));
    }
    if !on_structure && !tt.waits_for_commit() {
        buttons.push(button(DISCARD, "Discard…"));
    }
    let strip = Strip {
        name: "commit",
        line,
        details: tt.clash_lines().into_iter().chain(details).collect(),
        is_waiting: tt.waits_for_commit(),
        buttons,
        is_crowded: !on_structure && tt.can_use_theirs(),
    };
    Some(strip.build(t))
}

fn close(s: &mut AppState, at: TabAt) {
    if let Some(table) = table_mut(s, at) {
        table.close_sheet();
    }
}

/// The sheet open over the table tab at `at`, if any, into `layer`.
pub fn sheet(tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    match &tt.commits.sheet {
        Some(Sheet::Preview(preview)) => PreviewSheet {
            name: "preview",
            title: "Preview Changes",
            also: tt.deletes_also(),
            at,
            find: |s, at| table_mut(s, at)?.preview_mut(),
            close,
            commit,
        }
        .show(preview, t, layer),
        Some(Sheet::Discard { error }) => discard_sheet(tt, error.clone(), at).show(t, layer),
        None => {}
    }
}

fn discard_sheet(tt: &TableTab, error: Option<String>, at: TabAt) -> DiscardSheet {
    let rows = tt.edited_rows();
    let items = tt.listed_rows();
    let more = rows.saturating_sub(items.len());
    DiscardSheet {
        name: "discard",
        title: if rows == 0 {
            "Discard the open edit?".to_owned()
        } else {
            format!("Discard the changes to {}?", rows_label(rows))
        },
        description: if tt.is_commit_unconfirmed() {
            "The last commit may have saved them already. Discarding only drops them here and reads the page again."
        } else {
            "They were not committed and cannot be brought back. Revert takes back a single row."
        },
        error,
        items,
        more: (more > 0).then(|| format!("And {} more", rows_label(more))),
        is_locked: tt.commits.flow.locked().is_some(),
        at,
        revert: |s, at, id, tx| {
            let table = table_mut(s, at)?;
            tx.announce(table.revert_listed(id)?, LiveRegion::Polite);
            let is_open = table.has_sheet();
            after_edits(s, tx);
            Some(is_open)
        },
        close,
        discard: |s, at, tx| {
            if let Some(w) = s.workspace_mut(at.workspace) {
                w.table_do(at.tab, TableTab::discard);
            }
            after_edits(s, tx);
        },
    }
}
