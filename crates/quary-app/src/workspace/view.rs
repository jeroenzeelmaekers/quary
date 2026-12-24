//! A workspace's window: the sidebar beside the tab strip and the active tab, under a toolbar that
//! runs or stops it.

use rune::{Cx, El, Tx, col};
use rune_kit::shell::{SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::commands;
use crate::query_tab::QueryTab;
use crate::state::AppState;
use crate::ui::{self, Theme};
use crate::{diagnostics, history, query_tab, sidebar, table_tab};

use super::{Tab, TabAt, TabKind, Workspace, confirm, strip};

fn tab_pane(s: &AppState, w: &Workspace, tab: &Tab, cx: &mut Cx<AppState>, t: &Theme, layer: &mut Vec<El>) -> El {
    let at = TabAt {
        workspace: w.id,
        tab: tab.id,
    };
    match &tab.kind {
        TabKind::Query(query) => query_tab::view(s, w, query, at, cx, t, layer),
        TabKind::Table(table) => table_tab::view(s, w, table, at, t, layer),
    }
}

/// A toolbar button for the command `id`: its title, its shortcut, and enabled while it is.
fn command_button(s: &AppState, id: &'static str, k: &rune_kit::Kit) -> El {
    let title = commands::find(id).map_or(id, |c| c.title);
    let shortcut = commands::shortcut(s, id);
    let mut button = Button::new(title)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        });
    if !shortcut.is_empty() {
        button = button.shortcut(shortcut);
    }
    if let Some(reason) = commands::missing(s, id) {
        button = button.help(reason);
    }
    button.build(k)
}

pub fn view(s: &AppState, w: &Workspace, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx);
    let k = &t.kit;
    let id = w.id;
    let tab = w.active();
    let mut layer = Vec::new();
    let pane = match tab {
        Some(tab) => tab_pane(s, w, tab, cx, &t, &mut layer).key(Tab::key(tab.id)),
        None => col().key("empty").w_full().grow(1.0).min_h(0.0),
    };
    let mut main = col()
        .key("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT);
    if let Some(problem) = s.prefs_notice() {
        let notice = ui::notice(
            "workspace/prefs",
            &problem,
            "Dismiss the preferences message",
            |s| s.prefs_problems.clear(),
            &t,
        );
        main = main.child(notice.px(t.space.lg).py(t.space.sm)).child(ui::rule(&t));
    }
    let main = main.child(strip::view(s, w, cx, &t)).child(ui::rule(&t)).child(pane);
    let title = tab.map_or("", |t| t.title.as_str());
    let loading = w.active_query().is_some_and(QueryTab::is_running);
    let (command, key) = if w.active_table().is_some() {
        (table_tab::REFRESH, "refresh")
    } else if loading {
        (query_tab::STOP, "stop")
    } else {
        (query_tab::RUN, "run")
    };
    let action = command_button(s, command, k).key(key);
    diagnostics::prompt(s, cx.window_key(), &t, &mut layer);
    confirm::view(s, w, &t, &mut layer);
    history::confirm(w, &t, &mut layer);
    let sidebar = sidebar::view(s, w, &t, &mut layer);
    let window = SplitView::new(main)
        .sidebar(
            &w.sidebar.pane,
            move |s: &mut AppState| sidebar::pane_mut(s, id),
            sidebar,
        )
        .inspector(
            &w.history.pane,
            move |s: &mut AppState| history::pane_mut(s, id),
            history::view(s, w, &t),
        )
        .toolbar(Toolbar::new().title(title).trailing(action))
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .reduced_motion(cx.is_reduced_motion())
        .build(k);
    rune_kit::root(window, layer)
}
