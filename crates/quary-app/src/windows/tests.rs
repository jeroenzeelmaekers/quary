use rune::{App, AppSpec, Env, QuitReason, Runtime, SharedWindowSpec, Shell, TextEdit};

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
    assert_eq!(s.windows.focused(), Some(workspace_key(b).as_str()));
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

fn edit(s: &mut AppState, id: WorkspaceId) {
    if let Some(q) = s.workspace_mut(id).and_then(Workspace::active_query_mut) {
        q.sql = TextEdit::new("SELECT 1");
    }
}

fn question(s: &AppState, id: WorkspaceId) -> Option<Question> {
    s.workspace(id).and_then(|w| w.confirm)
}

/// The app with its real close and quit hooks, whose main window shows a workspace.
fn app() -> (Runtime<AppState>, WorkspaceId) {
    let spec = AppSpec::new("Quary", SIZE, || AppState::new(None), crate::view::view);
    let mut rt = App::new(spec)
        .keep_running()
        .on_focus(on_focus)
        .on_close_request(on_close_request)
        .on_quit_request(on_quit_request)
        .on_close(on_close)
        .headless_runtime(SIZE, Env::new(false, 2.0));
    let id = rt.state.open(Source::demo());
    rt.state.windows.opened(MAIN, Role::Workspace(id));
    (rt, id)
}

#[test]
fn the_close_button_asks_before_a_window_with_edited_sql_closes() {
    let (mut rt, id) = app();
    edit(&mut rt.state, id);
    assert_eq!(rt.request_close(), CloseResponse::Defer);
    assert!(!rt.window_closed());
    assert_eq!(question(&rt.state, id), Some(Question::Window));
    assert_eq!(rt.request_close(), CloseResponse::Defer);
    if let Some(w) = rt.state.workspace_mut(id) {
        w.cancel_close();
        assert_eq!(w.active_query().map(|q| q.sql.text.as_str()), Some("SELECT 1"));
        if let Some(q) = w.active_query_mut() {
            q.mark_saved();
        }
    }
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(rt.window_closed() && rt.state.workspace(id).is_none());
}

#[test]
fn quitting_asks_while_any_window_has_edited_sql() {
    let (mut rt, id) = app();
    edit(&mut rt.state, id);
    assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Defer);
    assert!(!rt.quitted());
    assert_eq!(question(&rt.state, id), Some(Question::Quit));
    if let Some(w) = rt.state.workspace_mut(id) {
        w.cancel_close();
        if let Some(q) = w.active_query_mut() {
            q.mark_saved();
        }
    }
    assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Quit);
    assert!(rt.quitted());
}

#[test]
fn only_the_window_in_front_with_something_to_lose_asks_to_quit() {
    let mut s = welcome();
    let ids = [0; 3].map(|_| open_workspace(&mut s, Source::demo()));
    let asked = |s: &AppState| ids.map(|id| question(s, id) == Some(Question::Quit));
    assert_eq!(on_quit_request(&mut s, &mut tx()), QuitResponse::Quit);
    edit(&mut s, ids[0]);
    edit(&mut s, ids[1]);
    assert_eq!(on_quit_request(&mut s, &mut tx()), QuitResponse::Defer);
    assert_eq!(asked(&s), [true, false, false]);
    assert_eq!(s.windows.focused(), Some(workspace_key(ids[0]).as_str()));
    s.windows.focus(&workspace_key(ids[1]));
    assert_eq!(on_quit_request(&mut s, &mut tx()), QuitResponse::Defer);
    assert_eq!(asked(&s), [true, false, false], "one window asks at a time");
    if let Some(w) = s.workspace_mut(ids[0]) {
        w.cancel_close();
    }
    s.windows.focus(&workspace_key(ids[1]));
    assert_eq!(on_quit_request(&mut s, &mut tx()), QuitResponse::Defer);
    assert_eq!(asked(&s), [false, true, false]);
}

#[test]
fn the_welcome_window_closes_without_asking() {
    let mut s = welcome();
    let id = open_workspace(&mut s, Source::demo());
    edit(&mut s, id);
    assert_eq!(on_close_request(&mut s, &mut tx()), CloseResponse::Close);
    assert_eq!(question(&s, id), None);
}

#[test]
fn the_question_takes_the_place_of_an_open_context_menu() {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(MAIN, Role::Workspace(id));
    edit(&mut s, id);
    if let Some(w) = s.workspace_mut(id) {
        w.sidebar.menu = Some(("schema/public".into(), rune::PointerPress { x: 0.0, y: 0.0 }));
    }
    assert_eq!(on_close_request(&mut s, &mut tx()), CloseResponse::Defer);
    assert!(s.workspace(id).is_some_and(|w| w.sidebar.menu.is_none()));
}

#[test]
fn a_question_takes_the_place_of_the_one_about_clearing_the_history() {
    let ask_to_close_the_tab = |s: &mut AppState, id: WorkspaceId| {
        if let Some(w) = s.workspace_mut(id) {
            w.close_active();
        }
    };
    let asks: [fn(&mut AppState, WorkspaceId); 3] = [
        |s, _| assert_eq!(on_close_request(s, &mut tx()), CloseResponse::Defer),
        |s, _| assert_eq!(on_quit_request(s, &mut tx()), QuitResponse::Defer),
        ask_to_close_the_tab,
    ];
    for ask in asks {
        let mut s = AppState::new(None);
        let id = s.open(Source::demo());
        s.windows.opened(MAIN, Role::Workspace(id));
        edit(&mut s, id);
        if let Some(w) = s.workspace_mut(id) {
            w.history.ask_to_clear();
        }
        ask(&mut s, id);
        assert!(question(&s, id).is_some());
        assert!(s.workspace(id).is_some_and(|w| !w.history.is_clearing()));
    }
}

/// Opens another workspace window with the real hooks beside those of `rt`.
fn beside(rt: &mut Runtime<AppState>) -> WorkspaceId {
    let id = rt.state.open(Source::demo());
    let key = workspace_key(id);
    rt.state.windows.opened(&key, Role::Workspace(id));
    let spec = SharedWindowSpec::new(key, "Quary", SIZE, crate::view::view)
        .on_focus(on_focus)
        .on_close_request(on_close_request)
        .on_close(on_close);
    rt.update(move |_, tx| {
        tx.open_shared_window(spec);
    });
    id
}

fn bring_to_front(rt: &mut Runtime<AppState>, id: WorkspaceId) {
    let shown = rt.with_window(&workspace_key(id), |w| {
        w.window_focus(true);
    });
    assert!(shown.is_some(), "the window is open");
}

#[test]
fn closing_a_window_behind_another_leaves_commands_with_the_one_in_front() {
    let (mut rt, a) = app();
    let b = beside(&mut rt);
    let c = beside(&mut rt);
    bring_to_front(&mut rt, b);
    assert!(rt.request_close_window(&workspace_key(c)));
    assert!(rt.state.workspace(c).is_none() && rt.state.workspace(a).is_some());
    assert_eq!(rt.focused_window_key(), Some(workspace_key(b).as_str()));
    assert_eq!(rt.state.windows.current_workspace(), Some(b));
}

#[test]
fn closing_the_window_in_front_leaves_commands_with_the_one_before_it() {
    let (mut rt, a) = app();
    let b = beside(&mut rt);
    let c = beside(&mut rt);
    bring_to_front(&mut rt, c);
    bring_to_front(&mut rt, b);
    assert!(rt.request_close_window(&workspace_key(b)));
    assert_eq!(
        rt.state.windows.current_workspace(),
        Some(c),
        "not {a:?}, the first open"
    );
}

#[test]
fn a_window_behind_another_comes_forward_to_ask_and_closes_once_confirmed() {
    let (mut rt, _) = app();
    let b = beside(&mut rt);
    let c = beside(&mut rt);
    let key = workspace_key(c);
    edit(&mut rt.state, c);
    bring_to_front(&mut rt, b);
    assert!(!rt.request_close_window(&key));
    assert_eq!(question(&rt.state, c), Some(Question::Window));
    assert_eq!(rt.focused_window_key(), Some(key.as_str()));
    assert_eq!(rt.state.windows.current_workspace(), Some(c));
    let clicked = rt.with_window(&key, |w| w.click("confirm/close"));
    assert!(clicked.is_some());
    assert!(!rt.shared_window_keys().contains(&key.as_str()));
    assert!(rt.state.workspace(c).is_none() && rt.state.workspace(b).is_some());
    assert_eq!(rt.state.windows.current_workspace(), Some(b));
}

#[test]
fn confirming_the_question_closes_the_window_or_quits_the_app() {
    let (mut rt, id) = app();
    edit(&mut rt.state, id);
    assert_eq!(rt.request_close(), CloseResponse::Defer);
    assert_eq!(rt.take_shell_request(), None);
    rt.click("confirm/close");
    assert_eq!(rt.take_shell_request(), Some(Shell::Close));
    assert_eq!(rt.request_quit(QuitReason::User), QuitResponse::Defer);
    assert_eq!(rt.take_shell_request(), None);
    rt.click("confirm/close");
    assert_eq!(rt.take_shell_request(), Some(Shell::Quit));
}
