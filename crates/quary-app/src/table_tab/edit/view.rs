//! The editor on the cell being edited, with the keys that leave it. A cell with a staged edit is
//! drawn by [`crate::ui::cells::Cells::edited`].

use quary_core::display::Face;
use quary_core::selection::CellAt;
use rune::{Color, El, Key, KeyEvent, LiveRegion, TextEdit, Tx, auto_grow, col, text_input};
use rune_kit::TableStyle;

use crate::grid::Layout;
use crate::state::AppState;
use crate::table_tab::{GRID, TableTab};
use crate::ui::Theme;
use crate::workspace::{Tab, TabAt};

use super::{Begin, Field, RowMark, Then};

/// The key of the editor's text field.
pub const EDITOR: &str = "cell-input";
/// The most lines the editor grows to before it scrolls.
const LINES: usize = 6;
const RING: f32 = 1.5;
/// The least width of the editor, for a column that leaves its text no room.
const NARROWEST: f32 = 120.0;

/// What the editor is drawn with, copied into the closure a table asks for its rows.
#[derive(Clone, Copy)]
struct Look {
    style: TableStyle,
    ground: Color,
    ring: Color,
    ink: Color,
    word: Color,
}

impl Look {
    fn new(t: &Theme) -> Look {
        Look {
            style: TableStyle::from_kit(&t.kit),
            ground: t.kit.c.bg_base,
            ring: t.kit.c.border_focus,
            ink: t.kit.c.text_base,
            word: t.types.null,
        }
    }
}

fn table(s: &AppState, at: TabAt) -> Option<&TableTab> {
    s.tab(at)?.as_table()
}

fn table_mut(s: &mut AppState, at: TabAt) -> Option<&mut TableTab> {
    s.tab_mut(at).and_then(Tab::as_table_mut)
}

/// Opens the editor on the active cell of the table tab at `at`, or says why it cannot be edited.
/// `false` when the tab is no table or nothing is selected in it. An editor that is still open, with
/// a text that is refused, gets the focus back.
pub fn begin(s: &mut AppState, at: TabAt, begin: Begin, tx: &mut Tx) -> bool {
    let Some(table) = table_mut(s, at) else {
        return false;
    };
    let selection = table.ui.selection().and_then(|s| s.kept_within(table.grid.size()));
    let Some(cell) = selection.map(|s| s.active()) else {
        return false;
    };
    match table.edit_cell(cell, begin) {
        Ok(()) => {
            if let Some(layout) = table.ui.layout() {
                layout.scroll_to(cell, tx);
            }
            tx.focus_when_shown(EDITOR, false);
        }
        Err(why) => {
            tx.announce(why, LiveRegion::Polite);
            let open = table.editing().map(|(at, _)| at);
            if let Some(layout) = table.ui.layout() {
                layout.scroll_to(open.unwrap_or(cell), tx);
            }
            if open.is_some() {
                tx.focus_when_shown(EDITOR, false);
            }
        }
    }
    true
}

/// Drops the editor left open without the focus, with a text its column refuses; `false` when there
/// is none.
pub fn cancel(s: &mut AppState, at: TabAt) -> bool {
    let Some(table) = table_mut(s, at).filter(|table| table.editing().is_some()) else {
        return false;
    };
    table.cancel_edit();
    true
}

/// For a press on the grid of the tab at `at`, which takes the focus from an open editor: stages its
/// text. `true` when its column refuses that, so that the editor stays open and its cell selected.
pub fn keeps_selection(s: &mut AppState, at: TabAt, tx: &mut Tx) -> bool {
    let Some(table) = table_mut(s, at) else { return false };
    if table.editing().is_none() {
        return false;
    }
    let settled = table.settle_edit();
    let is_open = table.editing().is_some();
    if let Err(why) = settled
        && !is_open
    {
        tx.announce(why, LiveRegion::Polite);
    }
    if !is_open {
        after_edits(s, tx);
    }
    is_open
}

/// The cell of the table tab at `at` that the bottom bar says something of, which has to stay in
/// view when that takes room from the grid.
pub fn refused_cell(s: &AppState, at: TabAt) -> Option<CellAt> {
    table(s, at)?.refused_at()
}

/// After something the user did that may have taken the last edit back: reads a table again that is
/// another by now, and says aloud what became of the edits.
pub fn after_edits(s: &mut AppState, tx: &mut Tx) {
    for w in &mut s.workspaces {
        w.read_outdated_tables();
    }
    announce(s, tx);
}

/// Says aloud what became of edits while a page was asked for, arrived or failed.
pub fn announce(s: &mut AppState, tx: &mut Tx) {
    let tabs = s.workspaces.iter_mut().flat_map(|w| &mut w.tabs);
    for news in tabs.filter_map(Tab::as_table_mut).filter_map(TableTab::take_news) {
        tx.announce(news, LiveRegion::Polite);
    }
}

/// Handles `ev` for the open editor: Return and Tab stage its text and move on, Escape drops it.
/// Every other key is the text field's, and while an input method composes all but Tab are, which
/// would leave the composition behind.
fn on_key(s: &mut AppState, at: TabAt, layout: &Layout, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let mods = ev.mods;
    if mods.cmd || mods.ctrl || mods.alt || mods.logo {
        return false;
    }
    let then = match ev.key {
        Key::Enter if !mods.shift => Some(Then::Down),
        Key::Tab if mods.shift => Some(Then::Left),
        Key::Tab => Some(Then::Right),
        Key::Escape => None,
        _ => return false,
    };
    let Some(table) = table_mut(s, at) else {
        return false;
    };
    if table.editor_mut().is_some_and(|text| text.is_composing()) {
        return ev.key == Key::Tab;
    }
    let finished = match then {
        Some(then) => table.finish_edit(then),
        None => {
            table.cancel_edit();
            Ok(true)
        }
    };
    match finished {
        Ok(false) => return true,
        Ok(true) => {}
        Err(why) => {
            tx.announce(why, LiveRegion::Polite);
            if table.editing().is_some() {
                return true;
            }
        }
    }
    tx.focus(layout.key(), false);
    if let Some(selection) = table.ui.selection() {
        layout.scroll_to(selection.active(), tx);
    }
    after_edits(s, tx);
    true
}

/// The editor `id` lost the focus: to something else, which stages its text unless that is refused,
/// or because it closed and nothing took the focus, which then goes back to the grid.
fn on_blur(s: &mut AppState, at: TabAt, id: u64, tx: &mut Tx) {
    let Some(table) = table_mut(s, at) else { return };
    match table.editing().map(|(_, field)| field.id) {
        Some(open) if open == id => {
            if let Err(why) = table.settle_edit() {
                tx.announce(why, LiveRegion::Polite);
            }
            after_edits(s, tx);
        }
        Some(_) => {}
        None => tx.focus(GRID, false),
    }
}

/// The editor was laid out: finds out which way it grows to stay on screen, once for each place its
/// cell has.
fn fit(s: &mut AppState, at: TabAt, layout: &Layout, size: [f32; 2], tx: &mut Tx) {
    tx.live_only();
    let Some(cell) = table(s, at).and_then(TableTab::unfitted) else {
        return;
    };
    let found = layout.clone();
    layout.placed(tx, move |s, placed, tx| {
        match table_mut(s, at).filter(|table| table.unfitted() == Some(cell)) {
            Some(table) => table.fit_editor(cell, found.growth(placed, cell, size)),
            None => tx.live_only(),
        }
    });
}

/// For `rune_kit::Table::row`, around what `grid::decorate` draws: the editor goes over it, and its
/// row over the other rows, but under the header.
pub fn decorate<F>(at: TabAt, layout: &Layout, t: &Theme, selection: F) -> impl Fn(&AppState, usize, El) -> El + use<F>
where
    F: Fn(&AppState, usize, El) -> El,
{
    let (layout, look) = (layout.clone(), Look::new(t));
    move |s, i, row| {
        let row = selection(s, i, row);
        let editor = table(s, at).and_then(|table| {
            let (cell, field) = table.editing().filter(|(cell, _)| cell.row == i)?;
            editor(table, field, at, cell, &layout, look)
        });
        match editor {
            Some(editor) => row.paint_order(1).child(editor),
            None => row,
        }
    }
}

/// The text field over the cell being edited, as wide as the cell or wider. It grows down over the
/// rows below, or up where there is more room.
fn editor(table: &TableTab, field: &Field, at: TabAt, cell: CellAt, layout: &Layout, look: Look) -> Option<El> {
    let (left, width) = layout.span(cell.column..cell.column + 1)?;
    let column = table.grid.columns.get(cell.column)?;
    let style = look.style;
    let font = match Face::of(column.class) {
        Face::Sans => style.font,
        Face::Mono => style.mono,
    };
    let id = field.id;
    let input = text_input(&field.text, font)
        .key(EDITOR)
        .w_full()
        .color(look.ink)
        .placeholder(field.word, look.word)
        .label(match table.row_mark(cell.row) {
            Some(RowMark::New) => format!("{}, new row {}", column.name, table.new_row_number(cell.row)),
            _ => format!("{}, row {}", column.name, table.paging.offset() + cell.row as u64 + 1),
        })
        .on_edit_opt(move |s: &mut AppState| editor_text(s, at))
        .on_focus_change(move |s: &mut AppState, focused: bool, tx: &mut Tx| {
            if !focused {
                on_blur(s, at, id, tx);
            }
        });
    let above = ((layout.row_height() - font.line_px()) / 2.0).max(0.0);
    let growth = field.growth();
    let wide = width.max(NARROWEST);
    let left = if growth.left { left + width - wide } else { left };
    let (top, bottom) = if growth.up {
        (None, Some(0.0))
    } else {
        (Some(0.0), None)
    };
    let tallest = LINES as f32 * font.line_px() + 2.0 * above;
    let (keys, place) = (layout.clone(), layout.clone());
    Some(
        col()
            .key("cell-editor")
            .pin(Some(left), top, None, bottom)
            .w(wide)
            .min_h(layout.row_height())
            .px(style.cell_pad)
            .py(above)
            .fill(look.ground)
            .outline(RING, -RING, look.ring)
            .on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| on_key(s, at, &keys, ev, tx))
            .on_layout_tx(move |s: &mut AppState, _: [f32; 4], tx: &mut Tx| fit(s, at, &place, [wide, tallest], tx))
            .child(auto_grow(input, 1, LINES)),
    )
}

fn editor_text(s: &mut AppState, at: TabAt) -> Option<&mut TextEdit> {
    table_mut(s, at)?.editor_mut()
}
