//! A workspace's window: the sidebar beside the active tab, under a toolbar that runs or stops it.

use quary_core::grid::Status;
use rune::{Cx, El, KeyEvent, col};
use rune_kit::shell::{self, SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::state::AppState;
use crate::ui::Theme;
use crate::{query_tab, sidebar};

use super::{Tab, TabAt, TabKind, Workspace};

fn tab_pane(s: &AppState, w: &Workspace, tab: &Tab, t: &Theme) -> El {
    let at = TabAt {
        workspace: w.id,
        tab: tab.id,
    };
    match &tab.kind {
        TabKind::Query(query) => query_tab::view(s, w, query, at, t),
    }
}

pub fn view(s: &AppState, w: &Workspace, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx);
    let k = &t.kit;
    let id = w.id;
    let tab = w.active();
    let main = match tab {
        Some(tab) => tab_pane(s, w, tab, &t),
        None => col().key("main").w_full().h_full().min_h(0.0),
    };
    let title = tab.map_or("", |t| t.title.as_str());
    let loading = w.active_query().is_some_and(|q| q.grid.status == Status::Loading);
    let action = if loading {
        Button::new("Stop")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut AppState| {
                if let Some(workspace) = s.workspace_mut(id) {
                    workspace.cancel_active();
                }
            })
            .build(k)
            .key("stop")
    } else {
        Button::new("Run")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .shortcut("⌘↩")
            .on_press(move |s: &mut AppState| {
                if let Some(workspace) = s.workspace_mut(id) {
                    workspace.run_active();
                }
            })
            .build(k)
            .key("run")
    };
    SplitView::new(main)
        .sidebar(
            &w.sidebar.pane,
            move |s: &mut AppState| sidebar::pane_mut(s, id),
            sidebar::view(w, &t),
        )
        .toolbar(Toolbar::new().title(title).trailing(action))
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .reduced_motion(cx.is_reduced_motion())
        .build(k)
}

pub fn on_key(w: &mut Workspace, ev: &KeyEvent) -> bool {
    if shell::is_sidebar_toggle(ev) {
        w.sidebar.pane.toggle();
        return true;
    }
    if ev.is_command('r') {
        w.run_active();
        return true;
    }
    false
}
