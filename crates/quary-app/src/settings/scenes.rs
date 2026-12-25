//! The settings window's headless scenes, one for each pane, with the default settings.

use crate::state::AppState;
use crate::windows::{MAIN, Role};

use super::Pane;

pub fn show(s: &mut AppState, pane: Pane) {
    s.windows.opened(MAIN, Role::Settings);
    s.settings.pane = pane;
}

pub fn appearance(s: &mut AppState) {
    show(s, Pane::Appearance);
}

pub fn editor(s: &mut AppState) {
    show(s, Pane::Editor);
}

pub fn data(s: &mut AppState) {
    show(s, Pane::Data);
}
