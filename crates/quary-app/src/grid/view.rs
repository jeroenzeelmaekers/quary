//! What a selection draws over a grid's rows, and the context menu.

use rune::accesskit::Action;
use rune::{Color, Drag, El, KeyEvent, PointerPress, Tx, el};
use rune_kit::{Cell, MenuItem, State, TableStyle, context_menu};

use crate::commands;
use crate::state::AppState;
use crate::table_tab::{self, edit};
use crate::ui::Theme;
use crate::workspace::TabAt;

use super::commands::{COPY, MENU, checked};
use super::layout::{Hit, Layout};
use super::{keys, pointer, shown, shown_mut, speech};

/// The key of the ring around the active cell.
const ACTIVE: &str = "active-cell";
/// The key of the tint over the selected cells of one row.
const SELECTED: &str = "selected-cells";
const ACTIVE_RING: f32 = 1.5;

/// The cell of row numbers at row `i`, which stands out while the row is part of the selection.
pub fn number_cell(s: &AppState, at: TabAt, i: usize, number: u64) -> Cell {
    let cell = Cell::text(number.to_string()).mono();
    let selected = shown(s, at)
        .and_then(|grid| grid.ui.area(grid.grid))
        .is_some_and(|area| area.rows.contains(&i));
    if selected { cell } else { cell.muted() }
}

/// For `rune_kit::Table::row`: hears the presses on row `i` and draws the part of the selection
/// that is on it. Such a row has no hover fill: the tint over one leaves the text too little
/// contrast.
pub fn decorate(at: TabAt, layout: &Layout, t: &Theme) -> impl Fn(&AppState, usize, El) -> El + use<> {
    let style = TableStyle::from_kit(&t.kit);
    let tint = style.selected;
    let hover = style.stripe.mix(tint, 0.5);
    let ring = t.kit.c.border_focus;
    let layout = layout.clone();
    move |s, i, row| {
        let (drag, press) = (layout.clone(), layout.clone());
        let mut row = row
            .hover(hover)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if tx.press_point().is_none() {
                    pointer::on_press(s, at, i, None, tx);
                }
            })
            .on_a11y_action(move |s: &mut AppState, column: &str, action: Action, tx: &mut Tx| {
                action == Action::Click && pointer::on_press(s, at, i, Some(column), tx)
            })
            .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| pointer::on_drag(s, at, &drag, d, tx))
            .on_secondary_press(move |s: &mut AppState, point: PointerPress, tx: &mut Tx| {
                pointer::on_secondary_press(s, at, &press, point, tx);
            });
        let Some(grid) = shown(s, at) else { return row };
        let (Some(selection), Some(area)) = (grid.ui.selection(), grid.ui.area(grid.grid)) else {
            return row;
        };
        let over = |key: &'static str, (left, width): (f32, f32)| {
            el().key(key)
                .pin(Some(left), Some(0.0), None, Some(0.0))
                .w(width)
                .a11y_hidden()
        };
        if area.rows.contains(&i) {
            row = match speech::columns(&area, grid.grid) {
                None => row.a11y_selected(true),
                Some(columns) => row.a11y_selected(false).description(columns),
            };
            row = row.hover(Color::TRANSPARENT);
            if let Some(span) = layout.span(area.columns) {
                row = row.child(over(SELECTED, span).fill(tint).paint_order(-1));
            }
        }
        let active = selection.active();
        if active.row == i
            && let Some(span) = layout.span(active.column..active.column + 1)
        {
            row = row.child(over(ACTIVE, span).outline(ACTIVE_RING, -ACTIVE_RING, ring));
        }
        row
    }
}

/// Gives the built `table` the grid's keys, and the presses on its headers and past its rows.
pub fn finish(table: El, s: &AppState, at: TabAt, layout: &Layout) -> El {
    let (drag, keys, place) = (layout.clone(), layout.clone(), layout.clone());
    let table = table
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| pointer::on_drag(s, at, &drag, d, tx))
        .chain_on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| keys::on_key(s, at, &keys, ev, tx))
        .on_layout_tx(move |s: &mut AppState, rect: [f32; 4], tx: &mut Tx| {
            let Some((_, ui)) = shown_mut(s, at) else {
                return tx.live_only();
            };
            let is_shorter = rect[3] < std::mem::replace(&mut ui.height, rect[3]);
            tx.live_only();
            if is_shorter && let Some(cell) = edit::refused_cell(s, at) {
                place.scroll_to(cell, tx);
            }
        });
    let lead = shown(s, at).and_then(|grid| {
        let lead = grid.ui.selection()?.kept_within(grid.grid.size())?.lead();
        let column = &grid.grid.shown_columns().get(lead.column)?.id;
        Some(format!("{}/{column}", grid.row_key(lead.row)))
    });
    match lead {
        Some(cell) => table.active_descendant(cell),
        None => table,
    }
}

/// For `rune_kit::Table::on_header_secondary_press`: opens the context menu on a column.
pub fn header_menu(at: TabAt) -> impl Fn(&mut AppState, &str, PointerPress, &mut Tx) + 'static {
    move |s, column, press, tx| pointer::on_header_menu(s, at, column, press, tx)
}

/// The context menu of the grid on screen in the tab at `at`, drawn in `layer` while it is open.
pub fn menu(s: &AppState, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let grid = shown(s, at);
    let mut menu = context_menu(
        "grid-menu",
        el().key("grid-menu-anchor"),
        grid.as_ref().and_then(|grid| grid.ui.menu),
    )
    .on_close_tx(move |s: &mut AppState, tx: &mut Tx| {
        if let Some((_, ui)) = shown_mut(s, at) {
            ui.close_menu(tx);
        }
    });
    let of_table: &[Option<&'static str>] = match &grid {
        Some(grid) if grid.result.is_none() => edit::MENU,
        _ => &[],
    };
    let offered = of_table
        .iter()
        .filter(|entry| entry.is_none_or(|id| edit::is_offered(s, id)));
    for entry in offered.chain(MENU) {
        menu = match *entry {
            Some(command) => menu.item(item(s, at, command)),
            None => menu.separator(),
        };
    }
    if grid.as_ref().is_some_and(|grid| grid.result.is_none()) {
        let on_header = grid
            .as_ref()
            .is_some_and(|grid| matches!(grid.ui.menu_on, Some(Hit::Header(_))));
        if on_header {
            menu = menu.separator();
            for command in table_tab::SORT {
                menu = menu.item(item(s, at, command));
            }
        }
        menu = menu.separator();
        for command in table_tab::CELL {
            menu = menu.item(item(s, at, command));
        }
    }
    if let Some(grid) = grid {
        menu = menu.focus_return(grid.key());
    }
    menu.build(&t.kit, layer)
}

/// Whether `command` can act on what the menu was asked for on. A row number stands for no column,
/// and a header for no value.
pub(super) fn fits(command: &str, on: Option<Hit>) -> bool {
    match on {
        _ if !table_tab::CELL.contains(&command) => true,
        None | Some(Hit::Cell(_)) => true,
        Some(Hit::Header(_)) => command == table_tab::BY_NULL,
        Some(Hit::RowNumber(_) | Hit::Corner) => false,
    }
}

fn item(s: &AppState, at: TabAt, command: &'static str) -> MenuItem {
    let title = commands::find(command).map_or(command, |c| c.title);
    let title = match command {
        COPY => "Copy",
        edit::PASTE => "Paste",
        edit::DELETE if edit::restores(s) => "Restore Row",
        _ => title,
    };
    let mut item =
        MenuItem::new(title)
            .key(format!("grid-menu/{command}"))
            .on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
                if let Some((grid, ui)) = shown_mut(s, at) {
                    if table_tab::CELL.contains(&command) || table_tab::SORT.contains(&command) {
                        ui.select_menu_place(grid.size());
                    }
                    ui.close_menu(tx);
                }
                commands::press(s, command, tx);
            });
    if command == COPY {
        item = item.shortcut(if cfg!(target_os = "macos") { "⌘C" } else { "Ctrl+C" });
    }
    match command {
        edit::EDIT => item = item.shortcut("↩"),
        edit::PASTE => item = item.shortcut(if cfg!(target_os = "macos") { "⌘V" } else { "Ctrl+V" }),
        edit::DELETE => item = item.shortcut("⌫"),
        _ => {}
    }
    if let Some(on) = checked(s, command) {
        item = item.checked(on);
    }
    let on = shown(s, at).and_then(|grid| grid.ui.menu_on);
    if !commands::is_enabled(s, command) || !fits(command, on) {
        item = item.state(State::Disabled);
        if let Some(why) = commands::missing(s, command) {
            item = item.help(why);
        }
    }
    item
}
