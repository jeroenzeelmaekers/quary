//! A window: the workspace it shows, or the welcome screen.

use rune::{Cx, El, el};

use crate::state::AppState;
use crate::windows::{MAIN, Role};
use crate::{settings, welcome, workspace};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    if let Some(gallery) = s.gallery {
        return gallery.view(cx);
    }
    match s.windows.role(cx.window_key().unwrap_or(MAIN)) {
        Some(Role::Workspace(id)) => match s.workspace(id) {
            Some(w) => workspace::view(s, w, cx),
            None => el(),
        },
        Some(Role::Settings) => settings::view(s, cx),
        Some(Role::Welcome) | None => welcome::view(s, cx),
    }
}
