//! A workspace's window: the sidebar beside the tab strip and the active tab, under a toolbar that
//! runs or stops it.

use rune::{Cx, El, Tx, col};
use rune_kit::shell::{SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant};

use crate::commands;
use crate::query_tab::QueryTab;
use crate::state::AppState;
use crate::table_tab::commit::changes_label;
use crate::ui::icons::Icon;
use crate::ui::{self, Theme};
use crate::{diagnostics, history, query_tab, row_detail, sidebar, sql_file, table_tab, unsaved, windows};

use super::{Tab, TabAt, TabKind, Workspace, confirm, connection, pill, strip};

/// Below this width of the main pane the toolbar's buttons are icons, so the connection pill
/// keeps room for its environment tag.
const COMPACT_BELOW: f32 = 400.0;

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

/// A toolbar button for the command `id`: its title, or `title`, its shortcut, and enabled while it is.
fn command_button(s: &AppState, id: &'static str, title: Option<String>, k: &rune_kit::Kit) -> El {
    let title = title.unwrap_or_else(|| commands::find(id).map_or(id, |c| c.title).to_owned());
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

/// [`command_button`] as an icon, with the title and the shortcut in its tooltip.
fn compact_button(s: &AppState, id: &'static str, icon: Icon, title: Option<String>, k: &rune_kit::Kit) -> El {
    let title = title.unwrap_or_else(|| commands::find(id).map_or(id, |c| c.title).to_owned());
    let shortcut = commands::shortcut(s, id);
    let mut button = IconButton::new(icon.svg())
        .variant(IconButtonVariant::Ghost)
        .label(title.clone())
        .help(title)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        });
    if !shortcut.is_empty() {
        button = button.shortcut(shortcut);
    }
    button.build(k)
}

/// The toolbar button that shows and hides the row detail panel.
fn detail_button(s: &AppState, w: &Workspace, t: &Theme) -> El {
    let shown = row_detail::is_shown(w);
    let label = if shown { "Hide Row Detail" } else { "Show Row Detail" };
    let keys = commands::shortcut(s, row_detail::TOGGLE);
    let button = IconButton::new(Icon::RowDetail.svg())
        .variant(if shown {
            IconButtonVariant::Ghost
        } else {
            IconButtonVariant::GhostMuted
        })
        .label(label)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, row_detail::TOGGLE, tx);
        })
        .build(&t.kit)
        .key("toggle-row-detail");
    if keys.is_empty() {
        button
    } else {
        button.help(format!("{label} ({keys})"))
    }
}

pub fn view(s: &AppState, w: &Workspace, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx, &s.prefs.get());
    let k = &t.kit;
    let id = w.id;
    let tab = w.active();
    let mut layer = vec![windows::titled(w.title())];
    let pane = match (connection::page(s, w, &t), tab) {
        (Some(page), _) => page,
        (None, Some(tab)) => tab_pane(s, w, tab, cx, &t, &mut layer).key(Tab::key(tab.id)),
        (None, None) => col().key("empty").w_full().grow(1.0).min_h(0.0),
    };
    let mut main = col()
        .key("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT)
        .children(pill::production_edge(w, &t));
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
    if let Some(note) = w.server_note() {
        let hint = ui::hint(
            "workspace/server",
            note,
            "Dismiss the message about the server",
            move |s| {
                if let Some(w) = s.workspace_mut(id) {
                    w.dismiss_note();
                }
            },
            &t,
        );
        main = main.child(hint.px(t.space.lg).py(t.space.sm)).child(ui::rule(&t));
    }
    let main = main
        .children(sql_file::line(w, &t))
        .child(strip::view(s, w, cx, &t))
        .child(ui::rule(&t))
        .children(connection::banner(s, w, &t))
        .children(unsaved::offer(s, w, &t))
        .child(pane);
    let title = tab.map_or("", |t| t.title.as_str());
    let loading = w.active_query().is_some_and(QueryTab::is_running);
    let (command, key, icon) = if let Some(table) = w.active_table() {
        (table.refresh_command(), "refresh", Icon::Refresh)
    } else if loading {
        (query_tab::STOP, "stop", Icon::Stop)
    } else {
        (query_tab::RUN, "run", Icon::Run)
    };
    let compact = cx.layout_with("main", |rect| rect[2] < COMPACT_BELOW).unwrap_or(false);
    let button = |command, icon, title| match compact {
        true => compact_button(s, command, icon, title, k),
        false => command_button(s, command, title, k),
    };
    let action = button(command, icon, None).key(key);
    let committable = w
        .active_table()
        .filter(|table| !table.shows_structure() && (table.can_commit() || table.is_committing()));
    let edited = committable.map(|table| table.staged_counts());
    let commit = edited.filter(|counts| counts.total() > 0).map(|counts| {
        let title = format!("Commit: {}", changes_label(counts));
        button(table_tab::commit::COMMIT, Icon::Commit, Some(title)).key("commit")
    });
    let connection = pill::view(w, &t);
    pill::info(w, &t, &mut layer);
    let toolbar = Toolbar::new().center(connection).label(title);
    let toolbar = match commit {
        Some(commit) => toolbar.trailing(commit),
        None => toolbar,
    };
    diagnostics::prompt(s, cx.window_key(), &t, &mut layer);
    sql_file::sheet(w, &t, &mut layer);
    confirm::view(w, &t, &mut layer);
    history::confirm(w, &t, &mut layer);
    let sidebar = sidebar::view(s, w, &t, &mut layer);
    w.row_detail.measure(cx.window_width());
    let mut window = SplitView::new(main)
        .sidebar(
            &w.sidebar.pane,
            move |s: &mut AppState| sidebar::pane_mut(s, id),
            sidebar,
        )
        .toolbar(toolbar.trailing(action).trailing(detail_button(s, w, &t)))
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .reduced_motion(cx.is_reduced_motion());
    let (history, detail) = (history::view(s, w, &t), row_detail::view(s, w, &t));
    window = if w.history.pane.is_open() || w.history.pane.is_resizing() {
        window
            .inspector(
                &w.history.pane,
                move |s: &mut AppState| history::pane_mut(s, id),
                history,
            )
            .grip_labels("", "Resize query history")
    } else {
        window
            .inspector(
                &w.row_detail.pane(),
                move |s: &mut AppState| row_detail::pane_mut(s, id),
                detail,
            )
            .grip_labels("", "Resize row detail")
    };
    if w.row_detail.is_open() {
        window = window.main_min_width(row_detail::room_for_grid(w));
    }
    rune_kit::root(window.build(k), layer)
}
