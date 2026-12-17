//! What every feature's view draws with: the icons and the shared view helpers.

pub mod icons;

use rune::{Color, El, el};

/// A hairline between two stacked parts of a pane.
pub fn rule(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
}
