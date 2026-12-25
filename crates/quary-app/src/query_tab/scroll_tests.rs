//! The editor as it is laid out and drawn, scrolled by the caret, by a jump and by the wheel.

use quary_core::driver::Event;
use quary_core::error::DbError;
use quary_core::object::ObjectKind;
use quary_core::split::{Flavor, RunScope};
use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime, TextEdit};

use super::QueryTab;
use super::commands::JUMP_TO_ERROR;
use crate::session::RunUpdate;
use crate::source::Source;
use crate::state::AppState;
use crate::ui::theme::SIZE;
use crate::{commands, windows};

const FRAME: f64 = 1.0 / 60.0;
/// Closer than this, in points, two edges are the same.
const SAME: f32 = 0.5;

/// A window whose query tab `prepare` filled, with the focus in the editor.
fn window(prepare: impl FnOnce(&mut QueryTab)) -> Runtime<AppState> {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    w.open_query_tab();
    prepare(w.active_query_mut().expect("a query tab is active"));
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    rt.frame(0.0);
    rt.click("sql");
    draw(&mut rt);
    place_caret(&mut rt, 0);
    assert!(part(&rt, "input").focused, "the editor has the focus");
    rt
}

fn holding(sql: &str) -> Runtime<AppState> {
    window(|q| q.sql = TextEdit::new(sql))
}

fn draw(rt: &mut Runtime<AppState>) {
    for _ in 0..3 {
        rt.frame(FRAME);
    }
}

fn place_caret(rt: &mut Runtime<AppState>, at: usize) {
    rt.update(|s, _| {
        let q = s.current_mut().and_then(|w| w.active_query_mut());
        q.expect("a query tab is active").sql.set_caret(at);
    });
    draw(rt);
}

fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::NONE });
    rt.frame(FRAME);
}

/// The part of the editor keyed `key`.
fn part(rt: &Runtime<AppState>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && e.path.contains("sql/"))
        .unwrap_or_else(|| panic!("the editor draws no {key}"))
}

/// How far the editor is scrolled down.
fn scrolled(rt: &Runtime<AppState>) -> f32 {
    part(rt, "scroll").rect[1] - part(rt, "body").rect[1]
}

fn assert_caret_in_view(rt: &Runtime<AppState>, when: &str) {
    let [left, top, width, height] = part(rt, "scroll").rect;
    let [x, y, _, line] = part(rt, "input").caret.expect("the focused editor has a caret");
    assert!(
        y >= top - SAME && y + line <= top + height + SAME,
        "{when}: the caret at {y} is outside {top} to {}",
        top + height
    );
    assert!(
        x >= left - SAME && x <= left + width + SAME,
        "{when}: the caret at {x} is outside {left} to {}",
        left + width
    );
}

#[test]
fn the_editor_keeps_its_height_and_a_short_script_does_not_scroll() {
    let mut rt = holding("SELECT 1;");
    assert!((part(&rt, "scroll").rect[3] - SIZE.editor).abs() < SAME);
    let [x, y, _, _] = part(&rt, "scroll").rect;
    rt.wheel_xy(x + 100.0, y + 40.0, 0.0, -60.0);
    draw(&mut rt);
    assert!(scrolled(&rt).abs() < SAME);
}

#[test]
fn the_caret_stays_in_view_while_it_moves_and_types_past_the_last_line() {
    let mut rt = holding(&"SELECT 1;\n".repeat(60));
    for _ in 0..30 {
        press(&mut rt, Key::Down);
        assert_caret_in_view(&rt, "down");
    }
    let down = scrolled(&rt);
    assert!(down > SIZE.editor, "scrolled {down}");
    for _ in 0..30 {
        press(&mut rt, Key::Up);
        assert_caret_in_view(&rt, "up");
    }
    assert!(scrolled(&rt) < down - SIZE.editor);

    let mut rt = holding("");
    for _ in 0..30 {
        press(&mut rt, Key::Text("x".into()));
        press(&mut rt, Key::Enter);
        assert_caret_in_view(&rt, "typing");
    }
    assert!(scrolled(&rt) > SIZE.editor);
    press(&mut rt, Key::Text("x".repeat(400)));
    draw(&mut rt);
    assert_caret_in_view(&rt, "a long line");
}

#[test]
fn a_long_definition_scrolls_with_its_caret() {
    let mut rt = window(|q| {
        *q = QueryTab::creating(ObjectKind::View, "SELECT 1;\n".repeat(120));
    });
    let height = part(&rt, "scroll").rect[3];
    assert!(height > SIZE.editor, "{height} is no taller than a query's editor");
    for _ in 0..60 {
        press(&mut rt, Key::Down);
    }
    assert_caret_in_view(&rt, "down in a definition");
    assert!(scrolled(&rt) > 0.0);
}

#[test]
fn the_wheel_scrolls_the_editor_and_leaves_the_caret() {
    let mut rt = holding(&"SELECT 1;\n".repeat(60));
    let [x, y, _, _] = part(&rt, "scroll").rect;
    rt.wheel_xy(x + 100.0, y + 40.0, 0.0, -200.0);
    draw(&mut rt);
    assert!((scrolled(&rt) - 200.0).abs() < 1.0, "scrolled {}", scrolled(&rt));
    let q = rt.state.current().and_then(|w| w.active_query());
    assert_eq!(q.map(|q| q.sql.range()), Some((0, 0)));
}

#[test]
fn jumping_to_an_error_out_of_sight_scrolls_to_it_with_the_focus_already_in_the_editor() {
    let script = format!("{}SELECT nope;\n{}", "SELECT 1;\n".repeat(40), "SELECT 2;\n".repeat(40));
    let failing = script.find("SELECT nope").expect("the script holds it");
    for (position, caret) in [(Some(8), failing + 7), (None, failing)] {
        let mut rt = window(|q| {
            q.sql = TextEdit::new(script.as_str());
            q.sql.set_caret(failing + 1);
            let job = q.start(crate::workspace::TabId(0), RunScope::Current, Flavor::Postgres);
            let job = job.expect("there is SQL to run").job;
            let error = DbError {
                position,
                ..DbError::new("column does not exist")
            };
            q.apply(job, RunUpdate::Event(Event::Statement(0)));
            q.apply(job, RunUpdate::Event(Event::Failed(error)));
            q.apply(job, RunUpdate::Ended(Ok(())));
            q.sql.set_caret(0);
        });
        assert!(scrolled(&rt).abs() < SAME, "the failure starts out of sight");
        rt.update(|s, tx| assert!(commands::invoke(s, JUMP_TO_ERROR, tx)));
        draw(&mut rt);
        let q = rt.state.current().and_then(|w| w.active_query());
        assert_eq!(q.map(|q| q.sql.range()), Some((caret, caret)));
        assert!(scrolled(&rt) > SIZE.editor);
        assert_caret_in_view(&rt, "after the jump");
    }
}
