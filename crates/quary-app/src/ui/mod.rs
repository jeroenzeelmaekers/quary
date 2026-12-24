//! What every feature's view draws with: the design tokens, the icons and the shared view helpers.

mod cell_gallery;
pub mod cells;
pub mod fonts;
mod gallery;
pub mod icons;
pub mod theme;

use quary_core::connection::Environment;
use rune::{Cx, El, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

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

/// How a connection's environment is marked wherever it is named.
pub fn environment_tag(environment: Environment, t: &Theme) -> El {
    let tint = t.environment.of(environment);
    row()
        .key("environment")
        .h(18.0)
        .px(t.space.sm)
        .center_y()
        .radius(t.radius.sm)
        .fill(tint.fill)
        .child(text(environment.label()).font(t.ty.caption).color(tint.text))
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
