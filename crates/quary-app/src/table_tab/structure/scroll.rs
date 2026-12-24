//! Keeps the cursor of a section's grid on screen. Each grid is as tall as its rows, so it is the
//! page around them that scrolls, which the grid's own scrolling and its page keys do not reach.

use std::cell::Cell;
use std::rc::Rc;

use rune::{Key, KeyEvent, Tx};

use crate::state::AppState;

/// The key of the page's scroll viewport.
pub const PAGE: &str = "structure";
/// The key of what scrolls in it.
pub const CONTENT: &str = "structure-page";

/// An element as `[x, y, width, height]` in window points.
type Rect = [f32; 4];

/// The heights of a grid's header and of each of its rows.
#[derive(Clone, Copy, Debug)]
pub struct Rows {
    pub header: f32,
    pub row: f32,
}

/// Where the page and one of its grids are laid out.
#[derive(Clone, Copy, Debug)]
struct Placed {
    page: Rect,
    content: Rect,
    grid: Rect,
    rows: Rect,
}

impl Rows {
    /// The rows a page key moves by on a page `height` tall: as many as fit under the header,
    /// less one kept in view.
    pub fn per_page(self, height: f32) -> usize {
        (((height - self.header) / self.row).floor() - 1.0).max(1.0) as usize
    }

    /// Where the page scrolls to so that the row at `index` shows whole, the first with the
    /// header above it. `None` when it does already.
    fn reveal(self, placed: Placed, index: usize) -> Option<f32> {
        let [_, page_top, _, page_height] = placed.page;
        let [_, grid_top, _, grid_height] = placed.grid;
        let from = page_top - placed.content[1];
        let first = grid_top + self.header;
        let last = (grid_top + grid_height - self.row).max(first);
        let row = (placed.rows[1] + index as f32 * self.row).clamp(first, last) - placed.content[1];
        let top = if index == 0 { row - self.header } else { row };
        let bottom = row + self.row;
        if top < from {
            Some(top)
        } else if bottom > from + page_height {
            Some((bottom - page_height).min(top))
        } else {
            None
        }
    }
}

/// Where a plain Page Up or Page Down moves the cursor from the row `from` of `len`, `step` rows
/// at a time. `None` for any other key.
pub fn page_target(ev: &KeyEvent, from: Option<usize>, len: usize, step: usize) -> Option<usize> {
    let mods = ev.mods;
    if mods.shift || mods.cmd || mods.alt || mods.ctrl {
        return None;
    }
    let last = len.checked_sub(1)?;
    match (&ev.key, from) {
        (Key::PageUp | Key::PageDown, None) => Some(0),
        (Key::PageUp, Some(from)) => Some(from.saturating_sub(step)),
        (Key::PageDown, Some(from)) => Some((from + step).min(last)),
        _ => None,
    }
}

/// Scrolls the page to the row at `index` of the grid keyed `grid`, once the handler `tx` belongs
/// to has run.
pub fn show(grid: &str, index: usize, rows: Rows, tx: &mut Tx) {
    let viewport = format!("{grid}/viewport-scroll-area/viewport");
    let list = format!("{viewport}/content/rows");
    let keys = [PAGE.to_owned(), CONTENT.to_owned(), viewport, list];
    let last = keys.len() - 1;
    let seen: Rc<Cell<[Option<Rect>; 4]>> = Rc::default();
    for (at, key) in keys.into_iter().enumerate() {
        let seen = Rc::clone(&seen);
        tx.read_layout(key, move |_: &mut AppState, rect: Option<Rect>, tx: &mut Tx| {
            let mut rects = seen.get();
            rects[at] = rect;
            seen.set(rects);
            tx.live_only();
            if at == last
                && let [Some(page), Some(content), Some(grid), Some(list)] = rects
                && let Some(y) = rows.reveal(
                    Placed {
                        page,
                        content,
                        grid,
                        rows: list,
                    },
                    index,
                )
            {
                tx.scroll_to_y(PAGE, y);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    const ROWS: Rows = Rows {
        header: 30.0,
        row: 20.0,
    };

    /// A page 200 points tall at y 50, scrolled by `offset`, with a grid of 40 rows 300 points
    /// down it, itself `height` tall and scrolled by `inner`.
    fn placed(offset: f32, height: f32, inner: f32) -> Placed {
        let content = 50.0 - offset;
        let grid = content + 300.0;
        Placed {
            page: [0.0, 50.0, 400.0, 200.0],
            content: [0.0, content, 400.0, 2_000.0],
            grid: [0.0, grid, 400.0, height],
            rows: [0.0, grid + 30.0 - inner, 400.0, 800.0],
        }
    }

    #[test]
    fn the_page_scrolls_just_far_enough_to_show_a_row_whole() {
        let at = |offset| placed(offset, 830.0, 0.0);
        assert_eq!(ROWS.reveal(at(0.0), 4), Some(230.0), "row 4 ends at 430");
        assert_eq!(ROWS.reveal(at(230.0), 4), None);
        assert_eq!(ROWS.reveal(at(600.0), 4), Some(410.0), "row 4 starts at 410");
    }

    #[test]
    fn the_first_row_brings_its_header() {
        assert_eq!(ROWS.reveal(placed(600.0, 830.0, 0.0), 0), Some(300.0));
        assert_eq!(ROWS.reveal(placed(300.0, 830.0, 0.0), 0), None);
    }

    #[test]
    fn a_grid_that_scrolls_itself_shows_the_row_at_its_edge() {
        let before = ROWS.reveal(placed(0.0, 430.0, 0.0), 39);
        let after = ROWS.reveal(placed(0.0, 430.0, 400.0), 39);
        assert_eq!((before, after), (Some(530.0), Some(530.0)));
    }

    #[test]
    fn page_keys_move_by_what_the_page_shows() {
        assert_eq!(ROWS.per_page(200.0), 7);
        assert_eq!(ROWS.per_page(10.0), 1);
        let press = |key, mods| KeyEvent { key, mods };
        let plain = |key, from| page_target(&press(key, Mods::default()), from, 40, 7);
        assert_eq!(plain(Key::PageDown, None), Some(0));
        assert_eq!(plain(Key::PageDown, Some(3)), Some(10));
        assert_eq!(plain(Key::PageDown, Some(38)), Some(39));
        assert_eq!(plain(Key::PageUp, Some(3)), Some(0));
        assert_eq!(plain(Key::Down, Some(3)), None);
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        assert_eq!(page_target(&press(Key::PageDown, shift), Some(3), 40, 7), None);
        assert_eq!(page_target(&press(Key::PageDown, Mods::default()), None, 0, 7), None);
    }
}
