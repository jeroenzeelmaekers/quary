//! The window: the workspace it shows.

use rune::{Cx, El, el};

use crate::state::AppState;
use crate::workspace;

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    match s.front() {
        Some(w) => workspace::view(s, w, cx),
        None => el(),
    }
}
