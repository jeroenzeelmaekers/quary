//! What a query tab can be asked to do: run its SQL, or stop the run in flight.

use quary_core::grid::Status;

use crate::commands::Command;
use crate::state::AppState;

pub const RUN: &str = "query.run";
pub const STOP: &str = "query.stop";

pub const COMMANDS: &[Command] = &[
    Command {
        id: RUN,
        title: "Run",
        category: "Query",
        default_keys: "mod+enter, mod+r",
        enabled: |s| s.current().is_some_and(|w| w.active_query().is_some()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.run_active();
            }
        },
    },
    Command {
        id: STOP,
        title: "Stop",
        category: "Query",
        default_keys: "mod+period",
        enabled: running,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.cancel_active();
            }
        },
    },
];

fn running(s: &AppState) -> bool {
    s.current()
        .and_then(|w| w.active_query())
        .is_some_and(|q| q.grid.status == Status::Loading)
}
