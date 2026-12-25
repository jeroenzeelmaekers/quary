//! A window: the workspace it shows, the welcome screen, or a question about what was opened from
//! outside.

use rune::{Cx, El, el};

use crate::state::AppState;
use crate::windows::{MAIN, Role};
use crate::{files, incoming, settings, welcome, workspace};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    if let Some(gallery) = s.gallery {
        return gallery.view(cx);
    }
    let key = cx.window_key().unwrap_or(MAIN).to_owned();
    let _drawing = s.windows.draw(&key);
    files::take_drops(match s.windows.role(&key) {
        Some(Role::Workspace(id)) => match s.workspace(id) {
            Some(w) => workspace::view(s, w, cx),
            None => el(),
        },
        Some(Role::Settings) => settings::view(s, cx),
        Some(Role::Incoming) => incoming::view(s, cx),
        None if key != MAIN => el(),
        Some(Role::Welcome) | None => welcome::view(s, cx),
    })
}
