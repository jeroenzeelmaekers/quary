//! What every feature's view draws with: the design tokens, the icons and the shared view helpers.

pub mod cells;
pub mod fonts;
pub mod gallery;
pub mod icons;
pub mod theme;

use rune::{El, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::state::AppState;

pub use theme::Theme;

/// A hairline between two stacked parts of a pane.
pub fn rule(t: &Theme) -> El {
    el().w_full().h(t.size.hairline).fill(t.kit.c.border_weak)
}

/// Something that went wrong out of sight, with a button that dismisses it. VoiceOver reads
/// `dismiss_label` for the button, so that two notices in one window can be told apart.
pub fn notice(
    key: &'static str,
    message: &str,
    dismiss_label: &'static str,
    dismiss: fn(&mut AppState),
    t: &Theme,
) -> El {
    row()
        .key(key)
        .w_full()
        .gap(t.space.md)
        .center_y()
        .child(
            text(message.to_owned())
                .font(t.ty.secondary)
                .color(t.change.deleted.text)
                .wrap()
                .grow(1.0)
                .shrink(),
        )
        .child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| dismiss(s))
                .build(&t.kit)
                .label(dismiss_label),
        )
}
