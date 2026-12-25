//! The settings window's view: tabs for the panes over the settings of the one shown.

use quary_core::format::KeywordCase;
use quary_core::prefs::{Accent, Appearance, Density, Settings};
use rune::{Cx, El, ScrollSpec, Tx, col, el, row};
use rune_kit::shell::Page;
use rune_kit::{NumberField, SegmentedControl, Select, SelectAppearance, SelectOption, SelectState, Switch};

use crate::state::AppState;
use crate::ui::theme::accent_color;
use crate::ui::{self, Theme, form};
use crate::windows;

use super::numbers::{FONT_SIZE, Number, PAGE_SIZE, ROW_CAP, TAB_WIDTH};
use super::{Pane, SettingsWindow};

const TABS: &str = "Settings";
const PANEL: &str = "settings-panel";
const NUMBER_WIDTH: f32 = 140.0;
const PICKER_WIDTH: f32 = 160.0;

/// Radio buttons for the choices of `all`, the one in use picked.
fn choice<T: Copy + PartialEq + 'static>(
    key: &'static str,
    label: &str,
    all: &'static [T],
    name: fn(T) -> &'static str,
    current: T,
    set: fn(&mut Settings, T),
    t: &Theme,
) -> El {
    let labels: Vec<&str> = all.iter().map(|choice| name(*choice)).collect();
    SegmentedControl::new(&labels, all.iter().position(|choice| *choice == current))
        .fit()
        .label(label)
        .on_pick(move |s: &mut AppState, at: usize, _: &mut Tx| {
            if let Some(choice) = all.get(at).copied() {
                s.prefs.update(|settings| set(settings, choice));
            }
        })
        .build(&t.kit)
        .key(key)
}

/// The row of a setting that is on or off.
fn switch(key: &'static str, label: &str, hint: Option<&str>, on: bool, flip: fn(&mut Settings), t: &Theme) -> El {
    let mut control = Switch::new(on)
        .label(label)
        .hide_label()
        .on_toggle(move |s: &mut AppState| s.prefs.update(flip))
        .build(&t.kit)
        .key(key);
    if let Some(hint) = hint {
        control = control.description(hint);
    }
    form::setting(label, hint, control, t)
}

/// The row of a number, with its field. What is typed counts on leaving the field or pressing
/// Return, and the steppers count at once.
fn number(n: &'static Number, window: &SettingsWindow, settings: &Settings, t: &Theme) -> El {
    let said = match n.hint {
        Some(hint) => format!("In {}. {hint}", n.unit_name),
        None => format!("In {}.", n.unit_name),
    };
    let field = NumberField::new((n.state)(window))
        .label(n.label)
        .description(said)
        .codec(n.typed)
        .suffix(n.unit)
        .stepper(true)
        .width(Some(NUMBER_WIDTH))
        .controlled_value(Some((n.get)(settings)))
        .on_edit(move |s: &mut AppState| (n.state_mut)(&mut s.settings))
        .on_commit(move |s: &mut AppState, value: Option<f64>| {
            if let Some(value) = value {
                s.prefs.update(|settings| (n.set)(settings, value));
            }
        });
    form::setting(n.label, n.hint, field.build(&t.kit).key(n.key), t)
}

const KEYWORDS_HINT: &str = "How Format writes them.";
const ACCENT_HINT: &str = "Marks what is selected, focused or switched on.";

fn swatch(accent: &str, dark: bool) -> Option<El> {
    let accent = Accent::ALL.into_iter().find(|a| a.label() == accent)?;
    let fill = accent_color(accent, dark)?;
    Some(el().size(10.0, 10.0).radius(5.0).fill(fill))
}

fn accent_picker(current: Accent, state: &SelectState, t: &Theme, popups: &mut Vec<El>) -> El {
    let dark = t.dark;
    let options: Vec<SelectOption> = Accent::ALL
        .iter()
        .map(|accent| SelectOption::new(accent.label(), accent.label()))
        .collect();
    let mut select = Select::options("settings-accent", options)
        .label("Accent colour")
        .current(Some(current.label()))
        .appearance(SelectAppearance::Field)
        .width(PICKER_WIDTH)
        .option_leading(move |option| swatch(option.id, dark))
        .open_state(state, |s: &mut AppState| &mut s.settings.accent)
        .on_choose(|s: &mut AppState, id: &str, _: &mut Tx| {
            if let Some(accent) = Accent::ALL.into_iter().find(|a| a.label() == id) {
                s.prefs.update(|settings| settings.accent = accent);
            }
        });
    if let Some(dot) = swatch(current.label(), dark) {
        select = select.leading(dot);
    }
    select.build(&t.kit, popups).description(ACCENT_HINT)
}

fn appearance(window: &SettingsWindow, settings: &Settings, t: &Theme, popups: &mut Vec<El>) -> El {
    let rows = [
        form::setting(
            "Appearance",
            None,
            choice(
                "settings-appearance",
                "Appearance",
                &Appearance::ALL,
                Appearance::label,
                settings.appearance,
                |settings, appearance| settings.appearance = appearance,
                t,
            ),
            t,
        ),
        form::setting(
            "Accent colour",
            Some(ACCENT_HINT),
            accent_picker(settings.accent, &window.accent, t, popups),
            t,
        ),
        form::setting(
            "Table row height",
            None,
            choice(
                "settings-density",
                "Table row height",
                &Density::ALL,
                Density::label,
                settings.grid_density,
                |settings, density| settings.grid_density = density,
                t,
            ),
            t,
        ),
        switch(
            "settings-stripes",
            "Alternating row colours",
            None,
            settings.grid_stripes,
            |settings| settings.grid_stripes = !settings.grid_stripes,
            t,
        ),
    ];
    form::settings(rows, t)
}

fn editor(window: &SettingsWindow, settings: &Settings, t: &Theme) -> El {
    let rows = [
        number(&FONT_SIZE, window, settings, t),
        number(&TAB_WIDTH, window, settings, t),
        switch(
            "settings-auto-close",
            "Close brackets and quotes",
            Some("Typing the opening one also types the closing one."),
            settings.editor_auto_close,
            |settings| settings.editor_auto_close = !settings.editor_auto_close,
            t,
        ),
        form::setting(
            "Keywords",
            Some(KEYWORDS_HINT),
            choice(
                "settings-keyword-case",
                "Keywords",
                &KeywordCase::ALL,
                KeywordCase::label,
                settings.keyword_case,
                |settings, case| settings.keyword_case = case,
                t,
            )
            .description(KEYWORDS_HINT),
            t,
        ),
    ];
    form::settings(rows, t)
}

fn data(window: &SettingsWindow, settings: &Settings, t: &Theme) -> El {
    let rows = [
        number(&PAGE_SIZE, window, settings, t),
        number(&ROW_CAP, window, settings, t),
    ];
    form::settings(rows, t)
}

fn tabs(pane: Pane, t: &Theme) -> El {
    let labels = Pane::ALL.map(Pane::label);
    let mut control = SegmentedControl::new(&labels, Pane::ALL.iter().position(|p| *p == pane))
        .as_tabs()
        .fit()
        .label(TABS)
        .on_pick(|s: &mut AppState, at: usize, _: &mut Tx| {
            if let Some(pane) = Pane::ALL.get(at).copied() {
                s.settings.pane = pane;
            }
        });
    for at in 0..Pane::ALL.len() {
        control = control.controls(at, PANEL);
    }
    row()
        .w_full()
        .justify_center()
        .child(control.build(&t.kit).key("settings-tabs"))
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let settings = s.prefs.get();
    let t = Theme::of(cx, &settings);
    let window = &s.settings;
    let mut popups = vec![windows::titled(window.pane.label().to_owned())];
    let pane = match window.pane {
        Pane::Appearance => appearance(window, &settings, &t, &mut popups),
        Pane::Editor => editor(window, &settings, &t),
        Pane::Data => data(window, &settings, &t),
    };
    let mut content = col().w_full().max_w(t.size.message).gap(t.space.xxl);
    if let Some(problem) = s.prefs_notice() {
        content = content.child(ui::notice(
            "settings-prefs",
            &problem,
            "Dismiss the preferences message",
            |s| s.prefs_problems.clear(),
            &t,
        ));
    }
    let content = content
        .child(tabs(window.pane, &t))
        .child(pane.key(PANEL).role("tabpanel").label(window.pane.label()));
    let page = col()
        .key("settings")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(col().w_full().items_center().padding(t.space.xxl).child(content));
    let page = Page::new(page)
        .title(window.pane.label())
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .build(&t.kit);
    rune_kit::root(page, popups)
}
