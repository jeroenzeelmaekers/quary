//! What a query tab that holds a definition can be asked to do, and the commands that start one for
//! a new object.

use quary_core::object::ObjectKind;
use quary_core::split::RunScope;

use crate::commands::Command;
use crate::session::{Concern, Held};
use crate::state::AppState;
use crate::workspace::Workspace;

use super::super::QueryTab;
use super::DefinitionTab;

pub const SAVE: &str = "definition.save";
pub const RUN_ANYWAY: &str = "definition.run_anyway";
pub const OPEN_SERVER: &str = "definition.open_server";
pub const LOAD_SERVER: &str = "definition.load_server";
pub const RETRY: &str = "definition.retry";
pub const NEW_VIEW: &str = "definition.new_view";
pub const NEW_FUNCTION: &str = "definition.new_function";

pub const COMMANDS: &[Command] = &[
    Command {
        id: NEW_VIEW,
        title: "New View",
        category: "File",
        default_keys: "",
        enabled: |s| can_create(s, ObjectKind::View),
        run: |s, _| act(s, |w| w.new_definition(ObjectKind::View)),
    },
    Command {
        id: NEW_FUNCTION,
        title: "New Function",
        category: "File",
        default_keys: "",
        enabled: |s| can_create(s, ObjectKind::Function),
        run: |s, _| act(s, |w| w.new_definition(ObjectKind::Function)),
    },
    Command {
        id: SAVE,
        title: "Save Definition to Server",
        category: "File",
        default_keys: "mod+s",
        enabled: |s| active(s).is_some_and(|(q, d)| !d.is_unread() && q.can_start()),
        run: |s, tx| {
            act(s, |w| {
                w.run_active(RunScope::All);
                w.say(tx);
            })
        },
    },
    Command {
        id: RUN_ANYWAY,
        title: "Save Anyway",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|(q, _)| q.can_start() && q.held().is_some_and(Held::waits_for_an_answer)),
        run: |s, tx| {
            act(s, |w| {
                w.run_anyway();
                w.say(tx);
            })
        },
    },
    Command {
        id: OPEN_SERVER,
        title: "Open Server's Version",
        category: "Query",
        default_keys: "",
        enabled: |s| {
            active(s)
                .and_then(|(q, _)| q.held())
                .is_some_and(|held| held.concerns.iter().any(shows_server_version))
        },
        run: |s, _| act(s, Workspace::open_server_definition),
    },
    Command {
        id: LOAD_SERVER,
        title: "Replace Text with Server's Version",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|(q, _)| q.can_reload_definition()),
        run: |s, _| act(s, Workspace::load_server_definition),
    },
    Command {
        id: RETRY,
        title: "Read Definition Again",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|(_, d)| d.error().is_some()),
        run: |s, _| act(s, Workspace::retry_definition),
    },
];

/// Whether the server's own version answers `concern`.
pub fn shows_server_version(concern: &Concern) -> bool {
    matches!(concern, Concern::Changed | Concern::ChangedOrInterrupted)
}

fn active(s: &AppState) -> Option<(&QueryTab, &DefinitionTab)> {
    let query = s.current()?.active_query()?;
    Some((query, query.definition.as_deref()?))
}

fn can_create(s: &AppState, kind: ObjectKind) -> bool {
    s.current().is_some_and(|w| w.conn.is_ready() && w.can_create(kind))
}

fn act(s: &mut AppState, act: impl FnOnce(&mut Workspace)) {
    if let Some(w) = s.current_mut() {
        act(w);
    }
}
