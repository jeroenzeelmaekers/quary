//! What every feature's view draws with: the design tokens, the icons and the shared view helpers.

mod cell_gallery;
pub mod cells;
pub mod connection;
pub mod fonts;
pub mod form;
mod gallery;
pub mod icons;
pub mod theme;
pub mod value;

use rune::{Color, Cx, El, Tx, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::commands;
use crate::state::AppState;

pub use theme::Theme;

/// A page of samples, shown in place of the workspace by the scene of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gallery {
    /// Every token and component.
    Components,
    /// The data cells of a grid.
    Cells,
}

impl Gallery {
    pub fn view<S: 'static>(self, cx: &mut Cx<S>) -> El {
        match self {
            Gallery::Components => gallery::view(cx),
            Gallery::Cells => cell_gallery::view(cx),
        }
    }
}

/// A hairline between two stacked parts of a pane.
pub fn rule(t: &Theme) -> El {
    el().w_full().h(t.size.hairline).fill(t.kit.c.border_weak)
}

/// The button an empty state offers: it runs the command `id`.
pub fn next_action(s: &AppState, id: &'static str, title: &str, t: &Theme) -> El {
    Button::new(title)
        .variant(ButtonVariant::Outline)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        })
        .build(&t.kit)
        .key("next-action")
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
    dismissible(key, message, t.change.deleted.text, dismiss_label, dismiss, t)
}

/// Something the user should know that is not a failure, dismissed like a [`notice`].
pub fn hint(
    key: &'static str,
    message: &str,
    dismiss_label: &'static str,
    dismiss: impl Fn(&mut AppState) + 'static,
    t: &Theme,
) -> El {
    dismissible(key, message, t.kit.c.text_muted, dismiss_label, dismiss, t)
}

fn dismissible(
    key: &'static str,
    message: &str,
    color: Color,
    dismiss_label: &'static str,
    dismiss: impl Fn(&mut AppState) + 'static,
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
                .color(color)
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
