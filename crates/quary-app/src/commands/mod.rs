//! The one registry of user actions. Every feature lists its own [`Command`]s; the menu bar, the
//! toolbar buttons and the keys reach an action only through here.

mod keymap;
mod menu;

use rune::{KeyEvent, Tx};

use crate::state::AppState;
use crate::{
    connection_form, diagnostics, grid, help, history, query_tab, settings, sidebar, sql_file, table_tab, transfer,
    unsaved, welcome, windows, workspace,
};

pub use keymap::Keymap;
pub use menu::{APP_MENU, MenuSync};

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

/// Every feature's commands. A new command is one entry in its feature's list, and one in the
/// menu bar's groups when it belongs beside others.
const REGISTRY: &[&[Command]] = &[
    settings::COMMANDS,
    windows::COMMANDS,
    workspace::COMMANDS,
    workspace::CONNECTION_COMMANDS,
    welcome::COMMANDS,
    transfer::COMMANDS,
    connection_form::COMMANDS,
    unsaved::COMMANDS,
    sidebar::COMMANDS,
    query_tab::COMMANDS,
    query_tab::definition::COMMANDS,
    table_tab::COMMANDS,
    table_tab::FILTER_COMMANDS,
    table_tab::SORT_COMMANDS,
    table_tab::commit::COMMANDS,
    table_tab::edit::COMMANDS,
    table_tab::structure::COMMANDS,
    grid::COMMANDS,
    sql_file::COMMANDS,
    sql_file::SHEET_COMMANDS,
    history::COMMANDS,
    help::COMMANDS,
    diagnostics::COMMANDS,
];

pub fn all() -> impl Iterator<Item = &'static Command> {
    REGISTRY.iter().flat_map(|commands| commands.iter())
}

pub fn find(id: &str) -> Option<&'static Command> {
    all().find(|c| c.id == id)
}

/// Whether what the command `id` acts on allows it, as its buttons show it. [`can_run`] says
/// whether it would run now.
pub fn is_enabled(s: &AppState, id: &str) -> bool {
    find(id).is_some_and(|c| (c.enabled)(s))
}

/// Why what the command `id` asks cannot be done, for the tooltip of its disabled button: the
/// database has no way to, or a transaction is in its way. `None` when nothing is, whether or not
/// the command is enabled now.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    connection_form::missing(s, id)
        .or_else(|| workspace::missing(s, id))
        .or_else(|| query_tab::missing(s, id))
        .or_else(|| table_tab::missing(s, id))
}

/// Whether the setting the command `id` toggles is on; `None` for a command that toggles none.
pub fn checked(s: &AppState, id: &str) -> Option<bool> {
    grid::checked(s, id).or_else(|| table_tab::checked(s, id))
}

/// The commands that act on what a window shows, which a dialog or a menu open over it holds
/// back. The others act on the windows themselves, or on the dialog.
const HELD_BACK: &[&[Command]] = &[
    workspace::COMMANDS,
    workspace::CONNECTION_COMMANDS,
    welcome::COMMANDS,
    transfer::COMMANDS,
    unsaved::COMMANDS,
    sidebar::COMMANDS,
    query_tab::COMMANDS,
    query_tab::definition::COMMANDS,
    table_tab::COMMANDS,
    table_tab::FILTER_COMMANDS,
    table_tab::SORT_COMMANDS,
    table_tab::commit::COMMANDS,
    table_tab::edit::COMMANDS,
    table_tab::structure::COMMANDS,
    grid::COMMANDS,
    sql_file::COMMANDS,
    history::COMMANDS,
];

/// Whether a dialog or a menu open over the focused window holds the command `id` back.
fn is_held_back(s: &AppState, id: &str) -> bool {
    let overlay = match s.current() {
        Some(w) => w.has_overlay(),
        None => s.windows.welcome_active() && s.welcome.has_overlay(),
    };
    let asks_after_crash = s.diagnostics.crash.is_some() && s.windows.current() == Some(windows::MAIN);
    (overlay || asks_after_crash) && HELD_BACK.iter().any(|commands| commands.iter().any(|c| c.id == id))
}

/// Whether the command `id` runs when it is asked to now: it is enabled and no dialog or menu
/// is open over what it acts on.
pub fn can_run(s: &AppState, id: &str) -> bool {
    is_enabled(s, id) && !is_held_back(s, id)
}

/// Runs the command `id` if it [`can_run`]; `false` when it did nothing.
pub fn invoke(s: &mut AppState, id: &str, tx: &mut Tx) -> bool {
    match find(id) {
        Some(command) if can_run(s, id) => {
            grid::dismiss_menu(s, tx);
            (command.run)(s, tx);
            table_tab::edit::after_edits(s, tx);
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
/// disabled command leaves the key to the menu bar and the window. A sidebar row's open context
/// menu has the first say, and a command that a dialog or a menu holds back takes its key and does
/// nothing.
pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    windows::adopt(s, tx);
    if sidebar::menu_key(s, ev, tx) {
        return true;
    }
    let bound: Vec<&'static str> = s.keymap.commands_for(|chord| chord.matches_tx(ev, tx)).collect();
    let chosen = bound
        .iter()
        .copied()
        .find(|id| is_enabled(s, id))
        .or(bound.first().copied());
    match chosen {
        Some(id) if is_held_back(s, id) => true,
        Some(id) => press(s, id, tx),
        None => table_tab::edit::paste_key(s, ev, tx) || workspace::connection_key(s, ev, tx),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use quary_core::capabilities::Capabilities;
    use quary_core::dialect::Dialect;
    use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
    use quary_core::error::DbError;
    use quary_core::format::KeywordCase;

    use super::*;
    use crate::demo::DemoDriver;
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
    fn formatting_needs_sql_and_changes_the_editor() {
        let mut s = demo();
        let sql = |s: &AppState| s.current()?.active_query().map(|q| q.sql.text.clone());
        let edit = |s: &mut AppState, text: &str| {
            if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
                q.sql = rune::TextEdit::new(text);
            }
        };
        edit(&mut s, "");
        assert!(!is_enabled(&s, query_tab::FORMAT));
        edit(&mut s, "select 1 from t");
        assert!(invoke(&mut s, query_tab::FORMAT, &mut Tx::default()));
        assert_eq!(sql(&s).as_deref(), Some("SELECT 1\nFROM t"));
        assert!(invoke(&mut s, query_tab::MINIFY, &mut Tx::default()));
        assert_eq!(sql(&s).as_deref(), Some("SELECT 1 FROM t"));
        s.prefs.update(|settings| settings.keyword_case = KeywordCase::Lower);
        assert!(invoke(&mut s, query_tab::FORMAT, &mut Tx::default()));
        assert_eq!(sql(&s).as_deref(), Some("select 1\nfrom t"));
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

    /// The demo's data behind a database that cannot interrupt a statement.
    struct Unstoppable;

    impl Driver for Unstoppable {
        fn kind(&self) -> DriverKind {
            DriverKind::Demo
        }

        fn dialect(&self) -> &'static dyn Dialect {
            DemoDriver.dialect()
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                cancel: false,
                ..DemoDriver.capabilities()
            }
        }

        fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
            DemoDriver.connect(target)
        }
    }

    #[test]
    fn a_database_that_cannot_cancel_disables_stop_and_says_why() {
        let mut s = demo();
        assert_eq!(missing(&s, query_tab::STOP), None);
        let source = Source::direct(Arc::new(Unstoppable), ConnectionTarget::default(), "Slow");
        let id = windows::open_workspace(&mut s, source);
        s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
        if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
            q.sql = rune::TextEdit::new("SELECT 1");
            q.start(TabId(0), RunScope::All, Flavor::Postgres);
        }
        let running = s.current().and_then(|w| w.active_query()).map(|q| q.is_running());
        assert_eq!(running, Some(true));
        assert!(!is_enabled(&s, query_tab::STOP));
        let reason = missing(&s, query_tab::STOP).expect("the reason is known");
        assert!(reason.contains("cannot stop"), "{reason}");
        assert!(missing(&s, "table.stop_count").is_some());
        assert_eq!(missing(&s, query_tab::RUN), None);

        let mut rt = rune::Runtime::new(s, crate::view::view, (1200.0, 800.0), rune::Env::new(false, 2.0));
        rt.frame(0.0);
        let button = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("stop"));
        let button = button.expect("the toolbar shows Stop");
        assert!(button.disabled);
        assert!(button.help.is_some_and(|help| help.starts_with(&reason)));
    }

    /// The commands no dialog or menu holds back now, enabled or not.
    fn getting_through(s: &AppState) -> Vec<&'static str> {
        all().map(|c| c.id).filter(|id| !is_held_back(s, id)).collect()
    }

    #[test]
    fn a_dialog_or_a_menu_holds_back_the_commands_behind_it() {
        use crate::workspace::Workspace;

        let behind = [
            sidebar::TOGGLE,
            query_tab::RUN,
            "tab.close",
            table_tab::REFRESH,
            table_tab::structure::SHOW,
            history::TOGGLE,
            history::CLEAR,
            unsaved::SAVE,
            "transfer.export",
            "transfer.import",
        ];
        let overlays: [fn(&mut Workspace); 5] = [
            |w| w.ask(workspace::Question::Window),
            |w| w.history.ask_to_clear(),
            |w| w.sidebar.menu = Some(("schema/public".into(), rune::PointerPress { x: 0.0, y: 0.0 })),
            |w| {
                w.open_table(0);
                if let Some(table) = w.active_table_mut() {
                    table.page_sizes.open();
                }
            },
            |w| {
                w.open_table(0);
                if let Some(table) = w.active_table_mut() {
                    table.show_filter();
                    table.filter.open_a_picker();
                }
            },
        ];
        for (n, open) in overlays.into_iter().enumerate() {
            let mut s = demo();
            assert_eq!(getting_through(&s).len(), all().count());
            if let Some(w) = s.current_mut() {
                open(w);
            }
            let through = getting_through(&s);
            assert!(through.contains(&windows::SHOW_WELCOME));
            assert!(
                behind.iter().all(|id| !through.contains(id)),
                "overlay {n}: {through:?}"
            );
            let tabs = |s: &AppState| s.current().map(|w| w.tabs.len());
            let before = tabs(&s);
            let new_tab = KeyEvent {
                key: rune::Key::Command('t'),
                mods: rune::Mods {
                    cmd: true,
                    ..rune::Mods::default()
                },
            };
            assert!(
                on_key(&mut s, &new_tab, &mut Tx::default()),
                "overlay {n} takes the key"
            );
            assert!(!invoke(&mut s, sidebar::TOGGLE, &mut Tx::default()));
            assert_eq!(tabs(&s), before, "overlay {n}");
        }
    }

    #[test]
    fn a_question_in_the_welcome_window_holds_back_its_commands_but_not_the_form_s() {
        let mut s = AppState::new(None);
        s.windows.opened(windows::MAIN, windows::Role::Welcome);
        assert_eq!(getting_through(&s).len(), all().count());
        s.welcome.confirm_delete = Some(quary_core::connection::ConnectionId::generate());
        let through = getting_through(&s);
        assert!(!through.contains(&welcome::DELETE) && !through.contains(&"tab.close"));
        assert!(through.contains(&"connection_form.save"));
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
