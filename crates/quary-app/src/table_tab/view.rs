//! A table tab's pane: one page of rows, or what stands in for it while it loads or after it
//! failed, over the bottom bar that moves between pages.

use std::borrow::Cow;

use quary_core::grid::thousands;
use quary_core::query::page::{PAGE_SIZES, RowCount};
use rune::{ColorMatrix, El, LiveRegion, Tx, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, ControlSize, IconButton, IconButtonVariant, Kit, Select, SelectState, Spinner, Table,
    TableState, glyphs,
};

use crate::commands;
use crate::grid::{self, Layout, ROW_NUMBER};
use crate::state::AppState;
use crate::ui::cells::{self, Cells, Header, HeaderColors, Look};
use crate::ui::icons::Icon;
use crate::ui::{Theme, next_action, rule};
use crate::windows;
use crate::workspace::{Conn, Tab, TabAt, Workspace};

use super::commands::{COUNT, NEXT, PREVIOUS, REFRESH, STOP, STOP_COUNT};
use super::commit::{self, DISCARD, PREVIEW, changes_label};
use super::edit::{self, CellState, RowMark};
use super::filter::commands::{CLEAR, FILTER};
use super::sort::CLEAR as CLEAR_SORT;
use super::{GRID, TableTab, filter, sort, structure};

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

/// How many rows were added, deleted and changed, on this page or another, how those edits stand, and
/// what can be done with them, unless the strip over the bar says so.
fn edited(s: &AppState, tt: &TableTab, t: &Theme) -> Option<El> {
    let counts = tt.staged_counts();
    (counts.total() > 0).then(|| {
        let count = text(format!("{}, {}", changes_label(counts), tt.state_word()))
            .key("edited")
            .font(t.ty.secondary)
            .color(t.change.modified.text)
            .truncate()
            .min_w(0.0)
            .shrink()
            .help(tt.state_help());
        let has_strip = tt.commit_line().is_some();
        let buttons = (!has_strip).then(|| {
            [
                command_button(s, PREVIEW, "Preview…", t),
                command_button(s, DISCARD, "Discard…", t),
            ]
        });
        row()
            .gap(t.space.xs)
            .center_y()
            .min_w(0.0)
            .shrink()
            .child(count)
            .children(buttons.into_iter().flatten())
    })
}

/// Why the last edit was refused, or where the last change went, on a line of its own over the bottom bar.
fn refused(tt: &TableTab, t: &Theme) -> Option<El> {
    let why = text(tt.refusal()?.to_owned())
        .key("edit-refused")
        .font(t.ty.secondary)
        .color(t.kit.c.text_muted)
        .wrap()
        .min_w(0.0)
        .shrink();
    Some(
        row()
            .w_full()
            .px(t.space.lg)
            .py(t.space.xs)
            .gap(t.space.xs)
            .center_y()
            .children(tt.is_refused().then(|| Icon::Warning.view(t)))
            .child(why),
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

/// What the header of the column `name` says, as far as the table's structure tells.
fn header<'a>(tt: &TableTab, name: &'a str) -> Header<'a> {
    let structure = tt.structure.as_ref();
    Header {
        name,
        primary_key: structure.is_some_and(|t| t.in_primary_key(name)),
        foreign_key: structure.is_some_and(|t| t.in_foreign_key(name)),
        type_name: None,
        sorted: tt.sorted(name),
    }
}

/// Sorts by the column a header stands for. The headers draw the sort themselves, since the kit's own
/// state knows one column and no way back to none.
fn on_header(s: &mut AppState, at: TabAt, id: &str, tx: &mut Tx) {
    windows::adopt(s, tx);
    tx.focus(GRID, false);
    let add = tx.mods().shift;
    grid_state_mut(s, at).clear_sort();
    if edit::keeps_selection(s, at, tx) {
        return;
    }
    let column = table_tab(s, at).and_then(|tt| tt.grid.shown_columns().get(tt.grid.column_index(id)?));
    let Some(name) = column.map(|column| column.name.clone()) else {
        return;
    };
    if let Some(w) = s.workspace_mut(at.workspace) {
        w.table_do(at.tab, |table, tab| table.click_header(tab, &name, add));
    }
    sort::to_top(tx);
    edit::announce(s, tx);
}

fn rows(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    let settings = s.prefs.get();
    let style = cells::table_style(t, settings.grid_density, false);
    let cells = Cells::new(t);
    let headers = HeaderColors::new(t);
    let offset = tt.paging.offset();
    let last = offset + tt.grid.len() as u64;
    let columns = grid::columns(&tt.grid, last, t);
    let layout = Layout::new(GRID, &columns, &tt.table, &style);
    let (sign, sign_color) = (t.size.icon, t.kit.c.warning.icon);
    tt.ui.note_layout(&layout);
    let mut table = Table::new(
        move |s: &AppState| grid_state(s, at),
        move |s: &mut AppState| grid_state_mut(s, at),
        move |s: &AppState| table_tab(s, at).map_or(0, |t| t.grid.len()),
        move |s: &AppState, i| Cow::Owned(table_tab(s, at).map_or(i, |t| t.row_key(i)).to_string()),
    )
    .name("Rows")
    .scroll_wide(true)
    .virtual_columns(true)
    .frozen_columns(1)
    .scroll_bar(true)
    .zebra(settings.grid_stripes)
    .style(style);
    for column in columns {
        let shown = tt
            .grid
            .column_index(column.id())
            .map(|c| &tt.grid.shown_columns()[c].name);
        table = table.column(match shown {
            Some(name) if tt.can_sort(name) => column.label(header(tt, name).label()).sortable(),
            Some(name) => column.label(header(tt, name).label()),
            None => column,
        });
    }
    let table = table
        .cell(move |s: &AppState, i, id| {
            let Some(tt) = table_tab(s, at) else {
                return Cell::text("");
            };
            let number = tt.paging.offset() + i as u64 + 1;
            if id == ROW_NUMBER {
                return match tt.row_mark(i) {
                    _ if tt.is_failed_row(i) => {
                        let place = match tt.row_mark(i) {
                            Some(RowMark::New) => format!("New row {}", tt.new_row_number(i)),
                            _ => format!("Row {number}"),
                        };
                        let sign = icon(Icon::Warning.svg(), sign)
                            .color(sign_color)
                            .label(format!("{place}, not committed"))
                            .help("The last commit failed on this row");
                        Cell::el(row().key("refused-row").w_full().justify_end().center_y().child(sign))
                    }
                    Some(RowMark::New) => cells.new_row(id, tt.new_row_number(i), tt.state_word()),
                    Some(RowMark::Deleted) => cells.deleted_row(id, number, tt.state_word()),
                    None => grid::number_cell(s, at, i, number),
                };
            }
            let Some(c) = tt.grid.column_index(id) else {
                return Cell::text("");
            };
            let class = tt.grid.shown_columns()[c].class;
            let look = Look {
                selected: tt.is_selected(i, c),
                refused: tt.is_failed_cell(i, c),
                state: tt.state_word(),
            };
            match tt.cell(i, c) {
                CellState::Read(value) => cells.cell(id, class, value),
                CellState::Edited(changed) => cells.edited(id, class, changed.value, changed.was, look),
                CellState::New(value) => cells.inserted(id, class, value, look),
                CellState::Deleted(value) => cells.deleted(id, class, value, look),
            }
        })
        .header_cell(move |s: &AppState, id: &str, _: &Kit| {
            let tt = table_tab(s, at)?;
            let column = tt.grid.shown_columns().get(tt.grid.column_index(id)?)?;
            let header = header(tt, &column.name);
            (!header.is_plain()).then(|| header.draw(&headers))
        })
        .on_sort(move |s: &mut AppState, id, _, tx| on_header(s, at, id, tx))
        .row(edit::decorate(at, &layout, t, grid::decorate(at, &layout, t)))
        .on_header_secondary_press(grid::header_menu(at))
        .build(s, &t.kit)
        .grow(1.0)
        .min_h(0.0);
    let table = grid::finish(table, s, at, &layout);
    let is_of_before = tt.filter_error().is_some() && tt.editing().is_none();
    if tt.is_loading() || is_of_before {
        table.color_matrix(ColorMatrix::opacity(LOADING_OPACITY))
    } else {
        table
    }
}

fn body(s: &AppState, w: &Workspace, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    if let Some(error) = tt.error().filter(|_| tt.filter_error().is_none()) {
        let retry = Button::new("Retry")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                commands::press(s, REFRESH, tx);
            })
            .build(&t.kit)
            .key("retry");
        let title = if !tt.has_page() {
            "The table could not be opened"
        } else if tt.is_sorting {
            "The rows could not be sorted"
        } else {
            "The page could not be loaded"
        };
        let unsort = (tt.has_page() && !tt.sort.is_empty()).then(|| command_button(s, CLEAR_SORT, "Clear Sort", t));
        let actions = row().gap(t.space.md).center_y().child(retry).children(unsort);
        return message("table-error", title, Some(error.to_owned()), Some(actions), t);
    }
    if tt.grid.shown_columns().is_empty() {
        let (title, spinner) = match &w.conn {
            Conn::Ready(_) => ("Loading…", true),
            conn => (conn.label(), !conn.is_down()),
        };
        let spinner = spinner.then(|| Spinner::new().size(t.size.icon).build(&t.kit));
        return message("table-loading", title, None, spinner, t);
    }
    if !tt.shows_rows() {
        let (title, detail, action) = if tt.paging.page > 0 {
            let range = Some(tt.paging.range_label());
            (
                "No rows on this page",
                range,
                next_action(s, PREVIOUS, "Previous Page", t),
            )
        } else if tt.is_filtered() {
            let clear = next_action(s, CLEAR, "Clear Filters", t).key("show-every-row");
            ("No rows match the filter", None, clear)
        } else {
            ("This table has no rows", None, next_action(s, REFRESH, "Refresh", t))
        };
        return message("table-empty", title, detail, Some(action), t);
    }
    rows(s, tt, at, t)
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
        .on_choose(move |s: &mut AppState, chosen: &str, tx: &mut Tx| {
            let size = sizes.iter().copied().find(|&n| page_label(n) == chosen);
            if let (Some(size), Some(w)) = (size, s.workspace_mut(at.workspace)) {
                w.table_do(at.tab, |table, tab| table.set_page_size(tab, size));
            }
            edit::announce(s, tx);
        })
        .build(&t.kit, layer)
}

fn summary(tt: &TableTab) -> String {
    let columns = tt.query.columns.len().max(tt.grid.shown_columns().len());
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
        Some(page) if !tt.grid.shown_columns().is_empty() => format!("Loading page {}…", thousands(page + 1)),
        _ if tt.has_page() && !tt.grid.shown_columns().is_empty() => tt.paging.range_label(),
        _ => String::new(),
    };
    let mut left = row()
        .key("status-left")
        .gap(t.space.md)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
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
    if tt.is_loading() && tt.has_page() {
        let why = commands::missing(s, STOP).unwrap_or_else(|| "Stop loading the page".to_owned());
        left = left.child(command_button(s, STOP, "Stop", t).help(why));
    }
    left = left.children(filter::indicator(s, tt, t));
    if let Some(count) = count(s, tt, t) {
        left = left.child(count);
    }
    let left = left.children(edited(s, tt, t));
    let page = text(format!("Page {}", thousands(tt.paging.page + 1)))
        .key("page")
        .font(t.ty.secondary)
        .color(t.kit.c.text_muted);
    let add_button = icon_button(s, edit::ADD, Icon::AddRow.svg(), "Add Row", t);
    let add_button = match commands::missing(s, edit::ADD) {
        Some(why) => add_button.help(why),
        None => add_button,
    };
    let right = row()
        .key("status-right")
        .gap(t.space.xs)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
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
        .child(add_button)
        .child(icon_button(s, FILTER, Icon::Filter.svg(), "Filter Rows", t))
        .child(icon_button(s, REFRESH, Icon::Refresh.svg(), "Refresh", t))
        .child(icon_button(s, PREVIOUS, &glyphs::CHEVRON_LEFT, "Previous Page", t))
        .child(page)
        .child(icon_button(s, NEXT, &glyphs::CHEVRON_RIGHT, "Next Page", t));
    row()
        .key("status")
        .w_full()
        .min_h(t.size.status_bar + t.space.xs)
        .px(t.space.lg)
        .gap(t.space.md)
        .center_y()
        .flex_wrap()
        .justify_between()
        .child(left)
        .child(right)
}

/// What the server said beside the rows, over them.
fn notice(tt: &TableTab, t: &Theme) -> Option<El> {
    let said = tt.notice().filter(|_| tt.error().is_none())?;
    let strip = row()
        .key("table-notice")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .gap(t.space.md)
        .center_y()
        .child(Icon::Warning.view(t))
        .child(
            text(said)
                .key("table-notice-text")
                .font(t.ty.secondary)
                .color(t.kit.c.text_muted)
                .wrap()
                .selectable(true)
                .live_region(LiveRegion::Polite)
                .grow(1.0)
                .shrink(),
        );
    Some(strip)
}

/// The pane of the table tab `tt`, which `at` finds again from a handler. Both sides stay mounted
/// once shown, so each keeps its own scroll.
pub fn view(s: &AppState, w: &Workspace, tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let on_structure = tt.shows_structure();
    let mut pane = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT);
    if !on_structure && tt.filter.open {
        pane = pane.child(filter::bar(s, tt, at, t, layer)).child(rule(t));
    }
    if !on_structure {
        pane = pane.children(filter::problem(tt, t)).children(notice(tt, t));
    }
    pane = pane.child(body(s, w, tt, at, t).hidden(on_structure));
    if tt.pane.was_shown() {
        pane = pane.child(structure::view(s, tt, at, t).hidden(!on_structure));
    }
    if !on_structure && tt.has_page() && !tt.order_is_stable() {
        pane = pane.child(rule(t)).child(unstable(t));
    }
    if !on_structure && let Some(refused) = refused(tt, t) {
        pane = pane.child(rule(t)).child(refused);
    }
    if let Some(strip) = commit::strip(s, tt, t) {
        pane = pane.child(rule(t)).child(strip);
    }
    commit::sheet(tt, at, t, layer);
    edit::sheet(tt, at, t, layer);
    edit::choices(tt, at, t, layer);
    edit::large(tt, at, t, layer);
    pane.child(rule(t))
        .child(if on_structure {
            structure::bar(s, tt, t)
        } else {
            bar(s, tt, at, t, layer)
        })
        .child(grid::menu(s, at, t, layer))
}
