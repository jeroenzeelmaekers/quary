use quary_core::format::KeywordCase;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::prefs::{Accent, Appearance, Density, Settings};
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime, TextEdit, Tx};

use super::*;
use crate::commands;
use crate::query_tab;
use crate::source::Source;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::theme::accent_color;
use crate::windows::{self, Host, MAIN, Role, SETTINGS};
use crate::workspace::{Workspace, WorkspaceId};

const SIZE: (f32, f32) = (600.0, 640.0);
const FRAME: f64 = 1.0 / 60.0;

fn shown(pane: Pane) -> Runtime<AppState> {
    shown_at(pane, SIZE)
}

fn shown_at(pane: Pane, size: (f32, f32)) -> Runtime<AppState> {
    let mut s = AppState::new(None);
    scenes::show(&mut s, pane);
    let mut rt = Runtime::new(s, crate::view::view, size, Env::new(false, 2.0));
    rt.frame(0.0);
    rt
}

fn stored(rt: &Runtime<AppState>) -> Settings {
    Settings::clone(&rt.state.prefs.get())
}

fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(FRAME);
}

fn command(key: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(key),
        mods: Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    }
}

/// Puts the caret in the number field `field` and types `text` in place of what it holds.
fn type_in(rt: &mut Runtime<AppState>, field: &str, text: &str) {
    rt.click_by_role("spinbutton", field);
    rt.frame(FRAME);
    rt.key(command('a'));
    press(rt, Key::Backspace);
    for c in text.chars() {
        press(rt, Key::Text(c.to_string()));
    }
}

/// The names of what Tab reaches from the top of the window, in order, once round. A stop without
/// a name is an empty one.
fn tab_stops(rt: &mut Runtime<AppState>) -> Vec<String> {
    let mut first: Option<String> = None;
    let mut stops = Vec::new();
    for _ in 0..20 {
        press(rt, Key::Tab);
        let Some(stop) = rt.elements().into_iter().find(|e| e.focused) else {
            continue;
        };
        if first.as_ref() == Some(&stop.path) {
            return stops;
        }
        if first.is_none() {
            first = Some(stop.path);
        }
        stops.push(stop.accessible_name.unwrap_or_default());
    }
    panic!("Tab never came round: {stops:?}");
}

#[test]
fn the_appearance_controls_change_the_stored_settings() {
    let mut rt = shown(Pane::Appearance);
    rt.click_by_role("radio", "Dark");
    rt.click_by_role("radio", "Compact");
    rt.click_by_role("switch", "Alternating row colours");
    let settings = stored(&rt);
    assert_eq!(settings.appearance, Appearance::Dark);
    assert_eq!(settings.grid_density, Density::Compact);
    assert!(!settings.grid_stripes);
}

#[test]
fn an_accent_is_picked_from_the_list() {
    let mut rt = shown(Pane::Appearance);
    rt.click_by_role("combobox", "Accent colour");
    rt.click("settings-accent-option-Purple");
    assert_eq!(stored(&rt).accent, Accent::Purple);
}

#[test]
fn the_editor_controls_change_the_stored_settings() {
    let mut rt = shown(Pane::Editor);
    rt.click_by_role_in("settings-font-size", "button", "Increment");
    rt.click_by_role_in("settings-tab-width", "button", "Decrement");
    rt.click_by_role("switch", "Close brackets and quotes");
    rt.click_by_role("radio", "As typed");
    let settings = stored(&rt);
    assert_eq!(settings.editor_font_size, 13.5);
    assert_eq!(settings.editor_tab_width, 3);
    assert!(settings.editor_auto_close);
    assert_eq!(settings.keyword_case, KeywordCase::Keep);
}

#[test]
fn the_data_controls_change_what_an_open_workspace_reads() {
    let mut rt = shown(Pane::Data);
    let id = rt.state.open(Source::demo());
    rt.click_by_role_in("settings-page-size", "button", "Increment");
    rt.click_by_role_in("settings-row-cap", "button", "Decrement");
    let read = rt
        .state
        .workspace(id)
        .map(|w| w.prefs.get())
        .expect("the workspace is open");
    assert_eq!((read.table_page_size, read.query_row_cap), (1_100, 90_000));
}

#[test]
fn a_setting_changed_elsewhere_shows_in_its_field() {
    let mut rt = shown(Pane::Data);
    rt.update(|s, _| s.prefs.update(|settings| settings.table_page_size = 250));
    rt.click_by_role_in("settings-page-size", "button", "Increment");
    assert_eq!(stored(&rt).table_page_size, 350);
}

#[test]
fn tab_reaches_every_control_and_nothing_else_in_the_order_they_are_drawn() {
    for (pane, expected) in [
        (
            Pane::Appearance,
            &[
                "Appearance",
                "System",
                "Accent colour",
                "Regular",
                "Alternating row colours",
            ][..],
        ),
        (
            Pane::Editor,
            &[
                "Editor",
                "Font size",
                "Tab width",
                "Close brackets and quotes",
                "Uppercase",
            ][..],
        ),
        (Pane::Data, &["Data", "Rows per page", "Rows per query result"][..]),
    ] {
        let mut rt = shown(pane);
        assert_eq!(tab_stops(&mut rt), expected);
    }
}

#[test]
fn a_tab_shows_its_pane() {
    let mut rt = shown(Pane::Appearance);
    rt.click_by_role("tab", "Data");
    assert_eq!(rt.state.settings.pane, Pane::Data);
    assert!(rt.find_by_role("tabpanel", "Data").is_ok());
}

#[test]
fn settings_open_once_and_come_forward_after_that() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    for _ in 0..2 {
        assert!(commands::invoke(&mut s, OPEN, &mut Tx::default()));
        assert_eq!(s.windows.role(SETTINGS), Some(Role::Settings));
        assert_eq!(s.windows.focused(), Some(SETTINGS));
        assert!(
            s.current().is_none(),
            "no workspace command runs from the settings window"
        );
        s.windows.focus("workspace-0");
    }
    windows::closed(&mut s, SETTINGS, &mut Tx::default());
    assert_eq!(s.windows.role(SETTINGS), None);
    assert_eq!(s.workspaces.len(), 1);
}

#[test]
fn closing_settings_last_opens_nothing_and_closing_a_workspace_beside_it_shows_the_welcome_window() {
    let mut s = AppState::new(None);
    assert!(commands::invoke(&mut s, OPEN, &mut Tx::default()));
    windows::closed(&mut s, SETTINGS, &mut Tx::default());
    assert_eq!(s.windows.welcome(), None);
    assert!(windows::on_reopen(&mut s, false, &mut Tx::default()));
    assert_eq!(s.windows.welcome(), Some(MAIN));

    let mut s = AppState::new(None);
    let id = windows::open_workspace(&mut s, Source::demo());
    assert!(commands::invoke(&mut s, OPEN, &mut Tx::default()));
    windows::closed(&mut s, &windows::workspace_key(id), &mut Tx::default());
    assert_eq!(s.windows.welcome(), Some(MAIN));
    assert!(s.windows.is_open(SETTINGS));
}

#[test]
fn a_typed_number_counts_on_leaving_its_field_or_pressing_return() {
    let mut rt = shown(Pane::Editor);
    type_in(&mut rt, "Font size", "18");
    assert_eq!(stored(&rt).editor_font_size, 13.0, "while it is typed");
    press(&mut rt, Key::Tab);
    assert_eq!(stored(&rt).editor_font_size, 18.0);
    type_in(&mut rt, "Font size", "20");
    press(&mut rt, Key::Enter);
    assert_eq!(stored(&rt).editor_font_size, 20.0);
    type_in(&mut rt, "Font size", "99");
    press(&mut rt, Key::Tab);
    assert_eq!(stored(&rt).editor_font_size, 32.0);
    type_in(&mut rt, "Font size", "2");
    press(&mut rt, Key::Tab);
    assert_eq!(stored(&rt).editor_font_size, 8.0);
}

#[test]
fn a_stepper_goes_on_from_what_is_typed() {
    let mut rt = shown(Pane::Data);
    type_in(&mut rt, "Rows per page", "2,000");
    rt.click_by_role_in("settings-page-size", "button", "Increment");
    assert_eq!(stored(&rt).table_page_size, 2_100);
}

#[test]
fn another_pane_s_tab_stores_what_is_typed() {
    let mut rt = shown(Pane::Editor);
    type_in(&mut rt, "Font size", "18");
    rt.click_by_role("tab", "Data");
    rt.frame(FRAME);
    assert_eq!(rt.state.settings.pane, Pane::Data);
    assert_eq!(stored(&rt).editor_font_size, 18.0);
}

#[test]
fn a_number_with_its_thousands_grouped_is_read_whole_typed_or_pasted() {
    for (text, expected) in [
        ("10,000", 10_000),
        ("100,000", 100_000),
        ("2.000", 2_000),
        ("50.000", 50_000),
    ] {
        let mut rt = shown(Pane::Data);
        type_in(&mut rt, "Rows per page", text);
        assert_eq!(stored(&rt).table_page_size, 1_000, "{text} while it is typed");
        press(&mut rt, Key::Tab);
        assert_eq!(stored(&rt).table_page_size, expected, "{text} typed");
        assert_eq!(rt.state.settings.page_size.text(), expected.to_string());

        let mut rt = shown(Pane::Data);
        type_in(&mut rt, "Rows per page", "");
        rt.paste(text);
        rt.frame(FRAME);
        press(&mut rt, Key::Tab);
        assert_eq!(stored(&rt).table_page_size, expected, "{text} pasted");
    }
}

#[test]
fn what_is_no_number_goes_back_to_the_stored_one() {
    for text in ["", "abc", "1.5", "10,00", "250 rows"] {
        let mut rt = shown(Pane::Data);
        type_in(&mut rt, "Rows per page", text);
        press(&mut rt, Key::Tab);
        assert_eq!(stored(&rt).table_page_size, 1_000, "{text:?}");
        assert_eq!(rt.state.settings.page_size.text(), "1000", "{text:?}");
    }
    let mut rt = shown(Pane::Editor);
    type_in(&mut rt, "Font size", "18");
    type_in(&mut rt, "Font size", "");
    press(&mut rt, Key::Tab);
    assert_eq!(stored(&rt).editor_font_size, 13.0);
    assert_eq!(rt.state.settings.font_size.text(), "13");
}

#[test]
fn a_comma_starts_the_decimals_of_a_font_size() {
    let mut rt = shown(Pane::Editor);
    type_in(&mut rt, "Font size", "14,5");
    press(&mut rt, Key::Tab);
    assert_eq!(stored(&rt).editor_font_size, 14.5);
    assert_eq!(rt.state.settings.font_size.text(), "14.5");
}

#[test]
fn a_number_being_typed_is_stored_when_the_app_ends() {
    let mut rt = shown(Pane::Editor);
    type_in(&mut rt, "Font size", "99");
    rt.update(|s, _| crate::flush_all(s, ()));
    assert_eq!(stored(&rt).editor_font_size, 32.0);
}

#[test]
fn voiceover_hears_the_unit_and_the_hint_of_a_control() {
    let said = |pane, role: &str, name: &str| {
        shown(pane)
            .find_by_role(role, name)
            .ok()
            .and_then(|control| control.description)
    };
    for (pane, role, name, expected) in [
        (Pane::Editor, "spinbutton", "Font size", "In points."),
        (
            Pane::Editor,
            "spinbutton",
            "Tab width",
            "In spaces. How far one press of Tab indents.",
        ),
        (
            Pane::Editor,
            "switch",
            "Close brackets and quotes",
            "Typing the opening one also types the closing one.",
        ),
        (
            Pane::Appearance,
            "combobox",
            "Accent colour",
            "Marks what is selected, focused or switched on.",
        ),
    ] {
        assert_eq!(said(pane, role, name).as_deref(), Some(expected), "{name}");
    }
}

#[test]
fn no_control_is_cut_off_at_the_window_s_own_and_its_smallest_width() {
    const CONTROLS: [&str; 6] = ["tab", "radio", "switch", "spinbutton", "combobox", "button"];
    for size in [windows::SETTINGS_SIZE, windows::SETTINGS_MIN_SIZE] {
        for pane in Pane::ALL {
            let rt = shown_at(pane, size);
            let controls: Vec<_> = rt
                .elements()
                .into_iter()
                .filter(|e| CONTROLS.contains(&e.role))
                .collect();
            assert!(controls.len() > Pane::ALL.len(), "{pane:?} shows its controls");
            for control in controls {
                let [x, _, width, _] = control.rect;
                assert!(
                    x >= 0.0 && x + width <= size.0,
                    "{pane:?} at {size:?}: {:?} spans {x} to {}",
                    control.accessible_name,
                    x + width
                );
            }
        }
    }
}

#[test]
fn the_window_is_titled_after_its_pane() {
    let titled = |rt: &Runtime<AppState>, title: &str| {
        let key = format!("window-title/{title}");
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key.as_str()))
    };
    let mut rt = shown(Pane::Appearance);
    assert!(titled(&rt, "Appearance"));
    rt.click_by_role("tab", "Editor");
    rt.frame(FRAME);
    assert!(titled(&rt, "Editor") && !titled(&rt, "Appearance"));
}

/// The app with its real windows, whose main window shows a workspace.
fn app() -> (Runtime<AppState>, WorkspaceId) {
    let spec = AppSpec::new("Quary", windows::SIZE, || AppState::new(None), crate::view::view);
    let app = App::new(spec)
        .keep_running()
        .on_focus(windows::on_focus)
        .on_close(windows::on_close);
    let host = Host::new(app.handle());
    let mut rt = app.headless_runtime(windows::SIZE, Env::new(false, 2.0));
    let id = rt.state.open(Source::demo());
    rt.state.windows.opened(MAIN, Role::Workspace(id));
    rt.state.host = Some(host);
    (rt, id)
}

/// Runs the command `id` as the menu bar does: in the main window, whichever is in front.
fn pick(rt: &mut Runtime<AppState>, id: &'static str) {
    rt.update(move |s, tx| {
        commands::invoke(s, id, tx);
    });
    rt.frame(FRAME);
}

fn assert_only_settings_closed(rt: &Runtime<AppState>, id: WorkspaceId, tabs: Option<usize>) {
    assert!(rt.shared_window_keys().is_empty(), "the settings window closed");
    assert_eq!(rt.state.windows.role(SETTINGS), None);
    assert!(!rt.window_closed());
    assert_eq!(rt.state.workspace(id).map(|w| w.tabs.len()), tabs);
}

#[test]
fn close_tab_from_the_menu_closes_the_settings_window_in_front_and_no_workspace() {
    let (mut rt, id) = app();
    let tabs = rt.state.workspace(id).map(|w| w.tabs.len());
    for _ in 0..2 {
        pick(&mut rt, OPEN);
        assert_eq!(rt.shared_window_keys(), [SETTINGS]);
        assert!(commands::can_run(&rt.state, "tab.close"));
        pick(&mut rt, "tab.close");
        assert_only_settings_closed(&rt, id, tabs);
    }
}

#[test]
fn command_w_in_the_settings_window_closes_it_and_no_workspace() {
    let (mut rt, id) = app();
    let tabs = rt.state.workspace(id).map(|w| w.tabs.len());
    pick(&mut rt, OPEN);
    let pressed = rt.with_window(SETTINGS, |w| {
        w.frame(0.0);
        w.key(command('w'));
        w.frame(FRAME);
    });
    assert!(pressed.is_some(), "the settings window is open");
    rt.frame(FRAME);
    assert_only_settings_closed(&rt, id, tabs);
}

/// Opens the settings window on `pane` and types `text` in its number field `field`.
fn type_in_window(rt: &mut Runtime<AppState>, pane: Pane, field: &str, text: &str) {
    pick(rt, OPEN);
    rt.state.settings.pane = pane;
    let typed = rt.with_window(SETTINGS, |w| {
        w.frame(0.0);
        type_in(w, field, text);
    });
    assert!(typed.is_some(), "the settings window is open");
}

#[test]
fn closing_the_window_stores_the_number_being_typed_and_keeps_the_pane() {
    let (mut rt, _) = app();
    type_in_window(&mut rt, Pane::Editor, "Font size", "99");
    assert!(rt.request_close_window(SETTINGS));
    assert_eq!(stored(&rt).editor_font_size, 32.0);
    assert_eq!(rt.state.settings.pane, Pane::Editor);
    assert!(!rt.state.settings.font_size.is_focused());

    type_in_window(&mut rt, Pane::Editor, "Tab width", "99");
    let pressed = rt.with_window(SETTINGS, |w| {
        w.key(command('w'));
        w.frame(FRAME);
    });
    assert!(pressed.is_some(), "the settings window is open");
    rt.frame(FRAME);
    assert!(rt.shared_window_keys().is_empty(), "the settings window closed");
    assert_eq!(stored(&rt).editor_tab_width, 8);
}

#[test]
fn closing_the_window_changes_no_number_that_was_not_typed() {
    let (mut rt, _) = app();
    pick(&mut rt, OPEN);
    rt.state.settings.pane = Pane::Editor;
    let focused = rt.with_window(SETTINGS, |w| {
        w.frame(0.0);
        w.click_by_role("spinbutton", "Font size");
        w.frame(FRAME);
    });
    assert!(focused.is_some(), "the settings window is open");
    rt.update(|s, _| s.prefs.update(|settings| settings.editor_font_size = 20.0));
    assert!(rt.request_close_window(SETTINGS));
    assert_eq!(stored(&rt).editor_font_size, 20.0);
}

#[test]
fn closing_the_window_closes_its_open_list() {
    let mut rt = shown(Pane::Appearance);
    rt.click_by_role("combobox", "Accent colour");
    assert!(rt.state.settings.accent.is_open());
    rt.update(|s, tx| windows::closed(s, MAIN, tx));
    assert!(!rt.state.settings.accent.is_open());
}

/// A workspace window on the demo database, set up by `prepare`.
fn workspace(prepare: fn(&mut Workspace)) -> Runtime<AppState> {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(MAIN, Role::Workspace(id));
    if let Some(w) = s.workspace_mut(id) {
        w.connect();
        prepare(w);
    }
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    rt.frame(0.0);
    rt
}

/// Changes the settings, and draws the window as it is once every colour has faded to its new one.
fn change(rt: &mut Runtime<AppState>, set: fn(&mut Settings)) {
    rt.update(move |s, _| s.prefs.update(set));
    rt.frame(FRAME);
    rt.settle_all();
    rt.frame(FRAME);
}

fn open_products(w: &mut Workspace) {
    w.open_object(ObjectKind::Table, &ObjectRef::new(Some("public"), "products"));
}

fn write_query(w: &mut Workspace) {
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("SELECT * FROM \"public\".\"products\"");
    }
}

fn clear_query(w: &mut Workspace) {
    if let Some(q) = w.active_query_mut() {
        q.sql = TextEdit::new("");
    }
}

/// The heights of the grid's rows on screen, and how many of them are striped.
fn grid_rows(rt: &Runtime<AppState>) -> (Vec<f32>, usize) {
    let rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.role == "row" && e.key.as_deref().is_some_and(|key| key.parse::<u64>().is_ok()))
        .collect();
    assert!(rows.len() > 4, "the grid shows rows");
    (
        rows.iter().map(|row| row.rect[3]).collect(),
        rows.iter().filter(|row| row.fill.a > 0.0).count(),
    )
}

fn assert_grid_follows_the_settings(rt: &mut Runtime<AppState>) {
    let (heights, striped) = grid_rows(rt);
    assert!(heights.iter().all(|h| *h == 26.0), "{heights:?}");
    assert!(striped > 0);
    change(rt, |settings| settings.grid_density = Density::Compact);
    let (heights, striped) = grid_rows(rt);
    assert!(heights.iter().all(|h| *h == 22.0), "{heights:?}");
    assert!(striped > 0);
    change(rt, |settings| settings.grid_stripes = false);
    assert_eq!(grid_rows(rt).1, 0);
}

#[test]
fn a_table_tab_draws_the_row_height_and_the_stripes_the_settings_ask_for() {
    assert_grid_follows_the_settings(&mut workspace(open_products));
}

#[test]
fn a_query_result_draws_the_row_height_and_the_stripes_the_settings_ask_for() {
    let mut rt = workspace(write_query);
    pick(&mut rt, query_tab::RUN);
    assert_grid_follows_the_settings(&mut rt);
}

#[test]
fn the_editor_draws_at_the_font_size_the_settings_ask_for() {
    let mut rt = workspace(write_query);
    let face = |rt: &Runtime<AppState>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("input") && e.path.contains("sql"))
            .and_then(|e| e.text_style)
            .map(|style| (style.size, style.line_height))
    };
    assert_eq!(face(&rt), Some((13.0, 20.0)));
    change(&mut rt, |settings| settings.editor_font_size = 24.0);
    assert_eq!(face(&rt), Some((24.0, 36.0)));
}

#[test]
fn the_editor_indents_and_closes_brackets_as_the_settings_ask() {
    let sql = |rt: &Runtime<AppState>| {
        rt.state
            .current()
            .and_then(|w| w.active_query())
            .map(|q| q.sql.text.clone())
            .unwrap_or_default()
    };
    let mut rt = workspace(clear_query);
    rt.click("sql");
    rt.frame(FRAME);
    press(&mut rt, Key::Tab);
    assert_eq!(sql(&rt), "    ");
    press(&mut rt, Key::Text("(".into()));
    assert_eq!(sql(&rt), "    (");

    let mut rt = workspace(clear_query);
    change(&mut rt, |settings| {
        settings.editor_tab_width = 2;
        settings.editor_auto_close = true;
    });
    rt.click("sql");
    rt.frame(FRAME);
    press(&mut rt, Key::Tab);
    assert_eq!(sql(&rt), "  ");
    press(&mut rt, Key::Text("(".into()));
    assert_eq!(sql(&rt), "  ()");
}

#[test]
fn a_selected_sidebar_row_draws_its_row_estimate_darker_than_the_others() {
    let mut rt = workspace(open_products);
    change(&mut rt, |settings| settings.accent = Accent::Blue);
    let accent = accent_color(Accent::Blue, false).expect("blue is a colour");
    let t = Theme::new(false, accent);
    assert_ne!(t.row.secondary, t.faint_text);
    let estimates: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("rows"))
        .filter_map(|e| Some((e.path, e.text_color?)))
        .collect();
    let (selected, others): (Vec<_>, Vec<_>) = estimates
        .into_iter()
        .partition(|(path, _)| path.contains("public.products"));
    assert_eq!(selected.len(), 1, "{selected:?}");
    assert_eq!(selected[0].1, t.row.secondary);
    assert!(!others.is_empty(), "other rows show their estimate");
    for (path, ink) in others {
        assert_eq!(ink, t.faint_text, "{path}");
    }
}
