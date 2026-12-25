//! What the structure side of a table tab can be asked to do.

use quary_core::schema::DefinitionTarget;

use crate::commands::Command;
use crate::state::AppState;

use super::super::TableTab;
use super::super::commands::active;

pub const SHOW: &str = "structure.show";
pub const SHOW_DATA: &str = "structure.show_data";
pub const REFRESH: &str = "structure.refresh";
pub const COPY_CREATE: &str = "structure.copy_create";
pub const EDIT_DEFINITION: &str = "structure.edit_definition";
pub const EDIT_TRIGGER: &str = "structure.edit_trigger";

/// `super` rather than `mod` in the first two: it is ⌘ on a Mac too, and off it ⌃ and `mod` are
/// one key, which would leave them the keys of Next Page and Previous Page.
pub const COMMANDS: &[Command] = &[
    Command {
        id: SHOW,
        title: "Show Structure",
        category: "Table",
        default_keys: "ctrl+super+]",
        enabled: |s| active(s).is_some_and(|t| !t.shows_structure()),
        run: |s, _| act(s, TableTab::show_structure),
    },
    Command {
        id: SHOW_DATA,
        title: "Show Data",
        category: "Table",
        default_keys: "ctrl+super+[",
        enabled: |s| active(s).is_some_and(TableTab::shows_structure),
        run: |s, _| {
            act(s, |t, _| {
                t.show_data();
                None
            })
        },
    },
    Command {
        id: REFRESH,
        title: "Refresh Structure",
        category: "Table",
        default_keys: "mod+r",
        enabled: |s| active(s).is_some_and(TableTab::shows_structure),
        run: |s, _| act(s, TableTab::refresh_structure),
    },
    Command {
        id: COPY_CREATE,
        title: "Copy CREATE Statement",
        category: "Table",
        default_keys: "",
        enabled: |s| active(s).and_then(TableTab::create_sql).is_some(),
        run: |s, tx| {
            if let Some(sql) = active(s).and_then(TableTab::create_sql) {
                tx.copy(sql.to_owned());
            }
        },
    },
    Command {
        id: EDIT_DEFINITION,
        title: "Edit Definition",
        category: "Table",
        default_keys: "",
        enabled: |s| active(s).and_then(TableTab::view_target).is_some(),
        run: |s, _| edit(s, TableTab::view_target),
    },
    Command {
        id: EDIT_TRIGGER,
        title: "Edit Selected Trigger",
        category: "Table",
        default_keys: "",
        enabled: |s| active(s).and_then(TableTab::trigger_target).is_some(),
        run: |s, _| edit(s, TableTab::trigger_target),
    },
];

fn edit(s: &mut AppState, target: fn(&TableTab) -> Option<DefinitionTarget>) {
    if let Some(target) = active(s).and_then(target)
        && let Some(w) = s.current_mut()
    {
        w.open_definition(target);
    }
}

fn act(
    s: &mut AppState,
    act: impl FnOnce(&mut TableTab, crate::workspace::TabId) -> Option<crate::session::DetailsJob>,
) {
    if let Some(w) = s.current_mut() {
        w.active_structure_do(act);
    }
}
