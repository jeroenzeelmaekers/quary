use rune::TextEdit;

use super::*;
use crate::commands;
use crate::query_tab;

fn tx() -> Tx {
    Tx::default()
}

/// The app as it starts without a workspace to open: the main window is the welcome window.
fn welcome() -> AppState {
    let mut s = AppState::new(None);
    s.windows.opened(MAIN, Role::Welcome);
    s
}

fn grid_len(s: &AppState, id: WorkspaceId) -> Option<usize> {
    s.workspace(id)?.active_query().map(|q| q.grid().map_or(0, |g| g.len()))
}

#[test]
fn opening_a_workspace_gives_it_a_window_and_focus() {
    let mut s = welcome();
    let id = open_workspace(&mut s, Source::demo());
    let key = workspace_key(id);
    assert_eq!(s.windows.role(&key), Some(Role::Workspace(id)));
    assert_eq!(s.windows.focused(), Some(key.as_str()));
    assert_eq!(s.current().map(|w| w.id), Some(id));
    assert!(matches!(
        s.current().map(|w| &w.conn),
        Some(crate::workspace::Conn::Ready(_))
    ));
}

#[test]
fn commands_act_on_the_focused_window_s_workspace() {
    let mut s = welcome();
    let a = open_workspace(&mut s, Source::demo());
    let b = open_workspace(&mut s, Source::demo());
    assert_eq!(s.windows.current_workspace(), Some(b));
    s.windows.focus(&workspace_key(a));
    assert_eq!(s.windows.current_workspace(), Some(a));
    s.windows.focus(MAIN);
    assert_eq!(s.windows.current_workspace(), None);
    assert!(!commands::is_enabled(&s, query_tab::RUN));
    s.windows.focus("workspace-99");
    assert_eq!(s.windows.focused(), Some(MAIN));
}

#[test]
fn two_workspaces_run_their_own_queries_without_sharing_state() {
    let mut s = welcome();
    let a = open_workspace(&mut s, Source::demo());
    let b = open_workspace(&mut s, Source::demo());
    for (id, sql) in [
        (a, "SELECT * FROM \"public\".\"products\""),
        (b, "SELECT * FROM \"public\".\"customers\""),
    ] {
        s.windows.focus(&workspace_key(id));
        if let Some(q) = s.current_mut().and_then(|w| w.active_query_mut()) {
            q.sql = TextEdit::new(sql);
        }
        assert!(commands::invoke(&mut s, query_tab::RUN, &mut tx()));
    }
    assert_eq!(grid_len(&s, a), Some(480));
    assert_eq!(grid_len(&s, b), Some(2_500));
}

#[test]
fn before_any_window_takes_focus_commands_reach_the_first_workspace() {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(MAIN, Role::Workspace(id));
    assert_eq!(s.windows.focused(), None);
    assert_eq!(s.current().map(|w| w.id), Some(id));
}

#[test]
fn closing_a_workspace_window_closes_its_workspace() {
    let mut s = welcome();
    let a = open_workspace(&mut s, Source::demo());
    let b = open_workspace(&mut s, Source::demo());
    s.windows.focus(&workspace_key(a));
    closed(&mut s, &workspace_key(a), &mut tx());
    assert!(s.workspace(a).is_none());
    assert!(s.workspace(b).is_some());
    assert!(!s.windows.is_open(&workspace_key(a)));
    assert_eq!(s.windows.focused(), None);
    assert_eq!(s.windows.current_workspace(), Some(b));
}

#[test]
fn closing_the_last_workspace_window_shows_the_welcome_window() {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(MAIN, Role::Workspace(id));
    closed(&mut s, MAIN, &mut tx());
    assert!(s.workspaces.is_empty());
    assert_eq!(s.windows.welcome(), Some(MAIN));
    assert_eq!(s.windows.focused(), Some(MAIN));
}

#[test]
fn closing_the_welcome_window_leaves_the_app_running_without_one() {
    let mut s = welcome();
    closed(&mut s, MAIN, &mut tx());
    assert_eq!(s.windows.welcome(), None);
    assert!(on_reopen(&mut s, false, &mut tx()));
    assert_eq!(s.windows.welcome(), Some(MAIN));
}

#[test]
fn reopening_with_a_window_left_leaves_it_to_rune() {
    let mut s = welcome();
    open_workspace(&mut s, Source::demo());
    assert!(!on_reopen(&mut s, false, &mut tx()));
}

#[test]
fn the_welcome_window_opens_beside_a_main_window_that_shows_a_workspace() {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(MAIN, Role::Workspace(id));
    assert!(commands::invoke(&mut s, SHOW_WELCOME, &mut tx()));
    assert_eq!(s.windows.welcome(), Some(WELCOME));
    assert_eq!(s.windows.role(MAIN), Some(Role::Workspace(id)));
    assert!(commands::invoke(&mut s, SHOW_WELCOME, &mut tx()));
    assert_eq!(s.windows.open.len(), 2);
}

#[test]
fn closing_a_workspace_while_the_welcome_window_shows_opens_no_other() {
    let mut s = welcome();
    let id = open_workspace(&mut s, Source::demo());
    closed(&mut s, &workspace_key(id), &mut tx());
    assert_eq!(s.windows.open.len(), 1);
    assert_eq!(s.windows.welcome(), Some(MAIN));
}

#[test]
fn cycling_moves_focus_to_the_next_window_and_wraps() {
    let mut s = welcome();
    assert!(!commands::is_enabled(&s, CYCLE));
    let a = open_workspace(&mut s, Source::demo());
    let b = open_workspace(&mut s, Source::demo());
    let order = [MAIN.to_owned(), workspace_key(a), workspace_key(b)];
    s.windows.focus(MAIN);
    for expected in order.iter().cycle().skip(1).take(4) {
        assert!(commands::invoke(&mut s, CYCLE, &mut tx()));
        assert_eq!(s.windows.focused(), Some(expected.as_str()));
    }
}

#[test]
fn a_window_reused_for_another_role_shows_only_that() {
    let mut w = Windows::default();
    w.opened(MAIN, Role::Welcome);
    w.opened(MAIN, Role::Workspace(WorkspaceId(4)));
    assert_eq!(w.open.len(), 1);
    assert_eq!(w.welcome(), None);
    assert!(w.has_workspace());
    assert_eq!(w.closed(MAIN), Some(Role::Workspace(WorkspaceId(4))));
    assert_eq!(w.closed(MAIN), None);
    assert_eq!(w.next(), None);
}

#[test]
fn the_welcome_window_is_active_when_it_has_focus_or_is_all_there_is() {
    let mut s = welcome();
    assert!(s.windows.welcome_active());
    let id = open_workspace(&mut s, Source::demo());
    assert!(!s.windows.welcome_active());
    s.windows.focus(MAIN);
    assert!(s.windows.welcome_active());
    s.windows.focus(&workspace_key(id));
    assert!(!s.windows.welcome_active());
}

#[test]
fn a_preferences_problem_is_announced_and_shown_until_it_is_over() {
    use crate::prefs::{News, Problem};

    let mut s = welcome();
    let mut tx = tx();
    let settings = Problem::saving("settings.json", "disk full");
    let ui_state = Problem::saving("ui-state.json", "disk full");
    let unread = Problem {
        file: "settings.json",
        text: "settings.json could not be read".to_owned(),
        until_saved: false,
    };
    for problem in [&settings, &unread, &ui_state, &settings] {
        s.prefs_news(News::Problem(problem.clone()), &mut tx);
    }
    assert_eq!(tx.requested().announcements().count(), 4);
    s.welcome.notice = Some("The connection was kept".to_owned());
    assert_eq!(s.prefs_problems, [unread.clone(), ui_state.clone(), settings]);
    assert_eq!(s.prefs_notice().map(|text| text.lines().count()), Some(3));

    s.prefs_news(News::Saved("settings.json"), &mut tx);
    assert_eq!(s.prefs_problems, [unread, ui_state]);
    s.prefs_problems.clear();
    assert_eq!(s.prefs_notice(), None);
}
