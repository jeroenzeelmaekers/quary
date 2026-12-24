//! The result tabs under the editor, one per result set and one for the run's messages, and the
//! grid of the result set on screen.

use std::borrow::Cow;

use quary_core::grid;
use quary_core::script::OnError;
use rune::{Align, Cx, El, Tx, row};
use rune_kit::shell::{TabItem, TabOrientation, TabOverflow, TabStrip};
use rune_kit::{Cell, Checkbox, IconButton, IconButtonVariant, Table, TableColumn, TableState};

use crate::commands;
use crate::grid::{Layout, decorate, finish, header_menu, number_cell};
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::TabAt;

use super::commands::{CONTINUE_ON_ERROR, PIN_RESULT};
use super::{QueryTab, Shown, sort_dir};

const STRIP: &str = "result-tabs";
const MESSAGES: &str = "messages";
const ROW_NUMBER: &str = "#";
const OVERFLOW: TabOverflow = TabOverflow::ShrinkThenScroll {
    min_width: 96.0,
    max_width: 176.0,
    pinned_width: 36.0,
    fade_width: 24.0,
};

fn tab_key(shown: Shown) -> Option<String> {
    match shown {
        Shown::Nothing => None,
        Shown::Result(id) => Some(format!("result-{id}")),
        Shown::Messages => Some(MESSAGES.to_owned()),
    }
}

fn parse_key(key: &str) -> Option<Shown> {
    if key == MESSAGES {
        return Some(Shown::Messages);
    }
    key.strip_prefix("result-")?.parse().ok().map(Shown::Result)
}

/// The tabs of the result sets and of the messages, with the pin and the run's choice on error.
pub fn strip(q: &QueryTab, at: TabAt, cx: &mut Cx<AppState>, t: &Theme) -> El {
    let k = &t.kit;
    let keys: Vec<String> = q.output.sets.iter().map(|set| format!("result-{}", set.id)).collect();
    let mut items: Vec<TabItem<'_, AppState>> = q
        .output
        .sets
        .iter()
        .zip(&keys)
        .map(|(set, key)| {
            let icon = if set.pinned { Icon::Pin } else { Icon::Table };
            TabItem::new(key.as_str(), set.title.as_str())
                .icon(icon.svg())
                .closable(false)
        })
        .collect();
    if q.output.has_messages() {
        let icon = if q.output.has_failure() {
            Icon::Error
        } else {
            Icon::Console
        };
        items.push(TabItem::new(MESSAGES, "Messages").icon(icon.svg()).closable(false));
    }
    let active = tab_key(q.output.shown());
    let tabs = TabStrip::new(STRIP, TabOrientation::Horizontal)
        .tabs(items)
        .active(active.as_deref())
        .viewport_width(cx.layout_size(STRIP).map(|size| size[0]))
        .overflow(OVERFLOW)
        .fill(k.c.bg_base)
        .label("Results")
        .on_select(move |s: &mut AppState, key: &str, _: &mut Tx| {
            if let (Some(q), Some(shown)) = (s.query_mut(at), parse_key(key)) {
                q.output.show(shown);
            }
        })
        .build(k);
    let pinned = q.output.shown_set().is_some_and(|set| set.pinned);
    let pin = IconButton::new(Icon::Pin.svg())
        .variant(if pinned {
            IconButtonVariant::Ghost
        } else {
            IconButtonVariant::GhostMuted
        })
        .label(if pinned { "Unpin Result" } else { "Pin Result" })
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, PIN_RESULT, tx);
        })
        .build(k)
        .key("pin-result");
    let keep_going = Checkbox::new(q.on_error == OnError::Continue)
        .label("Continue on error")
        .on_toggle_tx(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, CONTINUE_ON_ERROR, tx);
        })
        .build(k)
        .key(CONTINUE_ON_ERROR);
    row()
        .key("result-bar")
        .w_full()
        .px(t.space.sm)
        .py(t.space.xs)
        .gap(t.space.md)
        .center_y()
        .fill(k.c.bg_base)
        .child(row().grow(1.0).min_w(0.0).child(tabs))
        .children(q.output.shown_set().map(|_| pin))
        .child(keep_going)
}

fn table(s: &AppState, at: TabAt) -> &TableState {
    s.query(at)
        .and_then(|q| q.output.shown_set())
        .map_or(&s.detached.table, |set| &set.table)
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
        .and_then(|q| q.output.shown_set_mut())
        .map_or(&mut detached.table, |set| &mut set.table)
}

/// The grid of the result set on screen.
pub fn grid(s: &AppState, q: &QueryTab, at: TabAt, t: &Theme) -> Option<El> {
    let set = q.output.shown_set()?;
    let null = t.types.null;
    let layout = Layout::new(&set.table_key(), &set.grid, &set.table, set.grid.len() as u64, t);
    let mut table = Table::new(
        move |s: &AppState| table(s, at),
        move |s: &mut AppState| table_mut(s, at),
        move |s: &AppState| s.query(at).and_then(QueryTab::grid).map_or(0, |g| g.len()),
        move |s: &AppState, i| match s.query(at).and_then(QueryTab::grid) {
            Some(g) => Cow::Owned(g.row_number(i).to_string()),
            None => Cow::Owned(i.to_string()),
        },
    )
    .name(set.title.clone())
    .scroll_wide(true)
    .virtual_columns(true)
    .frozen_columns(1)
    .scroll_bar(true)
    .zebra(true)
    .column(
        TableColumn::new(ROW_NUMBER, ROW_NUMBER)
            .label("Row")
            .width(layout.numbers())
            .align(Align::End)
            .resizable(false),
    );
    for c in &set.grid.columns {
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
    let table = table
        .cell(move |s: &AppState, i, id| {
            let Some(g) = s.query(at).and_then(QueryTab::grid) else {
                return Cell::text("");
            };
            if id == ROW_NUMBER {
                return number_cell(s, at, i, u64::from(g.row_number(i)) + 1);
            }
            let Some(c) = g.column_index(id) else {
                return Cell::text("");
            };
            match g.value(i, c) {
                None => Cell::text("NULL").color(null),
                Some(v) if g.columns[c].is_numeric() => Cell::text(v).mono(),
                Some(v) => Cell::text(grid::display(v)),
            }
        })
        .on_sort(move |s: &mut AppState, column, dir, _| {
            if let Some(q) = s.query_mut(at) {
                q.sort(column, sort_dir(dir));
            }
        })
        .row(decorate(at, &layout, t))
        .on_header_secondary_press(header_menu(at))
        .build(s, &t.kit)
        .grow(1.0)
        .min_h(0.0);
    Some(finish(table, s, at, &layout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;
    use quary_core::driver::Event;
    use quary_core::grid::Column;
    use quary_core::split::{Flavor, RunScope};
    use quary_core::type_class::TypeClass;
    use rune_kit::SortDir;

    use crate::session::RunUpdate;

    fn two_tabs() -> (AppState, TabAt, TabAt) {
        let mut s = AppState::new(None);
        let workspace = s.open(Source::demo());
        let w = s.workspace_mut(workspace).expect("the workspace was just opened");
        let first = w.active_tab.expect("a workspace opens with a tab");
        let second = w.open_query_tab();
        let at = |tab| TabAt { workspace, tab };
        (s, at(first), at(second))
    }

    fn with_result(s: &mut AppState, at: TabAt) {
        let q = s.query_mut(at).expect("the tab is a query tab");
        q.sql = rune::TextEdit::new("SELECT 1");
        let job = q
            .start(at.tab, RunScope::All, Flavor::Postgres)
            .expect("there is SQL to run");
        let columns = vec![Column::new(0, "a", "text", TypeClass::Text)];
        q.apply(job.job, RunUpdate::Event(Event::Begin(columns)));
    }

    #[test]
    fn the_table_lens_reaches_the_result_set_on_screen_in_its_own_tab() {
        let (mut s, first, second) = two_tabs();
        with_result(&mut s, second);
        table_mut(&mut s, second).set_sort("c0", SortDir::Descending);
        assert_eq!(table(&s, second).sort(), Some(("c0", SortDir::Descending)));
        assert_eq!(table(&s, first).sort(), None);
    }

    #[test]
    fn the_table_lens_of_a_closed_tab_touches_no_open_one() {
        let (mut s, first, second) = two_tabs();
        with_result(&mut s, first);
        if let Some(w) = s.workspace_mut(second.workspace) {
            w.tabs.retain(|t| t.id == first.tab);
        }
        table_mut(&mut s, second).set_sort("c0", SortDir::Descending);
        assert_eq!(table(&s, first).sort(), None);
        assert!(s.query(second).is_none());
    }

    #[test]
    fn a_result_tab_key_names_what_it_shows() {
        for shown in [Shown::Result(7), Shown::Messages] {
            let key = tab_key(shown).expect("it has a tab");
            assert_eq!(parse_key(&key), Some(shown));
        }
        assert_eq!(tab_key(Shown::Nothing), None);
        assert_eq!(parse_key("result-x"), None);
    }
}
