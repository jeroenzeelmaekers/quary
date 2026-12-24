//! A table tab's pane: one page of rows, or what stands in for it while it loads or after it
//! failed, over the bottom bar that moves between pages.

use std::borrow::Cow;

use quary_core::grid::thousands;
use quary_core::query::page::{PAGE_SIZES, RowCount};
use rune::{Align, ColorMatrix, El, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, ControlSize, IconButton, IconButtonVariant, Select, SelectState, Spinner, Table,
    TableColumn, TableState, glyphs,
};

use crate::commands;
use crate::state::AppState;
use crate::ui::icons::Icon;
use crate::ui::{Theme, cells, rule};
use crate::workspace::{Conn, Tab, TabAt, Workspace};

use super::commands::{COUNT, NEXT, PREVIOUS, REFRESH, STOP_COUNT};
use super::{TableTab, structure};

const ROW_NUMBER: &str = "#";
/// How strongly the rows of the page shown fade while the next one loads.
const LOADING_OPACITY: f32 = 0.45;

fn table_tab(s: &AppState, at: TabAt) -> Option<&TableTab> {
    s.tab(at)?.as_table()
}

fn grid_state(s: &AppState, at: TabAt) -> &TableState {
    table_tab(s, at).map_or(&s.detached.table, |t| &t.table)
}

fn grid_state_mut(s: &mut AppState, at: TabAt) -> &mut TableState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(Tab::as_table_mut)
        .map_or(&mut detached.table, |t| &mut t.table)
}

fn page_sizes_mut(s: &mut AppState, at: TabAt) -> &mut SelectState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(Tab::as_table_mut)
        .map_or(&mut detached.select, |t| &mut t.page_sizes)
}

pub(super) fn message(key: &str, title: &str, detail: Option<String>, action: Option<El>, t: &Theme) -> El {
    let mut body = col()
        .items_center()
        .gap(t.space.sm)
        .max_w(t.size.message)
        .child(text(title).key("message").font(t.ty.title).color(t.kit.c.text_muted));
    if let Some(detail) = detail {
        body = body.child(
            text(detail)
                .key("detail")
                .font(t.ty.secondary)
                .color(t.faint_text)
                .wrap()
                .selectable(true),
        );
    }
    if let Some(action) = action {
        body = body.child(action);
    }
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .padding(t.space.xxl)
        .child(body)
}

pub(super) fn command_button(s: &AppState, id: &'static str, title: &str, t: &Theme) -> El {
    Button::new(title)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        })
        .build(&t.kit)
        .key(id)
}

/// What the line under the rows says when the order does not give every row one place.
pub const UNSTABLE: &str = "Row order isn't stable — pages may repeat or skip rows";
const WHY_UNSTABLE: &str = "No key or row locator tells every row of this relation apart, so rows that tie in every sortable column can change places between pages.";

/// The warning has a line of its own, so nothing in the bottom bar cuts it short.
fn unstable(t: &Theme) -> El {
    row()
        .key("unstable")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .gap(t.space.xs)
        .center_y()
        .child(Icon::Warning.view(t))
        .child(
            text(UNSTABLE)
                .font(t.ty.secondary)
                .color(t.kit.c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate()
                .help(format!("{UNSTABLE}. {WHY_UNSTABLE}"))
                .description(WHY_UNSTABLE),
        )
}

pub(super) fn icon_button(s: &AppState, id: &'static str, icon: &'static rune::Icon, label: &str, t: &Theme) -> El {
    let keys = commands::shortcut(s, id);
    let label = if keys.is_empty() {
        label.to_owned()
    } else {
        format!("{label} ({keys})")
    };
    IconButton::new(icon)
        .variant(IconButtonVariant::GhostMuted)
        .label(label)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        })
        .build(&t.kit)
        .key(id)
}

fn grid(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    let colors = t.types;
    let offset = tt.paging.offset();
    let last = offset + tt.grid.len() as u64;
    let digits = last.max(1).ilog10() as f32 + 1.0;
    let mut table = Table::new(
        move |s: &AppState| grid_state(s, at),
        move |s: &mut AppState| grid_state_mut(s, at),
        move |s: &AppState| table_tab(s, at).map_or(0, |t| t.grid.len()),
        move |_: &AppState, i| Cow::Owned(i.to_string()),
    )
    .name("Rows")
    .scroll_wide(true)
    .virtual_columns(true)
    .frozen_columns(1)
    .selectable_cells(true)
    .scroll_bar(true)
    .zebra(true)
    .column(
        TableColumn::new(ROW_NUMBER, ROW_NUMBER)
            .label("Row")
            .width(digits * t.size.mono_digit + t.space.xxl)
            .align(Align::End)
            .resizable(false),
    );
    for c in &tt.grid.columns {
        let column = TableColumn::new(c.id.clone(), c.name.clone())
            .width(c.width)
            .min(t.size.column_min);
        table = table.column(if c.is_numeric() {
            column.align(Align::End)
        } else {
            column
        });
    }
    let grid = table
        .cell(move |s: &AppState, i, id| {
            let Some(tt) = table_tab(s, at) else {
                return Cell::text("");
            };
            if id == ROW_NUMBER {
                return Cell::text((tt.paging.offset() + i as u64 + 1).to_string())
                    .mono()
                    .muted();
            }
            let Some(c) = tt.grid.column_index(id) else {
                return Cell::text("");
            };
            cells::value(&colors, tt.grid.columns[c].class, tt.grid.value(i, c))
        })
        .build(s, &t.kit)
        .grow(1.0)
        .min_h(0.0);
    if tt.is_loading() {
        grid.color_matrix(ColorMatrix::opacity(LOADING_OPACITY))
    } else {
        grid
    }
}

fn body(s: &AppState, w: &Workspace, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    if let Some(error) = tt.error() {
        let retry = Button::new("Retry")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                commands::press(s, REFRESH, tx);
            })
            .build(&t.kit)
            .key("retry");
        let title = if tt.has_page() {
            "The page could not be loaded"
        } else {
            "The table could not be opened"
        };
        return message("table-error", title, Some(error.to_owned()), Some(retry), t);
    }
    if tt.grid.columns.is_empty() {
        let (title, spinner) = match &w.conn {
            Conn::Connecting => ("Connecting…", true),
            Conn::Failed(_) => ("Not connected", false),
            Conn::Ready(_) => ("Loading…", true),
        };
        let spinner = spinner.then(|| Spinner::new().size(t.size.icon).build(&t.kit));
        return message("table-loading", title, None, spinner, t);
    }
    if tt.grid.is_empty() && !tt.is_loading() {
        let (title, detail) = if tt.paging.page == 0 {
            ("This table has no rows", None)
        } else {
            ("No rows on this page", Some(tt.paging.range_label()))
        };
        return message("table-empty", title, detail, None, t);
    }
    grid(s, tt, at, t)
}

fn count(s: &AppState, tt: &TableTab, t: &Theme) -> Option<El> {
    if tt.is_counting() {
        return Some(
            row()
                .gap(t.space.xs)
                .center_y()
                .child(
                    text("Counting…")
                        .key("counting")
                        .font(t.ty.secondary)
                        .color(t.faint_text),
                )
                .child(
                    command_button(s, STOP_COUNT, "Stop", t)
                        .help(commands::missing(s, STOP_COUNT).unwrap_or_else(|| "Stop counting the rows".to_owned())),
                ),
        );
    }
    if matches!(tt.paging.count, RowCount::Exact(_)) || !tt.has_page() {
        return None;
    }
    let button = command_button(s, COUNT, "Count", t);
    Some(match &tt.count_error {
        Some(error) => button.help(format!("The count failed: {error}")),
        None => button.help("Count the rows exactly"),
    })
}

fn page_label(size: u64) -> String {
    format!("{} rows", thousands(size))
}

fn page_size(tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let mut sizes = PAGE_SIZES.to_vec();
    if !sizes.contains(&tt.paging.size) {
        sizes.push(tt.paging.size);
        sizes.sort_unstable();
    }
    let labels: Vec<String> = sizes.iter().map(|&n| page_label(n)).collect();
    let current = page_label(tt.paging.size);
    Select::new("page-size", &labels)
        .current(Some(current.as_str()))
        .help("Rows per page")
        .open_state(&tt.page_sizes, move |s: &mut AppState| page_sizes_mut(s, at))
        .on_choose(move |s: &mut AppState, chosen: &str, _: &mut Tx| {
            let size = sizes.iter().copied().find(|&n| page_label(n) == chosen);
            if let (Some(size), Some(w)) = (size, s.workspace_mut(at.workspace)) {
                w.table_do(at.tab, |table, tab| table.set_page_size(tab, size));
            }
        })
        .build(&t.kit, layer)
}

fn summary(tt: &TableTab) -> String {
    let columns = tt.query.columns.len().max(tt.grid.columns.len());
    let mut parts = vec![format!("{columns} columns")];
    if let Some(took) = tt.took {
        parts.push(duration(took));
    }
    parts.join(" · ")
}

fn duration(d: std::time::Duration) -> String {
    match d.as_secs_f64() {
        s if s < 1.0 => format!("{:.0} ms", s * 1000.0),
        s => format!("{s:.2} s"),
    }
}

fn bar(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let range = match tt.loading_page() {
        Some(page) if !tt.grid.columns.is_empty() => format!("Loading page {}…", thousands(page + 1)),
        _ if tt.has_page() && !tt.grid.columns.is_empty() => tt.paging.range_label(),
        _ => String::new(),
    };
    let mut left = row()
        .gap(t.space.md)
        .center_y()
        .shrink()
        .child(structure::switch(s, tt, t))
        .child(
            text(range.clone())
                .key("range")
                .font(t.ty.secondary)
                .color(t.kit.c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate()
                .help_when_truncated(range),
        );
    if let Some(count) = count(s, tt, t) {
        left = left.child(count);
    }
    let page = text(format!("Page {}", thousands(tt.paging.page + 1)))
        .key("page")
        .font(t.ty.secondary)
        .color(t.kit.c.text_muted);
    let right = row()
        .gap(t.space.xs)
        .center_y()
        .shrink()
        .child(
            text(summary(tt))
                .key("summary")
                .font(t.ty.secondary)
                .color(t.faint_text)
                .min_w(0.0)
                .shrink()
                .truncate()
                .help_when_truncated(summary(tt)),
        )
        .child(el().w(t.space.sm))
        .child(page_size(tt, at, t, layer))
        .child(icon_button(s, REFRESH, Icon::Refresh.svg(), "Refresh", t))
        .child(icon_button(s, PREVIOUS, &glyphs::CHEVRON_LEFT, "Previous Page", t))
        .child(page)
        .child(icon_button(s, NEXT, &glyphs::CHEVRON_RIGHT, "Next Page", t));
    row()
        .key("status")
        .w_full()
        .h(t.size.status_bar + t.space.xs)
        .px(t.space.lg)
        .gap(t.space.lg)
        .center_y()
        .justify_between()
        .child(left)
        .child(right)
}

/// The pane of the table tab `tt`, which `at` finds again from a handler. Both sides stay mounted
/// once shown, so each keeps its own scroll.
pub fn view(s: &AppState, w: &Workspace, tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let on_structure = tt.shows_structure();
    let mut pane = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT)
        .child(body(s, w, tt, at, t).hidden(on_structure));
    if tt.pane.was_shown() {
        pane = pane.child(structure::view(s, tt, at, t).hidden(!on_structure));
    }
    if !on_structure && tt.has_page() && !tt.order_is_stable() {
        pane = pane.child(rule(t)).child(unstable(t));
    }
    pane.child(rule(t)).child(if on_structure {
        structure::bar(s, tt, t)
    } else {
        bar(s, tt, at, t, layer)
    })
}
