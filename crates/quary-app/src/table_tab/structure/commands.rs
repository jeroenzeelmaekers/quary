//! What the structure side of a table tab can be asked to do.

use crate::commands::Command;
use crate::state::AppState;

use super::super::TableTab;
use super::super::commands::active;

pub const SHOW: &str = "structure.show";
pub const SHOW_DATA: &str = "structure.show_data";
pub const REFRESH: &str = "structure.refresh";
pub const COPY_CREATE: &str = "structure.copy_create";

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
];

fn act(
    s: &mut AppState,
    act: impl FnOnce(&mut TableTab, crate::workspace::TabId) -> Option<crate::session::DetailsJob>,
) {
    if let Some(w) = s.current_mut() {
        w.active_structure_do(act);
    }
}
