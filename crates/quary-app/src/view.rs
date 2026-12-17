//! The window: the workspace it shows, and the keys no focused control took.

use rune::{Cx, El, KeyEvent, Tx, el};

use crate::state::AppState;
use crate::workspace;

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    match s.front() {
        Some(w) => workspace::view(s, w, cx),
        None => el(),
    }
}

pub fn on_key(s: &mut AppState, ev: &KeyEvent, _: &mut Tx) -> bool {
    s.front_mut().is_some_and(|w| workspace::on_key(w, ev))
}
