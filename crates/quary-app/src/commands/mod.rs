//! The one registry of user actions. Every feature lists its own [`Command`]s; the menu bar, the
//! toolbar buttons and the keys reach an action only through here.

mod keymap;
mod menu;

use rune::{KeyEvent, Tx};

use crate::state::AppState;
use crate::{connection_form, grid, query_tab, sidebar, table_tab, welcome, windows, workspace};

pub use keymap::Keymap;
pub use menu::MenuSync;

/// A user action: what it is called, where the menu bar lists it, the keys it starts with, when
/// it can run and what it does.
pub struct Command {
    /// Stable across releases: the settings file binds keys to it.
    pub id: &'static str,
    pub title: &'static str,
    /// The menu it is listed in, and its group in the command palette.
    pub category: &'static str,
    /// Its default keys as a keybind spec: `"mod+enter, mod+r"`, the first shown in menus and
    /// on buttons, or `""` for none.
    pub default_keys: &'static str,
    pub enabled: fn(&AppState) -> bool,
    pub run: fn(&mut AppState, &mut Tx),
}

/// Every feature's commands, in menu order. A new command is one entry in its feature's list.
const REGISTRY: &[&[Command]] = &[
    windows::COMMANDS,
    workspace::COMMANDS,
    welcome::COMMANDS,
    connection_form::COMMANDS,
    sidebar::COMMANDS,
    query_tab::COMMANDS,
    table_tab::COMMANDS,
    grid::COMMANDS,
];

pub fn all() -> impl Iterator<Item = &'static Command> {
    REGISTRY.iter().flat_map(|commands| commands.iter())
}

pub fn find(id: &str) -> Option<&'static Command> {
    all().find(|c| c.id == id)
}

pub fn is_enabled(s: &AppState, id: &str) -> bool {
    find(id).is_some_and(|c| (c.enabled)(s))
}

/// Whether the setting the command `id` toggles is on; `None` for a command that toggles none.
pub fn checked(s: &AppState, id: &str) -> Option<bool> {
    grid::checked(s, id)
}

/// Runs the command `id` if it is enabled; `false` when it did nothing.
pub fn invoke(s: &mut AppState, id: &str, tx: &mut Tx) -> bool {
    match find(id) {
        Some(command) if (command.enabled)(s) => {
            grid::dismiss_menu(s, tx);
            (command.run)(s, tx);
            true
        }
        _ => false,
    }
}

/// Runs the command `id` for the window a press or a key came from, which takes focus first.
pub fn press(s: &mut AppState, id: &str, tx: &mut Tx) -> bool {
    windows::adopt(s, tx);
    invoke(s, id, tx)
}

/// The shortcut text of the command `id`, for a button or a tooltip: `"⌘↩"`, or `""` unbound.
pub fn shortcut(s: &AppState, id: &str) -> String {
    s.keymap.label(id)
}

/// The keys no focused control took: the command they are bound to runs if it is enabled. A
/// disabled command leaves the key to the menu bar and the window. While a context menu is open
/// it has the first say, and the commands that act on the editor behind it do not run.
pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    windows::adopt(s, tx);
    let menu_open = match sidebar::menu_key(s, ev, tx) {
        Some(true) => return true,
        Some(false) => true,
        None => s.current().is_some_and(grid::has_menu),
    };
    let bound: Vec<&'static str> = s.keymap.commands_for(|chord| chord.matches_tx(ev, tx)).collect();
    let chosen = bound
        .iter()
        .copied()
        .find(|id| is_enabled(s, id))
        .or(bound.first().copied());
    match chosen {
        Some(id) if menu_open && acts_on_editor(id) => true,
        Some(id) => press(s, id, tx),
        None => false,
    }
}

/// The commands that act on the active tab's editor, which a menu drawn over it holds back.
fn acts_on_editor(id: &str) -> bool {
    query_tab::COMMANDS.iter().any(|c| c.id == id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::source::Source;
    use crate::workspace::{Conn, TabId};
    use quary_core::split::{Flavor, RunScope};

    fn demo() -> AppState {
        let mut s = AppState::new(None);
        windows::open_workspace(&mut s, Source::demo());
        s
    }

    #[test]
    fn command_ids_are_unique_and_named_by_their_feature() {
        let mut seen = HashSet::new();
        for c in all() {
            assert!(seen.insert(c.id), "{} is registered twice", c.id);
            let (feature, action) = c.id.split_once('.').unwrap_or_default();
            assert!(
                !feature.is_empty() && !action.is_empty(),
                "{} is not feature.action",
                c.id
            );
            assert!(
                !c.title.is_empty() && !c.category.is_empty(),
                "{} has no title or menu",
                c.id
            );
        }
    }

    #[test]
    fn a_command_is_found_by_its_id() {
        assert_eq!(find(query_tab::RUN).map(|c| c.title), Some("Run"));
        assert!(find("query.nothing").is_none());
    }

    #[test]
    fn a_disabled_command_does_nothing() {
        let mut s = demo();
        assert!(!is_enabled(&s, query_tab::STOP));
        assert!(!invoke(&mut s, query_tab::STOP, &mut Tx::default()));
        s.workspaces.clear();
        assert!(!is_enabled(&s, query_tab::RUN));
        assert!(!invoke(&mut s, query_tab::RUN, &mut Tx::default()));
        assert!(!invoke(&mut s, sidebar::TOGGLE, &mut Tx::default()));
        assert!(!invoke(&mut s, "query.nothing", &mut Tx::default()));
    }

    #[test]
    fn running_works_on_the_focused_workspace_and_its_active_tab() {
        let mut s = demo();
        let sql = "SELECT * FROM \"public\".\"products\"";
        if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
            q.sql = rune::TextEdit::new(sql);
        }
        assert!(invoke(&mut s, query_tab::RUN, &mut Tx::default()));
        let rows = s
            .current()
            .and_then(|w| w.active_query())
            .map(|q| q.grid().map_or(0, |g| g.len()));
        assert_eq!(rows, Some(480));
    }

    #[test]
    fn each_run_command_sends_its_part_of_the_script() {
        let mut s = demo();
        let script = "SELECT 1;\nSELECT * FROM \"public\".\"products\";\nSELECT 3;";
        let rows = |s: &AppState| {
            s.current()
                .and_then(|w| w.active_query())
                .map(|q| q.grid().map_or(0, |g| g.len()))
        };
        let edit = |s: &mut AppState, caret: usize, selected: usize| {
            if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
                q.sql = rune::TextEdit::new(script);
                q.sql.set_selection(caret, caret + selected);
            }
        };
        edit(&mut s, 12, 0);
        assert!(!is_enabled(&s, query_tab::RUN_SELECTION));
        assert!(invoke(&mut s, query_tab::RUN, &mut Tx::default()));
        assert_eq!(rows(&s), Some(480));
        edit(&mut s, 0, 0);
        assert!(invoke(&mut s, query_tab::RUN, &mut Tx::default()));
        assert_eq!(rows(&s), Some(100_000));
        edit(&mut s, 10, 34);
        assert!(invoke(&mut s, query_tab::RUN_SELECTION, &mut Tx::default()));
        assert_eq!(rows(&s), Some(480));
        assert!(invoke(&mut s, query_tab::RUN_ALL, &mut Tx::default()));
        let sets = s.current().and_then(|w| w.active_query()).map(|q| {
            let lens = q.output.sets.iter().map(|set| set.grid.len());
            lens.collect::<Vec<_>>()
        });
        assert_eq!(sets, Some(vec![100_000, 480, 100_000]));
    }

    #[test]
    fn toggling_the_sidebar_reaches_the_focused_workspace() {
        let mut s = demo();
        let before = s.current().map(|w| w.sidebar.pane);
        assert!(invoke(&mut s, sidebar::TOGGLE, &mut Tx::default()));
        assert_ne!(s.current().map(|w| w.sidebar.pane), before);
    }

    #[test]
    fn stopping_is_enabled_only_while_a_query_runs() {
        let mut s = demo();
        if let Some(w) = s.current_mut() {
            w.conn = Conn::Ready("demo".into());
            if let Some(q) = w.active_query_mut() {
                q.sql = rune::TextEdit::new("SELECT 1");
                q.start(TabId(0), RunScope::All, Flavor::Postgres);
            }
        }
        assert!(is_enabled(&s, query_tab::STOP));
        assert!(invoke(&mut s, query_tab::STOP, &mut Tx::default()));
        assert!(!is_enabled(&s, query_tab::STOP));
    }

    #[test]
    fn a_button_shows_its_command_s_first_shortcut() {
        let s = AppState::new(None);
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut(&s, query_tab::RUN), "⌘↩");
            assert_eq!(shortcut(&s, query_tab::STOP), "⌘.");
            assert_eq!(shortcut(&s, query_tab::RUN_ALL), "⇧⌘↩");
        }
        assert_eq!(shortcut(&s, "query.nothing"), "");
    }
}
