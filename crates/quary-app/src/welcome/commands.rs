//! What the welcome window does to its connections, as commands: the menu bar, the keys, the
//! buttons and each row's context menu all reach them here.

use quary_core::connection::ConnectionId;
use rune::{PopupItem, PopupMenu, Tx};

use crate::commands::Command;
use crate::source::Source;
use crate::state::AppState;
use crate::{connection_form, windows};

use super::Saved;
use super::intro::{self, Start};

pub const NEW: &str = "welcome.new";
pub const NEW_FROM_URL: &str = "welcome.new_from_url";
pub const DEMO: &str = "welcome.demo";
pub const FIND: &str = "welcome.find";
pub const CONNECT: &str = "welcome.connect";
pub const EDIT: &str = "welcome.edit";
pub const DUPLICATE: &str = "welcome.duplicate";
pub const COPY_URL: &str = "welcome.copy_url";
pub const DELETE: &str = "welcome.delete";

const CATEGORY: &str = "Connection";

pub const COMMANDS: &[Command] = &[
    Command {
        id: NEW,
        title: "New Connection…",
        category: "File",
        default_keys: "",
        enabled: |s| listed(s) && s.welcome.form.is_none(),
        run: |s, _| super::open_form(s, None),
    },
    Command {
        id: NEW_FROM_URL,
        title: "New Connection from URL…",
        category: "File",
        default_keys: "mod+shift+n",
        enabled: |s| s.welcome.store().is_some() && !s.welcome.has_overlay(),
        run: new_from_url,
    },
    Command {
        id: DEMO,
        title: "Open Demo Database",
        category: "File",
        default_keys: "",
        enabled: |_| true,
        run: |s, _| {
            if intro::start(s) == Start::Intro {
                s.prefs.dismiss_intro();
            }
            windows::open_workspace(s, Source::demo());
        },
    },
    Command {
        id: FIND,
        title: "Find Connection",
        category: CATEGORY,
        default_keys: "mod+f",
        enabled: listed,
        run: |s, _| super::find(s),
    },
    Command {
        id: CONNECT,
        title: "Connect",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| selected(s).is_some_and(|id| supported(s, &id)),
        run: |s, _| {
            if let Some(id) = selected(s) {
                super::connect(s, &id);
            }
        },
    },
    Command {
        id: EDIT,
        title: "Edit Connection…",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| selected(s).is_some() && s.welcome.form.is_none(),
        run: |s, _| {
            let id = selected(s);
            super::open_form(s, id.as_ref());
        },
    },
    Command {
        id: DUPLICATE,
        title: "Duplicate Connection",
        category: CATEGORY,
        default_keys: "mod+d",
        enabled: |s| selected(s).is_some(),
        run: |s, _| {
            if let Some(id) = selected(s) {
                super::duplicate(s, &id);
            }
        },
    },
    Command {
        id: COPY_URL,
        title: "Copy Connection URL",
        category: CATEGORY,
        default_keys: "",
        enabled: |s| selected(s).is_some(),
        run: copy_url,
    },
    Command {
        id: DELETE,
        title: "Delete Connection…",
        category: CATEGORY,
        default_keys: "mod+backspace",
        enabled: |s| selected(s).is_some() && s.welcome.confirm_delete.is_none(),
        run: |s, _| s.welcome.confirm_delete = selected(s),
    },
];

/// What a row's context menu lists, in order; `None` is a separator.
const CONTEXT: [Option<&str>; 6] = [
    Some(CONNECT),
    Some(EDIT),
    Some(DUPLICATE),
    Some(COPY_URL),
    None,
    Some(DELETE),
];

/// Whether the welcome window has focus and lists the saved connections, with no export or import
/// sheet over them.
fn listed(s: &AppState) -> bool {
    s.windows.welcome_active() && matches!(s.welcome.saved, Saved::Loaded(_)) && !s.welcome.transfer.is_asking()
}

fn selected(s: &AppState) -> Option<ConnectionId> {
    if !listed(s) {
        return None;
    }
    s.welcome.selected_config().map(|config| config.id.clone())
}

fn supported(s: &AppState, id: &ConnectionId) -> bool {
    s.welcome
        .store()
        .and_then(|store| store.connection(id))
        .is_some_and(Source::supports)
}

/// Shows the welcome window, from whichever window this was asked in, with the form's URL field
/// ready to paste into.
fn new_from_url(s: &mut AppState, tx: &mut Tx) {
    windows::show_welcome(s, tx);
    connection_form::open_on_url(s, None);
}

fn copy_url(s: &mut AppState, tx: &mut Tx) {
    if let Some(url) = s.welcome.selected_url() {
        tx.copy(url);
    }
}

/// The context menu of the selected connection: each item a command, enabled as it is now.
pub fn context_menu(s: &AppState) -> PopupMenu {
    CONTEXT.iter().fold(PopupMenu::new(), |menu, entry| {
        match entry.and_then(crate::commands::find) {
            Some(command) => menu.item(
                PopupItem::new(command.id, command.title)
                    .enabled((command.enabled)(s))
                    .destructive(command.id == DELETE),
            ),
            None => menu.separator(),
        }
    })
}
