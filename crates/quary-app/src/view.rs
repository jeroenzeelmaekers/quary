//! The window: the workspace it shows.

use rune::{Cx, El, el};

use crate::state::AppState;
use crate::{ui, workspace};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    if s.gallery {
        return ui::gallery::view(cx);
    }
    match s.front() {
        Some(w) => workspace::view(s, w, cx),
        None => el(),
    }
}
