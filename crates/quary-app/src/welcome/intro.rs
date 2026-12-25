//! What a new user sees first in the welcome window: what the demo database is, and the way into
//! it. It shows until it is answered, by opening the demo, dismissing it or saving a connection,
//! and never to someone whose files say they used Quary before. Only an answer writes anything.

use rune::{El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::state::AppState;
use crate::ui::Theme;

use super::view::{TRY_DEMO, button, key};
use super::{DEMO, NEW};

const TITLE: &str = "Look around without a database";
const DETAIL: &str = "The demo database holds generated sample tables. Open them, page through their rows and copy \
cells, without a server or a network. It does not run your SQL.";

/// What the welcome window shows in place of an empty list of connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// The preferences, which say whether this is a first run, are still being read.
    Waiting,
    Intro,
    Empty,
}

pub fn start(s: &AppState) -> Start {
    if !s.welcome.first_run {
        Start::Empty
    } else if !s.prefs.is_loaded() {
        Start::Waiting
    } else if s.prefs.shows_intro() {
        Start::Intro
    } else {
        Start::Empty
    }
}

pub fn view(s: &AppState, t: &Theme) -> El {
    let dismiss = Button::new("Don’t Show Again")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.prefs.dismiss_intro();
            let by_keyboard = tx.press_point().is_none();
            tx.focus(key(NEW), by_keyboard);
        })
        .build(&t.kit)
        .key("welcome/dismiss-intro");
    let intro = col()
        .key("welcome/intro")
        .w_full()
        .items_center()
        .gap(t.space.md)
        .py(t.space.xxl)
        .child(
            text(TITLE)
                .font(t.ty.title)
                .color(t.kit.c.text_base)
                .role("heading")
                .level(1),
        )
        .child(
            text(DETAIL)
                .font(t.ty.body)
                .color(t.kit.c.text_muted)
                .wrap()
                .selectable(true),
        )
        .child(
            row()
                .key("welcome/actions")
                .gap(t.space.md)
                .child(button(s, DEMO, TRY_DEMO, ButtonVariant::Submit, t).default_button())
                .child(button(s, NEW, "New Connection", ButtonVariant::Outline, t))
                .child(dismiss),
        );
    col()
        .key("welcome/intro-scroll")
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(intro)
}
