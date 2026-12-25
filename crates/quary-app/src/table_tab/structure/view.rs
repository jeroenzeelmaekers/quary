//! Draws the structure side: one page that scrolls through a header, a grid for each section and
//! a view's definition, and its bottom bar.

use std::borrow::Cow;

use quary_core::grid::thousands;
use quary_core::object::ObjectKind;
use quary_core::prefs::Density;
use quary_core::schema::TableStructure;
use rune::{El, GrowthSpec, KeyEvent, ScrollSpec, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Cell, ScrollBar, SegmentedControl, Spinner, Table, TableColumn, TableState, TableStyle,
};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::{Tab, TabAt};

use super::super::TableTab;
use super::super::view::{command_button, icon_button, message};
use super::scroll::{self, Rows};
use super::sections::{self, Section, Tone};
use super::{COPY_CREATE, Definition, Details, EDIT_DEFINITION, EDIT_TRIGGER, REFRESH, SHOW, SHOW_DATA};

/// The most rows a section shows before its grid scrolls by itself.
const MAX_ROWS: usize = 60;
/// Sets the height of the Data and Structure switch; its halves are as wide as their text needs.
const ANY_WIDTH: f32 = 1.0;

fn details(s: &AppState, at: TabAt) -> Option<&Details> {
    s.tab(at)?.as_table()?.pane.details.as_ref()
}

fn structure(s: &AppState, at: TabAt) -> Option<&TableStructure> {
    details(s, at).map(|details| &details.structure)
}

fn grid_state(s: &AppState, at: TabAt, section: Section) -> &TableState {
    s.tab(at)
        .and_then(Tab::as_table)
        .map_or(&s.detached.table, |t| t.pane.grid(section))
}

fn grid_state_mut(s: &mut AppState, at: TabAt, section: Section) -> &mut TableState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(Tab::as_table_mut)
        .map_or(&mut detached.table, |t| t.pane.grid_mut(section))
}

/// The switch between a table tab's two sides, at the left of either one's bottom bar.
pub fn switch(s: &AppState, tt: &TableTab, t: &Theme) -> El {
    let mut control = SegmentedControl::new(&["Data", "Structure"], Some(usize::from(tt.shows_structure())))
        .label("Side")
        .segment_size(ANY_WIDTH, t.size.grid_compact)
        .fit()
        .on_pick(|s: &mut AppState, side, tx: &mut Tx| {
            commands::press(s, if side == 0 { SHOW_DATA } else { SHOW }, tx);
        });
    for (side, id) in [SHOW_DATA, SHOW].into_iter().enumerate() {
        let keys = commands::shortcut(s, id);
        if !keys.is_empty() {
            control = control.shortcut(side, keys);
        }
    }
    control.build(&t.kit).key("side")
}

/// The bottom bar while the structure is shown.
pub fn bar(s: &AppState, tt: &TableTab, t: &Theme) -> El {
    let state = if tt.pane.is_loading() && tt.pane.details.is_some() {
        "Loading…"
    } else {
        ""
    };
    row()
        .key("status")
        .w_full()
        .h(t.size.status_bar + t.space.xs)
        .px(t.space.lg)
        .gap(t.space.lg)
        .center_y()
        .justify_between()
        .child(
            row().gap(t.space.md).center_y().child(switch(s, tt, t)).child(
                text(state)
                    .key("structure-state")
                    .font(t.ty.secondary)
                    .color(t.faint_text),
            ),
        )
        .child(icon_button(s, REFRESH, Icon::Refresh.svg(), "Refresh", t))
}

/// The structure side of the table tab `tt`, which `at` finds again from a handler.
pub fn view(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    let error = tt.pane.phase.error();
    let Some(details) = &tt.pane.details else {
        if let Some(error) = error {
            return message(
                "structure-error",
                "The structure could not be read",
                Some(error.to_owned()),
                Some(retry(t)),
                t,
            );
        }
        let spinner = Spinner::new().size(t.size.icon).build(&t.kit);
        return message("structure-loading", "Loading the structure…", None, Some(spinner), t);
    };
    let mut page = col()
        .key(scroll::CONTENT)
        .w_full()
        .padding(t.space.xl)
        .gap(t.space.xl)
        .child(header(s, tt, details, t));
    for section in sections::shown(&details.structure, tt.kind) {
        page = page.child(section_view(s, tt, &details.structure, section, at, t));
    }
    if let Some(definition) = definition(&details.definition, at, t) {
        page = page.child(definition);
    }
    let page = col()
        .key(scroll::PAGE)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .on_layout_tx(move |s: &mut AppState, [.., height]: [f32; 4], tx: &mut Tx| {
            if let Some(table) = s.tab_mut(at).and_then(Tab::as_table_mut) {
                table.pane.height = height;
            }
            tx.live_only();
        })
        .child(page)
        .scroll_bar(&t.kit);
    let mut side = col().key("structure-side").w_full().grow(1.0).min_h(0.0);
    if let Some(error) = error {
        side = side.child(stale(error, t));
    }
    side.child(page)
}

fn retry(t: &Theme) -> El {
    Button::new("Retry")
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, REFRESH, tx);
        })
        .build(&t.kit)
        .key("structure-retry")
}

/// Says over a structure read before that reading it again failed with `error`.
fn stale(error: &str, t: &Theme) -> El {
    row()
        .key("structure-stale")
        .w_full()
        .px(t.space.xl)
        .py(t.space.sm)
        .gap(t.space.lg)
        .center_y()
        .justify_between()
        .child(
            text(format!("The structure could not be read again: {error}"))
                .grow(1.0)
                .min_w(0.0)
                .font(t.ty.body)
                .color(t.kit.c.warning.icon)
                .wrap()
                .selectable(true),
        )
        .child(retry(t))
}

fn header(s: &AppState, tt: &TableTab, details: &Details, t: &Theme) -> El {
    let name = match &tt.object.schema {
        Some(schema) => format!("{schema}.{}", tt.object.name),
        None => tt.object.name.clone(),
    };
    let mut about = col().grow(1.0).min_w(0.0).gap(t.space.xs).child(
        row()
            .gap(t.space.sm)
            .center_y()
            .child(Icon::of_kind(tt.kind).view(t))
            .child(
                text(name)
                    .key("structure-name")
                    .font(t.ty.title)
                    .color(t.kit.c.text_base)
                    .truncate(),
            ),
    );
    if let Some(comment) = &details.structure.comment {
        about = about.child(
            text(comment.clone())
                .key("structure-comment")
                .font(t.ty.body)
                .color(t.kit.c.text_muted)
                .wrap()
                .selectable(true),
        );
    }
    about = about.child(
        text(facts(&details.structure, tt.kind))
            .key("structure-facts")
            .font(t.ty.secondary)
            .color(t.faint_text),
    );
    let copy = command_button(s, COPY_CREATE, "Copy CREATE Statement", t);
    let copy = match tt.create_blocked() {
        Some(reason) => copy.description(reason.clone()).help(reason),
        None => copy,
    };
    let edit = tt
        .kind
        .has_definition()
        .then(|| command_button(s, EDIT_DEFINITION, "Edit Definition", t));
    row()
        .key("structure-header")
        .w_full()
        .gap(t.space.lg)
        .justify_between()
        .child(about)
        .children(edit)
        .child(copy)
}

/// The kind of `structure`, how many rows it holds, its size and its number of columns.
pub(super) fn facts(structure: &TableStructure, kind: ObjectKind) -> String {
    let mut facts = vec![
        match kind {
            ObjectKind::View => "View",
            ObjectKind::MaterializedView => "Materialized view",
            ObjectKind::PartitionedTable => "Partitioned table",
            ObjectKind::ForeignTable => "Foreign table",
            _ => "Table",
        }
        .to_owned(),
    ];
    if let Some(rows) = structure.estimated_rows {
        facts.push(format!("~{}", counted(rows, "row")));
    }
    if let Some(size) = structure.size_bytes.filter(|_| kind != ObjectKind::View) {
        facts.push(bytes(size));
    }
    facts.push(counted(structure.columns.len() as u64, "column"));
    facts.join(" · ")
}

fn counted(n: u64, what: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{} {what}{plural}", thousands(n))
}

/// `n` bytes in the largest unit that keeps it at 1 or more: `"4.2 MB"`.
pub(super) fn bytes(n: u64) -> String {
    const STEP: f64 = 1024.0;
    let mut size = n as f64;
    let mut unit = "bytes";
    for larger in ["kB", "MB", "GB", "TB"] {
        if size < STEP {
            break;
        }
        size /= STEP;
        unit = larger;
    }
    if unit != "bytes" && size < 10.0 {
        format!("{size:.1} {unit}")
    } else {
        format!("{size:.0} {unit}")
    }
}

fn title(words: &'static str, count: Option<usize>, t: &Theme) -> El {
    let mut title = row().gap(t.space.sm).center_y().child(
        text(words)
            .role("heading")
            .level(2)
            .font(t.ty.title)
            .color(t.kit.c.text_base),
    );
    if let Some(count) = count.filter(|&n| n > 0) {
        title = title.child(text(thousands(count as u64)).font(t.ty.secondary).color(t.faint_text));
    }
    title
}

fn quiet(words: impl Into<String>, t: &Theme) -> El {
    text(words.into())
        .font(t.ty.secondary)
        .color(t.faint_text)
        .wrap()
        .selectable(true)
}

fn section_view(s: &AppState, tt: &TableTab, structure: &TableStructure, section: Section, at: TabAt, t: &Theme) -> El {
    let count = section.len(structure);
    let mut body = col()
        .key(format!("section/{}", section.key()))
        .w_full()
        .gap(t.space.sm)
        .child(title(section.title(), Some(count), t));
    if count == 0 {
        return body.child(quiet(section.empty(tt.kind), t));
    }
    if let Some(note) = section.note(structure, tt.kind) {
        body = body.child(quiet(note, t));
    }
    body.child(grid(s, section, count, at, t))
}

/// The grid of `section`, as tall as its rows, so that the page scrolls rather than the grid.
fn grid(s: &AppState, section: Section, count: usize, at: TabAt, t: &Theme) -> El {
    let style = TableStyle {
        row_height: t.row_height(Density::Compact),
        header_height: t.row_height(Density::Regular),
        ..TableStyle::from_kit(&t.kit)
    };
    let height = style.header_height + style.row_height * count.min(MAX_ROWS) as f32;
    let rows = Rows {
        header: style.header_height,
        row: style.row_height,
    };
    let types = t.types;
    let warning = t.kit.c.warning.icon;
    let mut table = Table::new(
        move |s: &AppState| grid_state(s, at, section),
        move |s: &mut AppState| grid_state_mut(s, at, section),
        move |s: &AppState| structure(s, at).map_or(0, |structure| section.len(structure)),
        move |s: &AppState, i| {
            Cow::Owned(structure(s, at).map_or_else(|| i.to_string(), |structure| section.row_id(structure, i)))
        },
    )
    .name(section.title())
    .style(style)
    .scroll_wide(true)
    .scroll_bar(true)
    .selectable_cells(true)
    .zebra(true)
    .on_select(move |s: &mut AppState, id: &str, tx: &mut Tx| {
        if let Some(index) = structure(s, at).and_then(|structure| section.position(structure, id)) {
            scroll::show(section.key(), index, rows, tx);
        }
    });
    if section == Section::Triggers {
        table = table.on_open(|s: &mut AppState, _: &str, tx: &mut Tx| {
            commands::press(s, EDIT_TRIGGER, tx);
        });
    }
    for column in section.columns() {
        table = table.column(
            TableColumn::new(column.id, column.title)
                .flex(column.flex)
                .min(column.min),
        );
    }
    table
        .cell(move |s: &AppState, i, id| {
            let Some(structure) = structure(s, at) else {
                return Cell::text("");
            };
            let sections::Text { text, tone } = section.cell(structure, i, id);
            let cell = Cell::text(text);
            match tone {
                Tone::Plain => cell,
                Tone::Muted => cell.muted(),
                Tone::Code => cell.mono(),
                Tone::Type(class) => cell.color(types.of(class)),
                Tone::Warning => cell.color(warning),
            }
        })
        .build(s, &t.kit)
        .chain_on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            page_key(s, at, section, rows, ev, tx)
        })
        .h(height)
}

/// Moves the cursor of `section` by what the page shows on Page Up and Page Down.
fn page_key(s: &mut AppState, at: TabAt, section: Section, rows: Rows, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(table) = s.tab(at).and_then(Tab::as_table) else {
        return false;
    };
    let Some(structure) = table.pane.details.as_ref().map(|details| &details.structure) else {
        return false;
    };
    let from = table
        .pane
        .grid(section)
        .cursor()
        .and_then(|id| section.position(structure, id));
    let step = rows.per_page(table.pane.height);
    let Some(to) = scroll::page_target(ev, from, section.len(structure), step) else {
        return false;
    };
    let id = section.row_id(structure, to);
    grid_state_mut(s, at, section).reveal(id, tx);
    scroll::show(section.key(), to, rows, tx);
    true
}

/// A view's definition, its lines built only as they scroll into view.
fn definition(definition: &Definition, at: TabAt, t: &Theme) -> Option<El> {
    let body = match definition {
        Definition::Absent => return None,
        Definition::Loading => quiet("Loading…", t),
        Definition::Failed(error) => quiet(format!("The definition could not be read: {error}"), t),
        Definition::Text { lines, .. } => {
            let (font, color) = (t.ty.mono, t.kit.c.text_base);
            col()
                .key("definition-lines")
                .w_full()
                .growth(GrowthSpec::default())
                .selection_group(true)
                .virtual_rows(
                    lines.len(),
                    t.size.grid_compact,
                    |_: &AppState, i| Cow::Owned(format!("line-{}", i + 1)),
                    move |s: &AppState, i| {
                        let line = match details(s, at).map(|details| &details.definition) {
                            Some(Definition::Text { lines, .. }) => lines.get(i).map_or("", String::as_str),
                            _ => "",
                        };
                        let line = if line.is_empty() { " " } else { line };
                        text(line.to_owned())
                            .w_full()
                            .font(font)
                            .color(color)
                            .wrap()
                            .selectable(true)
                    },
                )
        }
    };
    Some(
        col()
            .key("section/definition")
            .w_full()
            .gap(t.space.sm)
            .child(title("Definition", None, t))
            .child(body),
    )
}
