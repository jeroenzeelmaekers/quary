//! What a query tab can be asked to do: run the statement under the caret, the whole script or
//! the selection, or stop the run in flight.

use quary_core::split::RunScope;

use crate::commands::Command;
use crate::state::AppState;

use super::QueryTab;

pub const RUN: &str = "query.run";
pub const RUN_ALL: &str = "query.run_all";
pub const RUN_SELECTION: &str = "query.run_selection";
pub const STOP: &str = "query.stop";

pub const COMMANDS: &[Command] = &[
    Command {
        id: RUN,
        title: "Run",
        category: "Query",
        default_keys: "mod+enter, mod+r",
        enabled: |s| active(s).is_some(),
        run: |s, _| run(s, RunScope::Current),
    },
    Command {
        id: RUN_ALL,
        title: "Run All",
        category: "Query",
        default_keys: "mod+shift+enter",
        enabled: |s| active(s).is_some(),
        run: |s, _| run(s, RunScope::All),
    },
    Command {
        id: RUN_SELECTION,
        title: "Run Selection",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(QueryTab::has_selection),
        run: |s, _| run(s, RunScope::Selection),
    },
    Command {
        id: STOP,
        title: "Stop",
        category: "Query",
        default_keys: "mod+period",
        enabled: |s| active(s).is_some_and(QueryTab::is_running),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.cancel_active();
            }
        },
    },
];

fn active(s: &AppState) -> Option<&QueryTab> {
    s.current()?.active_query()
}

fn run(s: &mut AppState, scope: RunScope) {
    if let Some(w) = s.current_mut() {
        w.run_active(scope);
    }
}

/// Whether the command `id` is one of the query tab's, which its editor takes before the keys
/// it would type.
pub fn is_query_command(id: &str) -> bool {
    COMMANDS.iter().any(|c| c.id == id)
}
