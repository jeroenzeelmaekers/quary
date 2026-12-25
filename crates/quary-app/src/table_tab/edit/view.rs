//! The editor on the cell being edited, with the keys that leave it. A cell with a staged edit is
//! drawn by [`crate::ui::cells::Cells::edited`].

use quary_core::display::Face;
use quary_core::selection::CellAt;
use rune::{
    Align, AutoComplete, Color, El, HasPopup, Key, KeyEvent, LiveRegion, Side, TextEdit, Tx, auto_grow, col, el, icon,
    row, text, text_input,
};
use rune_kit::{Placement, PopupItem, PopupList, TableStyle, glyphs, popover};

use crate::commands;
use crate::grid::Layout;
use crate::state::AppState;
use crate::table_tab::{GRID, TableTab};
use crate::ui::Theme;
use crate::workspace::{Tab, TabAt};

use super::commands::EDIT_LARGE;
use super::large::{self, LARGE};
use super::reference::Reference;
use super::{Assign, Begin, Field, RowMark, Then};

/// The key of the editor's text field.
pub const EDITOR: &str = "cell-input";
/// The key of the list of the values a cell can have.
const CHOICES: &str = "cell-choices";
/// The key of what the box of a foreign key says in place of rows.
pub(super) const SAID: &str = "cell-choices-said";
/// The id of the line that says why a search failed under a row that was gone to. No key has a NUL.
const FAILED: &str = "\0failed";
/// How far a list is from its editor, as [`PopupList`] has it.
const GAP: f32 = 4.0;
/// The most lines the editor grows to before it scrolls.
const LINES: usize = 6;
const RING: f32 = 1.5;
/// The least width of the editor, for a column that leaves its text no room.
const NARROWEST: f32 = 120.0;
const ENLARGE_SIZE: f32 = 12.0;
/// The most the list of values grows to for a long one.
const WIDEST: f32 = 360.0;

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
    let edited = table.edit_cell(cell, begin);
    let input = if table.is_editing_large() { LARGE } else { EDITOR };
    match edited {
        Ok(()) => {
            if let Some(layout) = table.ui.layout() {
                layout.scroll_to(cell, tx);
            }
            tx.focus_when_shown(input, false);
        }
        Err(why) => {
            tx.announce(why, LiveRegion::Polite);
            let open = table.editing().map(|(at, _)| at);
            if let Some(layout) = table.ui.layout() {
                layout.scroll_to(open.unwrap_or(cell), tx);
            }
            if open.is_some() {
                tx.focus_when_shown(input, false);
            }
        }
    }
    look_up(s, at, tx);
    true
}

/// Searches the rows the key in the editor can point at, when it is a foreign key with another text
/// than before.
fn look_up(s: &mut AppState, at: TabAt, tx: &mut Tx) {
    if let Some(w) = s.workspace_mut(at.workspace) {
        w.table_do(at.tab, |table, tab| table.look_up(tab));
    }
    announce(s, tx);
}

/// Sets the selected booleans of the table tab at `at` to their next value and says it aloud;
/// `false` when the selection holds anything else or cannot be edited. A key that is held down
/// changes nothing more.
pub fn toggle(s: &mut AppState, at: TabAt, tx: &mut Tx) -> bool {
    let Some(table) = table_mut(s, at) else {
        return false;
    };
    let Some(next) = table.next_boolean() else {
        return false;
    };
    if tx.key_repeat() {
        return true;
    }
    let said = match (table.assign(next), next) {
        (Err(why), _) => why,
        (Ok(()), Assign::Bool(on)) => on.to_string(),
        (Ok(()), _) => "NULL".to_owned(),
    };
    tx.announce(said, LiveRegion::Polite);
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

/// [`keeps_selection`] for a key or a press that leaves the focus where it is, so that no editor loses
/// it and says why it stays open: this says so.
pub fn says_it_stays_open(s: &mut AppState, at: TabAt, tx: &mut Tx) -> bool {
    let is_open = keeps_selection(s, at, tx);
    if is_open && let Some(why) = table(s, at).and_then(TableTab::refusal) {
        tx.announce(why.to_owned(), LiveRegion::Polite);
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

/// After the editor was asked to close: gives the grid the focus back, or says why the text was
/// refused, which keeps the editor open.
pub(super) fn leave(table: &TableTab, finished: Result<bool, String>, layout: &Layout, tx: &mut Tx) {
    match finished {
        Ok(false) => return,
        Ok(true) => {}
        Err(why) => {
            tx.announce(why, LiveRegion::Polite);
            if table.editing().is_some() {
                return;
            }
        }
    }
    tx.focus(layout.key(), false);
    if let Some(selection) = table.ui.selection() {
        layout.scroll_to(selection.active(), tx);
    }
}

/// Handles `ev` for the open editor: Return and Tab stage its text and move on, Escape drops it, and
/// the arrow keys go through the values it lists.
/// The key of the larger editor says so where there is none, and is no new line of the text.
/// Every other key is the text field's, and while an input method composes all but Tab are, which
/// would leave the composition behind.
fn on_key(s: &mut AppState, at: TabAt, layout: &Layout, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let enlarges = s.keymap.command_for(|chord| chord.matches_tx(ev, tx)) == Some(EDIT_LARGE);
    if enlarges {
        if !commands::press(s, EDIT_LARGE, tx) {
            tx.announce(large::NONE, LiveRegion::Polite);
        }
        return true;
    }
    let mods = ev.mods;
    if mods.cmd || mods.ctrl || mods.alt || mods.logo {
        return false;
    }
    if matches!(ev.key, Key::Up | Key::Down) && !mods.shift {
        let table = table_mut(s, at).filter(|table| table.editing().is_some_and(|(_, f)| !f.text.is_composing()));
        return table.is_some_and(|table| table.step_choice(ev.key == Key::Down));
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
    leave(table, finished, layout, tx);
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
            let (cell, field) = table.editing().filter(|(cell, field)| cell.row == i && !field.large)?;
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
    let column = table.grid.shown_columns().get(cell.column)?;
    let style = look.style;
    let font = match Face::of(column.class) {
        Face::Sans => style.font,
        Face::Mono => style.mono,
    };
    let id = field.id;
    let is_listed = field.choices.is_some() || field.reference.is_some();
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
        .on_input_change(move |s: &mut AppState, tx: &mut Tx| look_up(s, at, tx))
        .on_focus_change(move |s: &mut AppState, focused: bool, tx: &mut Tx| {
            if !focused {
                on_blur(s, at, id, tx);
            }
        });
    let input = match is_listed {
        true => input
            .role("combobox")
            .has_popup(HasPopup::Listbox)
            .auto_complete(AutoComplete::List)
            .controls(CHOICES)
            .expanded(field.seen),
        false => input,
    };
    let input = match marked(field) {
        Some(id) => input.active_descendant(format!("{CHOICES}-option-{id}")),
        None => input,
    };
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
            .on_visible(move |s: &mut AppState, seen: bool, _: &mut Tx| {
                if let Some(table) = table_mut(s, at) {
                    table.editor_seen(id, seen);
                }
            })
            .on_layout_tx(move |s: &mut AppState, _: [f32; 4], tx: &mut Tx| fit(s, at, &place, [wide, tallest], tx))
            .child(
                row()
                    .w_full()
                    .gap(style.cell_pad)
                    .child(auto_grow(input, 1, LINES).grow(1.0).min_w(0.0))
                    .children(field.can_be_large().then(|| enlarge(font.line_px(), look.word))),
            ),
    )
}

/// The button in the editor that opens the larger one. Pressing it keeps the focus where it is, since
/// an editor that loses it closes.
fn enlarge(side: f32, color: Color) -> El {
    el().key("cell-enlarge")
        .w(side)
        .h(side)
        .center()
        .role("button")
        .label("Edit in Larger Editor")
        .focusable(false)
        .preserve_focus_on_press(true)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, EDIT_LARGE, tx);
        })
        .child(icon(&glyphs::FIT, ENLARGE_SIZE).color(color))
}

/// The id of what Return takes from the list of the editor.
fn marked(field: &Field) -> Option<String> {
    let typed = field.typed();
    match (&field.choices, &field.reference) {
        (Some(choices), _) => choices.marked(typed).map(|at| at.to_string()),
        (None, Some(reference)) => {
            let at = reference.marked(typed, field.form)?;
            Some(reference.targets().get(at)?.key.clone())
        }
        (None, None) => None,
    }
}

/// The list of the values the cell being edited can have, or of the rows it can point at, in `layer`
/// under its editor, while that is on screen.
pub fn choices(table: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let Some((cell, field)) = table.editing().filter(|(_, field)| field.seen) else {
        return;
    };
    let (label, longest, items): (_, _, Vec<PopupItem>) = match (&field.choices, &field.reference) {
        (Some(choices), _) => {
            let listed = choices.listed(field.typed()).into_iter().map(|at| {
                let item = PopupItem::new(at.to_string(), choices.label(at));
                if choices.is_null(at) {
                    item.description("no value")
                } else {
                    item
                }
            });
            ("Values", choices.longest(), listed.collect())
        }
        (None, Some(reference)) => {
            let label = if reference.is_searching() {
                "Rows for the text before"
            } else {
                "Rows"
            };
            (label, reference.longest(), rows(reference, t))
        }
        (None, None) => return,
    };
    let marked = marked(field);
    let span = table.ui.layout().and_then(|l| l.span(cell.column..cell.column + 1));
    let longest = longest as f32 * t.size.mono_digit + 2.0 * t.space.xxl;
    let least = longest.clamp(NARROWEST, WIDEST);
    let width = span.map_or(least, |(_, width)| width.max(least));
    if let Some(said) = field.reference.as_ref().and_then(Reference::said)
        && items.is_empty()
    {
        layer.push(message(said, width, t));
        return;
    }
    PopupList::new(CHOICES, "cell-editor")
        .side(Side::Bottom)
        .align(Align::Start)
        .width(width)
        .active(marked.and_then(|marked| items.iter().position(|item| item.id() == marked)))
        .label(label)
        .empty_message("No such value")
        .items(items)
        .on_choose(move |s: &mut AppState, id: &str, tx: &mut Tx| choose(s, at, id, tx))
        .build(&t.kit, layer);
}

/// The rows the box of a foreign key lists, dimmed while they are those of the text before, and why the
/// search failed when a row that was gone to is still among them.
fn rows(reference: &Reference, t: &Theme) -> Vec<PopupItem> {
    let is_old = reference.is_searching();
    let found = reference.targets().iter().map(|target| {
        let label = target.label.as_deref().unwrap_or_default();
        let item = PopupItem::new(target.key.as_str(), target.key.as_str()).description(label);
        if is_old {
            item.label_with(text(&target.key).font(t.kit.ty.ui_compact).color(t.kit.c.text_weak))
        } else {
            item
        }
    });
    let failed = reference.said().filter(|_| !reference.targets().is_empty());
    let failed = failed.map(|why| PopupItem::new(FAILED, why).disabled(true));
    found.chain(failed).collect()
}

/// What the box of a foreign key says in place of rows, on as many lines as it needs.
fn message(said: &str, width: f32, t: &Theme) -> El {
    let said = text(said)
        .key(SAID)
        .font(t.kit.ty.ui_compact)
        .color(t.kit.c.text_weak)
        .wrap()
        .w_full();
    let surface = col()
        .key("cell-choices-message")
        .w(width)
        .padding(t.space.md)
        .child(said);
    let surface = popover::raised(&t.kit, surface, t.kit.radius.md);
    popover::anchored(&t.kit, surface, "cell-editor", Placement::BottomStart, GAP)
}

/// Takes the value `id` of the list for the cell being edited.
fn choose(s: &mut AppState, at: TabAt, id: &str, tx: &mut Tx) {
    if let Some(table) = table_mut(s, at)
        && let Some(layout) = table.ui.layout()
    {
        let finished = table.choose(id);
        leave(table, finished, &layout, tx);
    }
    after_edits(s, tx);
}

fn editor_text(s: &mut AppState, at: TabAt) -> Option<&mut TextEdit> {
    table_mut(s, at)?.editor_mut()
}
