//! A query tab's pane: the SQL editor, the result grid or what stands in for it, and a status line.

use std::borrow::Cow;

use quary_core::grid::{self, Status};
use rune::{Align, Color, El, KeyEvent, LineFill, Tx, col, row, text};
use rune_kit::{Cell, CodeEditor, Table, TableColumn, TableState};

use crate::commands;
use crate::state::AppState;
use crate::ui::{Theme, rule};
use crate::workspace::{Conn, TabAt, Workspace};

use super::commands::is_query_command;
use super::{QueryTab, sort_dir};

const ROW_NUMBER: &str = "#";

fn table(s: &AppState, at: TabAt) -> &TableState {
    s.query(at).map_or(&s.detached.table, |q| &q.table)
}

fn table_mut(s: &mut AppState, at: TabAt) -> &mut TableState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(|t| t.as_query_mut())
        .map_or(&mut detached.table, |q| &mut q.table)
}

fn results(s: &AppState, w: &Workspace, q: &QueryTab, at: TabAt, t: &Theme) -> El {
    if q.grid.columns.is_empty() {
        let message = match (&w.conn, &q.grid.status) {
            (Conn::Connecting, _) => "Connecting…",
            (Conn::Failed(_), _) => "Not connected",
            (_, Status::Loading) => "Running…",
            (_, Status::Failed(_)) => "The query failed",
            (_, Status::Changed(..)) => "Done",
            _ if w.tables.is_empty() => "This database has no tables yet",
            _ => "Pick a table, or write a query and press ⌘↩",
        };
        let detail = match (&w.conn, &q.grid.status) {
            (Conn::Failed(err), _) | (_, Status::Failed(err)) => Some(err.clone()),
            (_, Status::Changed(..)) => Some(q.status_line()),
            _ => None,
        };
        let mut body = col()
            .items_center()
            .gap(t.space.sm)
            .max_w(t.size.message)
            .child(text(message).key("message").font(t.ty.title).color(t.kit.c.text_muted));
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
        return col()
            .key("results-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .padding(t.space.xxl)
            .child(body);
    }
    let null = t.types.null;
    let digits = q.grid.len().max(1).ilog10() as f32 + 1.0;
    let mut table = Table::new(
        move |s: &AppState| table(s, at),
        move |s: &mut AppState| table_mut(s, at),
        move |s: &AppState| s.query(at).map_or(0, |q| q.grid.len()),
        move |s: &AppState, i| match s.query(at) {
            Some(q) => Cow::Owned(q.grid.row_number(i).to_string()),
            None => Cow::Owned(i.to_string()),
        },
    )
    .name("Results")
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
    for c in &q.grid.columns {
        let column = TableColumn::new(c.id.clone(), c.name.clone())
            .width(c.width)
            .min(t.size.column_min)
            .sortable();
        table = table.column(if c.is_numeric() {
            column.align(Align::End)
        } else {
            column
        });
    }
    table
        .cell(move |s: &AppState, i, id| {
            let Some(q) = s.query(at) else {
                return Cell::text("");
            };
            if id == ROW_NUMBER {
                return Cell::text((q.grid.row_number(i) + 1).to_string()).mono().muted();
            }
            let Some(c) = q.grid.column_index(id) else {
                return Cell::text("");
            };
            match q.grid.value(i, c) {
                None => Cell::text("NULL").color(null),
                Some(v) if q.grid.columns[c].is_numeric() => Cell::text(v).mono(),
                Some(v) => Cell::text(grid::display(v)),
            }
        })
        .on_sort(move |s: &mut AppState, column, dir, _| {
            if let Some(q) = s.query_mut(at) {
                q.sort(column, sort_dir(dir));
            }
        })
        .build(s, &t.kit)
        .grow(1.0)
        .min_h(0.0)
}

/// Says that the grid holds only the first rows of a result set the row cap cut short.
fn capped(q: &QueryTab, t: &Theme) -> El {
    let rows = grid::thousands(q.grid.len() as u64);
    let info = t.kit.c.info;
    row()
        .key("capped")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .fill(info.bg)
        .child(
            text(format!(
                "Showing the first {rows} rows: the row cap stopped reading the rest of the result."
            ))
            .font(t.ty.secondary)
            .color(info.fg)
            .truncate(),
        )
}

/// The running statement's mark in the editor: the accent, faint behind the text and solid at
/// the edge.
fn running_mark(q: &QueryTab, t: &Theme) -> Option<LineFill> {
    let ran = q.running_range()?;
    Some(
        LineFill::new(ran.start, ran.end)
            .bg(Color { a: 0.12, ..t.accent })
            .left_bar(2.0, t.accent),
    )
}

/// The query commands' keys, taken before the editor reads them as typing.
fn editor_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match s.keymap.command_for(|chord| chord.matches_tx(ev, tx)) {
        Some(id) if is_query_command(id) => commands::press(s, id, tx),
        _ => false,
    }
}

fn status_bar(w: &Workspace, q: &QueryTab, t: &Theme) -> El {
    let failed = matches!(q.grid.status, Status::Failed(_));
    let connection = match &w.conn {
        Conn::Connecting => "Connecting…".to_owned(),
        Conn::Ready(name) => name.clone(),
        Conn::Failed(_) => "Not connected".to_owned(),
    };
    row()
        .key("status")
        .w_full()
        .h(t.size.status_bar)
        .px(t.space.lg)
        .gap(t.space.lg)
        .center_y()
        .justify_between()
        .child(
            text(q.status_line())
                .key("message")
                .font(t.ty.secondary)
                .color(if failed {
                    t.kit.c.danger.icon
                } else {
                    t.kit.c.text_muted
                })
                .truncate(),
        )
        .child(
            text(connection)
                .key("connection")
                .font(t.ty.secondary)
                .color(t.faint_text),
        )
}

/// The pane of the query tab `q`, which `at` finds again from a handler.
pub fn view(s: &AppState, w: &Workspace, q: &QueryTab, at: TabAt, t: &Theme) -> El {
    let mut editor = CodeEditor::new(&q.sql)
        .language("sql")
        .label("SQL")
        .placeholder("SELECT …")
        .on_edit_opt(move |s: &mut AppState| s.query_mut(at).map(|q| &mut q.sql))
        .on_key(editor_key);
    if let Some(mark) = running_mark(q, t) {
        editor = editor.line_fill(mark);
    }
    let editor = editor.build(&t.kit).key("sql").w_full().h(t.size.editor);
    let mut pane = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT)
        .child(editor)
        .child(rule(t));
    if q.is_capped() {
        pane = pane.child(capped(q, t)).child(rule(t));
    }
    pane.child(results(s, w, q, at, t))
        .child(rule(t))
        .child(status_bar(w, q, t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;
    use rune_kit::SortDir;

    fn two_tabs() -> (AppState, TabAt, TabAt) {
        let mut s = AppState::new(None);
        let workspace = s.open(Source::demo());
        let w = s.workspace_mut(workspace).expect("the workspace was just opened");
        let first = w.active_tab.expect("a workspace opens with a tab");
        let second = w.open_query_tab();
        let at = |tab| TabAt { workspace, tab };
        (s, at(first), at(second))
    }

    #[test]
    fn the_table_lens_reaches_its_own_tab() {
        let (mut s, first, second) = two_tabs();
        table_mut(&mut s, second).set_sort("c0", SortDir::Descending);
        assert_eq!(table(&s, second).sort(), Some(("c0", SortDir::Descending)));
        assert_eq!(table(&s, first).sort(), None);
    }

    #[test]
    fn the_table_lens_of_a_closed_tab_touches_no_open_one() {
        let (mut s, first, second) = two_tabs();
        if let Some(w) = s.workspace_mut(second.workspace) {
            w.tabs.retain(|t| t.id == first.tab);
        }
        table_mut(&mut s, second).set_sort("c0", SortDir::Descending);
        assert_eq!(table(&s, first).sort(), None);
        assert!(s.query(second).is_none());
    }
}
