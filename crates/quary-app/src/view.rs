//! The window: a sidebar of tables, the SQL editor, the result grid and a status line.

use std::borrow::Cow;

use quary_core::grid::{self, Status};
use quary_core::object::ObjectKind;
use rune::{Align, Color, Cx, El, Icon, KeyEvent, Tx, col, el, row, text};
use rune_kit::shell::{self, Sidebar, SidebarRow, SidebarSection, SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, Cell, CodeEditor, ControlSize, Kit, Table, TableColumn};

use crate::state::{Conn, State, sort_dir};

static TABLE: Icon = Icon {
    name: "quary-table",
    view: 16.0,
    body: r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.5 6.5H13.5M6.5 6.5V13" stroke="currentColor" stroke-width="1.2"/>"#,
};
static VIEW: Icon = Icon {
    name: "quary-view",
    view: 16.0,
    body: r#"<path d="M1.5 8C3 5 5.3 3.5 8 3.5S13 5 14.5 8C13 11 10.7 12.5 8 12.5S3 11 1.5 8Z" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.2" fill="none"/>"#,
};

const EDITOR_H: f32 = 132.0;
const ROW_NUMBER: &str = "#";

fn sidebar(s: &State, k: &Kit) -> El {
    let mut sb = Sidebar::new().label("Tables");
    let mut at = 0;
    while at < s.tables.len() {
        let schema = s.tables[at].object.schema.as_deref().unwrap_or_default();
        let end = at
            + s.tables[at..]
                .iter()
                .take_while(|t| t.object.schema.as_deref().unwrap_or_default() == schema)
                .count();
        let rows = (at..end).map(|i| {
            let t = &s.tables[i];
            let mut r = SidebarRow::new(t.object.name.clone())
                .icon(if t.kind == ObjectKind::View { &VIEW } else { &TABLE })
                .height(28.0)
                .selected(s.selected == Some(i))
                .on_select(move |s: &mut State, _| s.open_table(i));
            if let Some(n) = t.estimated_rows {
                r = r.detail(compact(n));
            }
            r.build(k).key(format!("table/{schema}.{}", t.object.name))
        });
        sb = sb.section(SidebarSection::new(schema.to_owned()).count(end - at).rows(rows));
        at = end;
    }
    sb.build(k)
}

/// A row estimate short enough for a sidebar row: `2.5k`, `1.2M`.
fn compact(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

fn results(s: &State, k: &Kit) -> El {
    if s.grid.columns.is_empty() {
        let message = match (&s.conn, &s.grid.status) {
            (Conn::Connecting, _) => "Connecting…",
            (Conn::Failed(_), _) => "Not connected",
            (_, Status::Loading) => "Running…",
            (_, Status::Failed(_)) => "The query failed",
            (_, Status::Changed(..)) => "Done",
            _ if s.tables.is_empty() => "This database has no tables yet",
            _ => "Pick a table, or write a query and press ⌘↩",
        };
        let detail = match (&s.conn, &s.grid.status) {
            (Conn::Failed(err), _) | (_, Status::Failed(err)) => Some(err.clone()),
            (_, Status::Changed(..)) => Some(s.status_line()),
            _ => None,
        };
        let mut body = col()
            .items_center()
            .gap(6.0)
            .max_w(520.0)
            .child(text(message).font(k.ty.body_medium).color(k.c.text_muted));
        if let Some(detail) = detail {
            body = body.child(
                text(detail)
                    .font(k.ty.text_small)
                    .color(k.c.text_faint)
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
            .padding(24.0)
            .child(body);
    }
    let digits = s.grid.len().max(1).ilog10() as f32 + 1.0;
    let mut table = Table::new(
        |s: &State| &s.table,
        |s: &mut State| &mut s.table,
        |s: &State| s.grid.len(),
        |s: &State, i| Cow::Owned(s.grid.row_number(i).to_string()),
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
            .width(digits * 7.5 + 24.0)
            .align(Align::End)
            .resizable(false),
    );
    for c in &s.grid.columns {
        let column = TableColumn::new(c.id.clone(), c.name.clone())
            .width(c.width)
            .min(48.0)
            .sortable();
        table = table.column(if c.is_numeric() {
            column.align(Align::End)
        } else {
            column
        });
    }
    table
        .cell(|s: &State, i, id| {
            if id == ROW_NUMBER {
                return Cell::text((s.grid.row_number(i) + 1).to_string()).mono().muted();
            }
            let Some(c) = s.grid.column_index(id) else {
                return Cell::text("");
            };
            match s.grid.value(i, c) {
                None => Cell::text("NULL").muted(),
                Some(v) if s.grid.columns[c].is_numeric() => Cell::text(v).mono(),
                Some(v) => Cell::text(grid::display(v)),
            }
        })
        .on_sort(|s: &mut State, column, dir, _| s.sort(column, sort_dir(dir)))
        .build(s, k)
        .grow(1.0)
        .min_h(0.0)
}

fn rule(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
}

fn status_bar(s: &State, k: &Kit) -> El {
    let failed = matches!(s.grid.status, Status::Failed(_));
    let connection = match &s.conn {
        Conn::Connecting => "Connecting…".to_owned(),
        Conn::Ready(name) => name.clone(),
        Conn::Failed(_) => "Not connected".to_owned(),
    };
    row()
        .key("status")
        .w_full()
        .h(26.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            text(s.status_line())
                .font(k.ty.text_small)
                .color(if failed { k.c.danger.icon } else { k.c.text_muted })
                .truncate(),
        )
        .child(text(connection).font(k.ty.text_small).color(k.c.text_faint))
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = Kit::neutral(cx.system_dark());
    let editor = CodeEditor::new(&s.sql)
        .language("sql")
        .placeholder("SELECT …")
        .on_edit(|s: &mut State| &mut s.sql)
        .on_submit(|s: &mut State, _: &mut Tx| s.run())
        .build(&k)
        .key("sql")
        .w_full()
        .h(EDITOR_H);
    let main = col()
        .key("main")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(editor)
        .child(rule(k.c.border_weak))
        .child(results(s, &k))
        .child(rule(k.c.border_weak))
        .child(status_bar(s, &k));
    let title = s
        .selected
        .and_then(|i| s.tables.get(i))
        .map_or("Query", |t| t.object.name.as_str());
    let loading = s.grid.status == Status::Loading;
    let action = if loading {
        Button::new("Stop")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut State| s.cancel())
            .build(&k)
            .key("stop")
    } else {
        Button::new("Run")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .shortcut("⌘↩")
            .on_press(|s: &mut State| s.run())
            .build(&k)
            .key("run")
    };
    SplitView::new(main)
        .sidebar(&s.sidebar, |s: &mut State| &mut s.sidebar, sidebar(s, &k))
        .toolbar(Toolbar::new().title(title).trailing(action))
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .reduced_motion(cx.is_reduced_motion())
        .build(&k)
}

pub fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    if ev.is_command('r') {
        s.run();
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::compact;

    #[test]
    fn row_estimates_are_shortened() {
        assert_eq!(compact(480), "480");
        assert_eq!(compact(2_500), "2.5k");
        assert_eq!(compact(100_000), "100k");
        assert_eq!(compact(1_200_000), "1.2M");
    }
}
