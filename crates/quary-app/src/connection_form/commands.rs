//! What the connection form does, as commands: its buttons, Return and the menu bar reach them.

use crate::commands::Command;
use crate::source::no_driver;
use crate::state::AppState;

use super::{ConnectionForm, form};

pub const SAVE: &str = "connection_form.save";
pub const SAVE_AND_CONNECT: &str = "connection_form.save_and_connect";
pub const TEST: &str = "connection_form.test";
pub const STOP_TEST: &str = "connection_form.stop_test";
pub const CANCEL: &str = "connection_form.cancel";

const CATEGORY: &str = "Connection";

pub const COMMANDS: &[Command] = &[
    Command {
        id: SAVE,
        title: "Save Connection",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| open(s).is_some(),
        run: |s, _| super::save(s, false),
    },
    Command {
        id: SAVE_AND_CONNECT,
        title: "Save and Connect",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| open(s).is_some_and(|form| no_driver(form.draft.driver).is_none()),
        run: |s, _| super::save(s, true),
    },
    Command {
        id: TEST,
        title: "Test Connection",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| open(s).is_some_and(|form| !form.testing() && no_driver(form.draft.driver).is_none()),
        run: |s, _| super::test(s),
    },
    Command {
        id: STOP_TEST,
        title: "Stop Testing",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| open(s).is_some_and(ConnectionForm::testing),
        run: |s, _| super::stop_test(s),
    },
    Command {
        id: CANCEL,
        title: "Discard Connection Changes",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| open(s).is_some(),
        run: |s, _| super::discard(s),
    },
];

/// The form, while the welcome window shows it and has focus.
fn open(s: &AppState) -> Option<&ConnectionForm> {
    form(s).filter(|_| s.windows.welcome_active())
}

/// Why the form cannot do `id` for the kind of database chosen.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    match id {
        TEST | SAVE_AND_CONNECT => no_driver(form(s)?.draft.driver),
        _ => None,
    }
}
