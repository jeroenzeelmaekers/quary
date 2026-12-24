//! What every feature's view draws with: the design tokens, the icons and the shared view helpers.

pub mod cells;
pub mod connection;
pub mod fonts;
pub mod gallery;
pub mod icons;
pub mod theme;

use rune::{El, el};

pub use theme::Theme;

/// A hairline between two stacked parts of a pane.
pub fn rule(t: &Theme) -> El {
    el().w_full().h(t.size.hairline).fill(t.kit.c.border_weak)
}
