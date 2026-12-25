//! The menu bar: every command under its category, grouped as [`MENUS`] says, with the title,
//! checkmark, keys and enabled state it has now. The rest of the app menu, Undo to Select All in Edit and
//! Minimize, Zoom and Close in Window are the system's own items, which Rune adds
//! (`App::standard_menus`). Undo and Redo send their keys to what has the focus, so while that is the
//! grid of a table they are named after the change it would take back.

use rune::{AppHandle, MenuItem, Shortcut, Tx};

use quary_core::script::OnError;

use crate::state::AppState;
use crate::table_tab::{GRID, TableTab, commit, edit};
use crate::{history, query_tab, sidebar, sql_file};

use super::{Command, Keymap};

/// The menus in the order of the menu bar, each with its commands in groups a line separates.
/// A command its menu does not list here comes last in it.
const MENUS: &[(&str, &[&[&str]])] = &[
    (APP_MENU, &[&["settings.open"]]),
    (
        "File",
        &[
            &["window.welcome", "welcome.new", "welcome.new_from_url", "welcome.demo"],
            &["tab.new", "sidebar.open", "tab.reopen"],
            &["sql_file.run", "sql_file.cancel"],
            &["definition.new_view", "definition.new_function", "definition.save"],
            &["table.keep_open", "tab.close"],
            &["transfer.import", "transfer.export"],
        ],
    ),
    (
        "Edit",
        &[
            &[
                "cell.edit",
                "cell.edit_large",
                "cell.paste",
                "cell.set_null",
                "cell.set_empty",
                "cell.set_default",
                "cell.set_now",
                "cell.generate_uuid",
                "cell.revert",
                "row.revert",
            ],
            &["row.add", "row.duplicate", "row.delete"],
            &[
                "sidebar.copy_name",
                "sidebar.copy_qualified_name",
                "sidebar.copy_select",
            ],
        ],
    ),
    (
        "View",
        &[
            &["sidebar.toggle", "sidebar.search"],
            &["history.toggle"],
            &["sidebar.refresh", "sidebar.refresh_all"],
        ],
    ),
    (
        "Query",
        &[
            &["query.run", "query.run_selection", "query.run_all", "query.stop"],
            &["query.continue_on_error", "query.jump_to_error"],
            &["query.pin_result"],
            &["query.format", "query.uppercase_keywords", "query.minify"],
            &["query.suggest"],
            &["history.insert", "history.open", "history.delete"],
            &["history.record", "history.clear"],
            &[
                "definition.run_anyway",
                "definition.open_server",
                "definition.load_server",
                "definition.retry",
            ],
        ],
    ),
    (
        "Table",
        &[
            &[
                "table.previous_page",
                "table.next_page",
                "table.refresh",
                "table.stop",
                "structure.refresh",
            ],
            &[
                "table.filter",
                "table.filter_as_sql",
                "table.apply_filters",
                "table.apply_all_filters",
                "table.clear_filters",
                "table.hide_filters",
            ],
            &["table.filter_by_value", "table.exclude_value", "table.filter_null"],
            &["table.sort_ascending", "table.sort_descending", "table.clear_sort"],
            &["table.commit", "table.preview", "table.discard"],
            &[
                "table.stop_commit",
                "table.compare",
                "table.show_refused",
                "table.keep_mine",
                "table.use_theirs",
            ],
            &["table.count", "table.stop_count"],
            &["structure.show", "structure.show_data"],
            &[
                "sidebar.edit_definition",
                "structure.edit_definition",
                "structure.edit_trigger",
            ],
            &["table.copy_sql", "structure.copy_create", "table.open_sql"],
        ],
    ),
    (
        "Connection",
        &[
            &["connection.info"],
            &["connection.retry", "connection.cancel", "connection.edit"],
            &["welcome.find", "welcome.connect"],
            &["welcome.edit", "welcome.duplicate", "welcome.copy_url"],
            &["welcome.delete"],
            &[
                "connection_form.save",
                "connection_form.save_and_connect",
                "connection_form.test",
                "connection_form.stop_test",
                "connection_form.cancel",
            ],
            &["workspace.save_connection"],
        ],
    ),
    (
        "Window",
        &[
            &["window.cycle"],
            &["tab.next", "tab.previous"],
            &[
                "tab.show1",
                "tab.show2",
                "tab.show3",
                "tab.show4",
                "tab.show5",
                "tab.show6",
                "tab.show7",
                "tab.show8",
                "tab.show9",
            ],
        ],
    ),
    (
        "Help",
        &[
            &["help.guide", "help.report_issue"],
            &["help.copy_diagnostics", "help.reveal_logs"],
        ],
    ),
];

/// The menus the system's own items come first in.
const STANDARD: [&str; 3] = [APP_MENU, "Edit", "Window"];

/// The system's Close item in the Window menu. The commands there follow it, since macOS lists the
/// open windows at the end of the menu.
const WINDOW_CLOSE: &str = "performClose:";

/// The commands the system's Undo and Redo items stand for.
const OF_SYSTEM: [&str; 2] = [edit::UNDO, edit::REDO];

/// The commands with an item of their own.
fn with_item() -> impl Iterator<Item = &'static Command> {
    super::all().filter(|c| !OF_SYSTEM.contains(&c.id))
}

/// How a command reads in its menu now.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
    title: &'static str,
    checked: Option<bool>,
    enabled: bool,
    keys: Option<Shortcut>,
}

impl Shown {
    fn new(s: &AppState, command: &Command) -> Shown {
        Shown {
            title: title(s, command),
            checked: checked(s, command.id),
            enabled: super::can_run(s, command.id),
            keys: key_equivalent(&s.keymap, command.id),
        }
    }
}

/// What `command` is called now: a command that turns something on or off says which it would do.
fn title(s: &AppState, command: &Command) -> &'static str {
    let Some(w) = s.current() else {
        return command.title;
    };
    match command.id {
        sidebar::TOGGLE if w.sidebar.pane.is_open() => "Hide Sidebar",
        sidebar::TOGGLE => "Show Sidebar",
        sql_file::RUN if w.sql_file.is_put_away() => "Show SQL File",
        commit::USE_THEIRS => w
            .active_table()
            .filter(|table| table.can_use_theirs())
            .map_or(command.title, TableTab::theirs_title),
        history::TOGGLE if w.history.pane.is_open() => "Hide Query History",
        history::TOGGLE => "Show Query History",
        query_tab::PIN_RESULT
            if w.active_query()
                .and_then(|q| q.output.shown_set())
                .is_some_and(|set| set.pinned) =>
        {
            "Unpin Result"
        }
        edit::DELETE if edit::restores(s) => "Restore Row",
        _ => command.title,
    }
}

/// Whether the command `id` shows a checkmark, for a command that switches a setting.
fn checked(s: &AppState, id: &str) -> Option<bool> {
    match id {
        query_tab::CONTINUE_ON_ERROR => Some(
            s.current()
                .and_then(|w| w.active_query())
                .is_some_and(|q| q.on_error == OnError::Continue),
        ),
        history::RECORD => Some(s.current().is_some_and(|w| w.history.journal.is_recording())),
        _ => super::checked(s, id),
    }
}

/// The category of the commands macOS lists in the app's own menu, after About.
pub const APP_MENU: &str = "Quary";

/// The key equivalent a menu shows for `id`: its first keys, when the menu bar can show them.
fn key_equivalent(keymap: &Keymap, id: &str) -> Option<Shortcut> {
    keymap.keys(id)?.chords().first()?.to_string().parse().ok()
}

/// The commands of `menu` in the groups it shows, without the empty ones.
fn grouped(menu: &str, groups: &[&[&str]]) -> Vec<Vec<&'static Command>> {
    let listed = |id: &str| groups.iter().any(|group| group.contains(&id));
    let of_menu = || with_item().filter(move |c| c.category == menu);
    let mut shown: Vec<Vec<&'static Command>> = groups
        .iter()
        .map(|group| group.iter().filter_map(|id| of_menu().find(|c| c.id == *id)).collect())
        .collect();
    shown.push(of_menu().filter(|c| !listed(c.id)).collect());
    shown.retain(|group| !group.is_empty());
    shown
}

/// The window sees an item's keys before the menu does, so a focused editor keeps them and the
/// keymap runs the command; picking the item runs it too.
fn item(s: &AppState, command: &'static Command) -> MenuItem<AppState> {
    let id = command.id;
    let shown = Shown::new(s, command);
    let mut item = MenuItem::with_action(shown.title, move |s: &mut AppState, tx: &mut Tx| {
        super::invoke(s, id, tx);
    })
    .id(id)
    .enabled(shown.enabled)
    .keys_first();
    if let Some(checked) = shown.checked {
        item = item.checked(checked);
    }
    match shown.keys {
        Some(shortcut) => item.key_equivalent(shortcut),
        None => item,
    }
}

/// Puts an item in `menu`, in the order given: after About in the app's own, after the system's
/// items in the Window menu and at the end of the others.
fn placed(item: MenuItem<AppState>, menu: &str) -> MenuItem<AppState> {
    match menu {
        APP_MENU => item,
        "Window" => item.menu(menu).after(WINDOW_CLOSE),
        _ => item.menu(menu),
    }
}

/// Every menu's items and the lines between their groups.
pub fn items(s: &AppState) -> Vec<MenuItem<AppState>> {
    let mut items = Vec::new();
    for (menu, groups) in MENUS {
        for (at, group) in grouped(menu, groups).into_iter().enumerate() {
            if at > 0 || STANDARD.contains(menu) {
                items.push(placed(MenuItem::separator(), menu));
            }
            items.extend(group.into_iter().map(|command| placed(item(s, command), menu)));
        }
    }
    items
}

/// Keeps the menu bar in step with the state, setting the menu again only when an item would read
/// differently.
#[derive(Default)]
pub struct MenuSync {
    shown: Option<Vec<Shown>>,
    /// What the system's Undo and Redo items are called, `None` for just that.
    history: [Option<String>; 2],
    /// Whether the focused window has the focus in the grid of a table, as of its last frame.
    is_in_grid: bool,
}

impl MenuSync {
    #[cfg(test)]
    pub fn enables(&self, id: &str) -> Option<bool> {
        let at = with_item().position(|c| c.id == id)?;
        Some(self.shown.as_ref()?.get(at)?.enabled)
    }

    /// Hears that the focused window drew a frame with the focus on the element `focus`.
    pub fn focused(&mut self, focus: Option<&str>) {
        self.is_in_grid = focus == Some(GRID);
    }

    fn history(&self, s: &AppState) -> [Option<String>; 2] {
        OF_SYSTEM.map(|id| edit::title(s, id).filter(|_| self.is_in_grid))
    }

    pub fn sync(&mut self, s: &AppState, handle: &AppHandle<AppState>) {
        let shown: Vec<Shown> = with_item().map(|c| Shown::new(s, c)).collect();
        let history = self.history(s);
        if self.shown.as_ref() == Some(&shown) && self.history == history {
            return;
        }
        self.shown = Some(shown);
        if self.history != history {
            self.history = history.clone();
            let [undo, redo] = history;
            rune::set_labels(move |label| match label {
                rune::Label::Undo => undo.clone(),
                rune::Label::Redo => redo.clone(),
                _ => None,
            });
        }
        if let Err(err) = handle.set_menu(items(s)) {
            eprintln!("quary: the menu bar could not be set: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::settings;
    use crate::source::Source;
    use quary_core::object::{ObjectKind, ObjectRef};
    use rune::{App, AppSpec, Env, MenuLocation};

    fn demo() -> AppState {
        let mut s = AppState::new(None);
        crate::windows::open_workspace(&mut s, Source::demo());
        s
    }

    fn find(s: &AppState, id: &str) -> MenuItem<AppState> {
        items(s)
            .into_iter()
            .find(|i| i.item_id() == id)
            .expect("the command is in the menu bar")
    }

    fn menu_of(item: &MenuItem<AppState>) -> &str {
        match item.location() {
            MenuLocation::App => APP_MENU,
            MenuLocation::Named(menu) => menu,
            other => panic!("{:?} is in no menu of the bar: {other:?}", item.item_id()),
        }
    }

    #[test]
    fn every_registered_command_is_in_the_menu_bar_once_under_its_category() {
        let items = items(&demo());
        for command in with_item() {
            let places: Vec<&str> = items
                .iter()
                .filter(|i| i.item_id() == command.id)
                .map(menu_of)
                .collect();
            assert_eq!(places, [command.category], "{}", command.id);
        }
        let commands = items.iter().filter(|i| !i.is_separator()).count();
        assert_eq!(commands, with_item().count());
        assert_eq!(commands + OF_SYSTEM.len(), super::super::all().count());
    }

    #[test]
    fn every_command_a_menu_groups_is_registered_under_it() {
        for (menu, groups) in MENUS {
            for id in groups.iter().copied().flatten() {
                assert_eq!(super::super::find(id).map(|c| c.category), Some(*menu), "{id}");
            }
        }
    }

    #[test]
    fn a_command_no_group_lists_comes_last_in_its_menu() {
        let ids = |groups: Vec<Vec<&'static Command>>| -> Vec<Vec<&str>> {
            groups
                .iter()
                .map(|group| group.iter().map(|c| c.id).collect())
                .collect()
        };
        assert_eq!(
            ids(grouped("Help", &[&["help.report_issue"], &["help.nothing"]])),
            [
                vec!["help.report_issue"],
                vec!["help.guide", "help.copy_diagnostics", "help.reveal_logs"]
            ]
        );
    }

    #[test]
    fn a_line_separates_groups_and_the_system_s_items_but_never_starts_another_menu() {
        let items = items(&demo());
        for (menu, _) in MENUS {
            let lines: Vec<bool> = items
                .iter()
                .filter(|i| menu_of(i) == *menu)
                .map(MenuItem::is_separator)
                .collect();
            assert_eq!(lines.first(), Some(&STANDARD.contains(menu)), "{menu}");
            assert_eq!(lines.last(), Some(&false), "{menu}");
            assert!(lines.windows(2).all(|pair| pair != [true, true]), "{menu}");
        }
    }

    #[test]
    fn the_window_menu_s_items_and_lines_come_before_the_list_of_open_windows() {
        for item in items(&demo()) {
            let anchor = (menu_of(&item) == "Window").then_some("performClose:");
            assert_eq!(item.after_anchor(), anchor, "{}", item.item_id());
        }
    }

    #[test]
    fn closing_the_last_window_disables_what_needs_one() {
        use crate::windows::{self, Host, MAIN, Role};

        let spec = AppSpec::new("Quary", windows::SIZE, || AppState::new(None), crate::view::view);
        let app = App::new(spec).keep_running().on_close(windows::on_close);
        let host = Host::new(app.handle());
        let mut rt = app.headless_runtime(windows::SIZE, Env::new(false, 2.0));
        rt.state.host = Some(host.clone());
        rt.state.windows.opened(MAIN, Role::Welcome);
        host.sync_menu(&rt.state);
        assert_eq!(host.menu_enables("tab.close"), Some(true));
        rt.request_close();
        assert!(rt.window_closed());
        assert_eq!(host.menu_enables("tab.close"), Some(false));
        assert_eq!(host.menu_enables(windows::SHOW_WELCOME), Some(true));
    }

    #[test]
    fn an_item_runs_its_command_after_the_window_saw_its_keys() {
        let s = demo();
        let run = find(&s, query_tab::RUN);
        assert_eq!(run.title(), "Run");
        assert!(run.is_enabled() && run.is_keys_first());
        assert!(!find(&s, query_tab::STOP).is_enabled());
    }

    #[test]
    fn the_sidebar_item_says_what_it_would_do() {
        let mut s = demo();
        let toggle = find(&s, sidebar::TOGGLE);
        assert_eq!(toggle.title(), "Hide Sidebar");
        assert!(toggle.invoke(&mut s, &mut Tx::default()));
        assert_eq!(find(&s, sidebar::TOGGLE).title(), "Show Sidebar");
        s.workspaces.clear();
        assert_eq!(find(&s, sidebar::TOGGLE).title(), "Toggle Sidebar");
    }

    #[test]
    fn the_system_s_undo_and_redo_say_what_they_do_while_the_grid_has_the_focus() {
        use crate::table_tab::edit::{Begin, Then, UNDO};
        use quary_core::object::{ObjectKind, ObjectRef};
        use quary_core::selection::CellAt;

        let mut s = demo();
        let mut menu = MenuSync::default();
        menu.focused(Some(GRID));
        assert_eq!(menu.history(&s), [None, None]);
        let w = s.current_mut().expect("the workspace is open");
        w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("public"), "order_lines"));
        let table = w.active_table_mut().expect("a table is shown");
        let typed = Begin::Typed("desk".to_owned());
        table
            .edit_cell(CellAt::new(2, 3), typed)
            .expect("the cell can be edited");
        table.finish_edit(Then::Stay).expect("the text is staged");
        let undo = Some("Undo Edit of \"product\"".to_owned());
        assert_eq!(menu.history(&s), [undo, None]);
        for elsewhere in [Some("sidebar/search"), None] {
            menu.focused(elsewhere);
            assert_eq!(menu.history(&s), [None, None], "that text has a history of its own");
        }
        menu.focused(Some(GRID));
        assert!(super::super::invoke(&mut s, UNDO, &mut Tx::default()));
        let redo = Some("Redo Edit of \"product\"".to_owned());
        assert_eq!(menu.history(&s), [None, redo]);
    }

    #[test]
    fn continue_on_error_has_a_checkmark_while_it_is_on() {
        let mut s = demo();
        let item = find(&s, query_tab::CONTINUE_ON_ERROR);
        assert_eq!(item.checked_state(), Some(false));
        assert!(item.invoke(&mut s, &mut Tx::default()));
        assert_eq!(find(&s, query_tab::CONTINUE_ON_ERROR).checked_state(), Some(true));
        assert_eq!(find(&s, query_tab::RUN).checked_state(), None);
    }

    #[test]
    fn the_history_items_say_whether_the_panel_shows_and_recording_is_on() {
        let mut s = demo();
        let toggle = find(&s, history::TOGGLE);
        assert_eq!(toggle.title(), "Show Query History");
        assert!(toggle.invoke(&mut s, &mut Tx::default()));
        assert_eq!(find(&s, history::TOGGLE).title(), "Hide Query History");
        let record = find(&s, history::RECORD);
        assert_eq!(record.checked_state(), Some(true));
        assert!(record.invoke(&mut s, &mut Tx::default()));
        assert_eq!(find(&s, history::RECORD).checked_state(), Some(false));
    }

    #[test]
    fn pinning_the_result_on_screen_turns_the_item_into_unpin() {
        let mut s = demo();
        assert_eq!(find(&s, query_tab::PIN_RESULT).title(), "Pin Result");
        if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
            q.sql = rune::TextEdit::new("SELECT * FROM \"public\".\"products\"");
        }
        assert!(super::super::invoke(&mut s, query_tab::RUN, &mut Tx::default()));
        assert!(find(&s, query_tab::PIN_RESULT).invoke(&mut s, &mut Tx::default()));
        assert_eq!(find(&s, query_tab::PIN_RESULT).title(), "Unpin Result");
    }

    #[test]
    fn deleting_rows_that_are_all_deleted_already_turns_the_item_into_restore() {
        let mut s = demo();
        let w = s.current_mut().expect("the demo is open");
        w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("public"), "order_lines"));
        edit::scenes::rows_deleted(&mut s);
        assert_eq!(find(&s, edit::DELETE).title(), "Restore Row");
        assert!(super::super::invoke(&mut s, edit::DELETE, &mut Tx::default()));
        assert_eq!(find(&s, edit::DELETE).title(), "Delete Row");
    }

    #[test]
    fn an_item_shows_the_keys_the_user_chose() {
        let mut s = demo();
        let chosen = BTreeMap::from([(query_tab::RUN.to_owned(), "mod+shift+k".to_owned())]);
        s.keymap = Keymap::with_overrides(&chosen);
        let keys: Shortcut = "mod+shift+k".parse().expect("the keys parse");
        assert_eq!(find(&s, query_tab::RUN).key_equivalent_shortcut(), Some(&keys));
    }

    #[test]
    fn settings_are_in_the_app_s_own_menu_whatever_is_open() {
        let items = items(&AppState::new(None));
        let own: Vec<&str> = items
            .iter()
            .filter(|i| matches!(i.location(), MenuLocation::App))
            .map(|i| if i.is_separator() { "" } else { i.title() })
            .collect();
        assert_eq!(own, ["", "Settings…"], "a line separates it from About");
        assert!(find(&AppState::new(None), settings::OPEN).is_enabled());
    }

    #[test]
    fn every_default_first_key_fits_a_menu() {
        let keymap = Keymap::default();
        for command in super::super::all().filter(|c| !c.default_keys.is_empty()) {
            assert!(
                key_equivalent(&keymap, command.id).is_some(),
                "{} has no key equivalent",
                command.id
            );
        }
    }

    #[test]
    fn picking_a_disabled_item_does_nothing() {
        let mut s = AppState::new(None);
        let toggle = find(&s, sidebar::TOGGLE);
        assert!(!toggle.invoke(&mut s, &mut Tx::default()));
    }
}
