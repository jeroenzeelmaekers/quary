//! What every feature's view draws with: the design tokens, the icons and the shared view helpers.

mod cell_gallery;
pub mod cells;
pub mod fonts;
mod gallery;
pub mod icons;
pub mod theme;

use rune::{Cx, El, el};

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
