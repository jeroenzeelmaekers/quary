//! The filter bar over the grid, and what stands for it in the bottom bar while it is closed.

use quary_core::query::{Combine, FilterColumn, FilterOp, Operands, QueryColumn};
use rune::{Anim, El, Key, KeyEvent, LiveRegion, Mods, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, CodeEditor, Combobox, ComboboxOption, ComboboxState, ControlSize, IconButton,
    IconButtonVariant, SegmentedControl, Select, SelectAppearance, SelectState, TextInput,
};

use crate::commands;
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::commands::REFRESH;
use crate::table_tab::view::command_button;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::{Tab, TabAt};

use super::commands::{APPLY, APPLY_ALL, AS_SQL, CLEAR, FILTER, HIDE};
use super::{BAR, FilterBar, FilterRow, Mode, SHOW, SQL};

const COLUMN: f32 = 180.0;
const OPERATOR: f32 = 116.0;
/// The least room for what a row compares with, which goes under the pickers when there is less.
const VALUE: f32 = 160.0;
/// The height the rows take before they scroll.
const ROWS: f32 = 212.0;
const SQL_HEIGHT: f32 = 64.0;

/// The id of the option that stands for every column; the others have their column's index.
const ANY: &str = "any";
const ANY_LABEL: &str = "Any column";

/// Said where an operator leaves out more than it seems to.
const SKIPS_NULL: &str = "Leaves out the rows without a value too";
const OWN_SQL: &str = "Your own SQL, run read-only. ↩ applies it, ⇧↩ starts a new line.";

fn bar_mut(s: &mut AppState, at: TabAt) -> Option<&mut FilterBar> {
    let table = s.tab_mut(at).and_then(Tab::as_table_mut)?;
    Some(&mut table.filter)
}

fn row_mut(s: &mut AppState, at: TabAt, id: u64) -> Option<&mut FilterRow> {
    bar_mut(s, at)?.row_mut(id)
}

fn columns_mut(s: &mut AppState, at: TabAt, id: u64) -> &mut ComboboxState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(Tab::as_table_mut)
        .and_then(|table| table.filter.row_mut(id))
        .map_or(&mut detached.combobox, |row| &mut row.columns)
}

fn ops_mut(s: &mut AppState, at: TabAt, id: u64) -> &mut SelectState {
    let AppState {
        workspaces, detached, ..
    } = s;
    workspaces
        .iter_mut()
        .find(|w| w.id == at.workspace)
        .and_then(|w| w.tab_mut(at.tab))
        .and_then(Tab::as_table_mut)
        .and_then(|table| table.filter.row_mut(id))
        .map_or(&mut detached.select, |row| &mut row.ops)
}

/// Esc and the keys of Apply All Filters, before the field that has the keyboard reads them. An
/// open picker and a character being composed keep theirs.
fn on_key(s: &mut AppState, at: TabAt, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let busy = bar_mut(s, at).is_none_or(|bar| bar.has_open_picker() || bar.is_composing());
    if busy {
        return false;
    }
    let applies = s
        .keymap
        .commands_for(|chord| chord.matches_tx(ev, tx))
        .any(|id| id == APPLY_ALL);
    if applies {
        commands::press(s, APPLY_ALL, tx)
    } else if ev.key == Key::Escape && ev.mods == Mods::NONE {
        commands::press(s, HIDE, tx)
    } else {
        false
    }
}

/// Which of a row's two values a field edits.
#[derive(Clone, Copy)]
enum Side {
    Value,
    Upper,
}

impl Side {
    fn of(self, row: &FilterRow) -> &TextEdit {
        match self {
            Side::Value => &row.value,
            Side::Upper => &row.upper,
        }
    }

    fn of_mut(self, row: &mut FilterRow) -> &mut TextEdit {
        match self {
            Side::Value => &mut row.value,
            Side::Upper => &mut row.upper,
        }
    }
}

fn field(at: TabAt, filter: &FilterRow, side: Side, label: String, placeholder: &str, t: &Theme) -> El {
    let id = filter.id;
    let key = match side {
        Side::Value => filter.value_key(),
        Side::Upper => format!("filter-{id}/upper"),
    };
    TextInput::new(side.of(filter))
        .label(label)
        .placeholder(placeholder)
        .width(None)
        .text_style(t.kit.ty.ui)
        .on_edit_opt(move |s: &mut AppState| row_mut(s, at, id).map(|row| side.of_mut(row)))
        .on_change(move |s: &mut AppState, _: &mut Tx| {
            if let Some(row) = row_mut(s, at, id) {
                row.given = true;
            }
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(row) = row_mut(s, at, id) {
                row.enter();
            }
            commands::press(s, APPLY, tx);
        })
        .build(&t.kit)
        .key(key)
        .grow(1.0)
        .min_w(0.0)
}

fn fields(at: TabAt, filter: &FilterRow, name: &str, t: &Theme) -> El {
    let least = match filter.op.operands() {
        Operands::None => 0.0,
        _ => VALUE,
    };
    let whole = row().gap(t.space.sm).center_y().grow(1.0).min_w(least);
    let value = |label: String, placeholder: &str| field(at, filter, Side::Value, label, placeholder, t);
    match filter.op.operands() {
        Operands::None => whole,
        Operands::One if filter.column == FilterColumn::Any => {
            whole.child(value(format!("Value of {name}"), "Text in any column"))
        }
        Operands::One => whole.child(value(format!("Value of {name}"), "Value")),
        Operands::Many => whole.child(value(format!("Values of {name}"), "one, two, 'three, four'")),
        Operands::Range => {
            let highest = format!("Highest value of {name}");
            whole
                .child(value(format!("Lowest value of {name}"), "From"))
                .child(field(at, filter, Side::Upper, highest, "To", t))
        }
    }
}

fn column_picker(
    tt: &TableTab,
    at: TabAt,
    filter: &FilterRow,
    name: &str,
    options: &[ComboboxOption],
    t: &Theme,
    layer: &mut Vec<El>,
) -> El {
    let id = filter.id;
    let (current, shown) = match &filter.column {
        FilterColumn::Any => (Some(ANY.to_owned()), ANY_LABEL),
        FilterColumn::Named(column) => {
            let index = tt.query.columns.iter().position(|c| c.name == *column);
            (index.map(|index| index.to_string()), column.as_str())
        }
    };
    Combobox::new(
        filter.column_key(),
        &filter.columns,
        options,
        move |s: &mut AppState| columns_mut(s, at, id),
    )
    .label(format!("Column of {name}"))
    .current(current.as_deref())
    .placeholder(shown)
    .search_placeholder("Find a column")
    .empty_message("No column is called that")
    .width(COLUMN)
    .on_choose(move |s: &mut AppState, chosen: &str, _: &mut Tx| {
        if let Some(table) = s.tab_mut(at).and_then(Tab::as_table_mut) {
            table.choose_filter_column(id, chosen.parse().ok());
        }
    })
    .build(&t.kit, layer)
}

fn operator_picker(tt: &TableTab, at: TabAt, filter: &FilterRow, name: &str, t: &Theme, layer: &mut Vec<El>) -> El {
    let id = filter.id;
    let ops = filter.operators(&tt.query.columns, tt.dialect);
    let labels: Vec<&str> = ops.iter().map(|op| op.label()).collect();
    let mut picker = Select::new(format!("filter-{id}/operator"), &labels)
        .current(Some(filter.op.label()))
        .label(format!("Operator of {name}"))
        .appearance(SelectAppearance::Field)
        .width(OPERATOR)
        .open_state(&filter.ops, move |s: &mut AppState| ops_mut(s, at, id))
        .on_choose(move |s: &mut AppState, chosen: &str, _: &mut Tx| {
            let op = ops.iter().copied().find(|op| op.label() == chosen);
            if let (Some(op), Some(row)) = (op, row_mut(s, at, id)) {
                row.op = op;
            }
        });
    if matches!(filter.op, FilterOp::NotEqual | FilterOp::NotIn | FilterOp::NotLike) {
        picker = picker.help(SKIPS_NULL);
    }
    picker.build(&t.kit, layer)
}

/// A button that adds or takes away a row, and moves the keyboard to what `change` says.
fn row_button(
    at: TabAt,
    icon: Icon,
    label: String,
    change: impl Fn(&mut FilterBar) -> String + 'static,
    t: &Theme,
) -> El {
    IconButton::new(icon.svg())
        .variant(IconButtonVariant::GhostMuted)
        .label(label)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(key) = bar_mut(s, at).map(&change) {
                tx.focus_when_shown(key, true);
            }
        })
        .build(&t.kit)
}

fn options(columns: &[QueryColumn]) -> Vec<ComboboxOption> {
    let named = columns
        .iter()
        .enumerate()
        .map(|(index, column)| ComboboxOption::new(index.to_string(), column.name.as_str()).detail(column.ty.as_str()));
    std::iter::once(ComboboxOption::new(ANY, ANY_LABEL))
        .chain(named)
        .collect()
}

fn rows(tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let options = options(&tt.query.columns);
    let mut rows = col()
        .key("filter-rows")
        .w_full()
        .gap(t.space.sm)
        .max_h(ROWS)
        .scroll(ScrollSpec { stick_bottom: false });
    for (index, filter) in tt.filter.rows.iter().enumerate() {
        let (id, name) = (filter.id, format!("filter {}", index + 1));
        let used = Checkbox::new(filter.enabled)
            .label(format!("Use {name}"))
            .hide_label()
            .on_toggle(move |s: &mut AppState| {
                if let Some(row) = row_mut(s, at, id) {
                    row.enabled = !row.enabled;
                }
            })
            .build(&t.kit)
            .key(format!("filter-{id}/use"));
        let remove = row_button(at, Icon::Remove, format!("Remove {name}"), move |bar| bar.remove(id), t);
        let after = format!("Add a filter after {name}");
        let add = row_button(at, Icon::Add, after, move |bar| bar.add(Some(id)), t);
        rows = rows.child(
            row()
                .key(format!("filter-{id}"))
                .w_full()
                .gap(t.space.sm)
                .center_y()
                .flex_wrap()
                .child(used)
                .child(column_picker(tt, at, filter, &name, &options, t, layer))
                .child(operator_picker(tt, at, filter, &name, t, layer))
                .child(fields(at, filter, &name, t))
                .child(remove.key(format!("filter-{id}/remove")))
                .child(add.key(format!("filter-{id}/add"))),
        );
    }
    rows
}

fn sql(tt: &TableTab, at: TabAt, t: &Theme) -> El {
    let editor = CodeEditor::new(&tt.filter.sql)
        .language("sql")
        .label("WHERE condition")
        .placeholder("total > 100 AND status <> 'returned'")
        .height(SQL_HEIGHT)
        .line_numbers(false)
        .wrap(true)
        .indent_with_tab(false)
        .invalid(tt.filter_error().is_some())
        .on_edit_opt(move |s: &mut AppState| bar_mut(s, at).map(|bar| &mut bar.sql))
        .on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            let composing = bar_mut(s, at).is_some_and(|bar| bar.is_composing());
            ev.key == Key::Enter && ev.mods == Mods::NONE && !composing && commands::press(s, APPLY, tx)
        })
        .build(&t.kit)
        .key(SQL)
        .w_full()
        .h(SQL_HEIGHT);
    let word = text("WHERE").font(t.ty.mono).color(t.kit.c.text_muted).a11y_hidden();
    let whole = row()
        .w_full()
        .gap(t.space.md)
        .child(word)
        .child(col().grow(1.0).min_w(0.0).child(editor));
    col().w_full().gap(t.space.xs).child(whole).child(
        text(OWN_SQL)
            .key("filter-own-sql")
            .font(t.ty.secondary)
            .color(t.faint_text),
    )
}

/// What Apply does, for its tooltip.
fn applying(is_sql: bool, every: &str) -> String {
    if is_sql {
        "Show the rows this condition holds for (↩)".to_owned()
    } else if every.is_empty() {
        "Show the rows the ticked filters let through (↩)".to_owned()
    } else {
        format!("Show the rows the ticked filters let through (↩), or tick them all first ({every})")
    }
}

fn footer(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme) -> El {
    let is_sql = tt.filter.mode == Mode::Sql;
    let forms = SegmentedControl::new(&["Filters", "SQL"], Some(usize::from(is_sql)))
        .label("How to filter")
        .fit()
        .on_pick(move |s: &mut AppState, picked: usize, tx: &mut Tx| {
            let shown = bar_mut(s, at).map(|bar| bar.mode == Mode::Sql);
            if shown.is_some_and(|sql| sql != (picked == 1)) {
                commands::press(s, AS_SQL, tx);
            }
        })
        .build(&t.kit)
        .key("filter-form");
    let combine = (!is_sql && tt.filter.rows.len() > 1).then(|| {
        SegmentedControl::new(&["AND", "OR"], Some(usize::from(tt.filter.combine == Combine::Or)))
            .label("How to join the filters")
            .help(0, "Rows that match all the filters")
            .help(1, "Rows that match any of the filters")
            .fit()
            .on_pick(move |s: &mut AppState, picked: usize, _: &mut Tx| {
                if let Some(bar) = bar_mut(s, at) {
                    bar.combine = if picked == 1 { Combine::Or } else { Combine::And };
                }
            })
            .build(&t.kit)
            .key("filter-combine")
    });
    let apply = Button::new("Apply")
        .variant(if tt.filter_is_changed() {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Small)
        .disabled(!commands::is_enabled(s, APPLY))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, APPLY, tx);
        })
        .build(&t.kit)
        .key(APPLY)
        .help(applying(is_sql, &commands::shortcut(s, APPLY_ALL)));
    let waiting = tt.filter.waiting().map(|number| {
        text(format!("Filter {number} needs a value"))
            .key("filter-waiting")
            .font(t.ty.secondary)
            .color(t.kit.c.text_muted)
            .truncate()
            .min_w(0.0)
            .shrink()
    });
    row()
        .key("filter-footer")
        .w_full()
        .gap(t.space.md)
        .center_y()
        .child(forms)
        .children(combine)
        .children(waiting)
        .child(el().grow(1.0))
        .child(command_button(s, HIDE, "Hide", t).help("Hide the bar and keep the filters (Esc)"))
        .child(command_button(s, CLEAR, "Clear", t).help("Show all rows again"))
        .child(apply)
}

/// The bar, for a table tab whose bar is open.
pub fn bar(s: &AppState, tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) -> El {
    let form = match tt.filter.mode {
        Mode::Rows => rows(tt, at, t, layer),
        Mode::Sql => sql(tt, at, t),
    };
    col()
        .key(BAR)
        .role("group")
        .label("Filter")
        .w_full()
        .px(t.space.lg)
        .py(t.space.md)
        .gap(t.space.md)
        .fill(t.kit.c.bg_base)
        .child_exit_motion(Anim::INSTANT)
        .child(form)
        .child(footer(s, tt, at, t))
        .chain_on_key_preview(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| on_key(s, at, ev, tx))
}

/// What the server said of the filter, or why one was not added, under the bar, while the rows of before
/// stay on screen.
pub fn problem(tt: &TableTab, t: &Theme) -> Option<El> {
    let refused = tt.filter.refused.as_deref().filter(|_| tt.filter.open);
    let error = refused.or_else(|| tt.filter_error())?;
    let retry = refused.is_none().then(|| {
        Button::new("Retry")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                commands::press(s, REFRESH, tx);
            })
            .build(&t.kit)
            .key("filter-retry")
    });
    let message = text(error.to_owned())
        .key("filter-error-text")
        .font(t.ty.secondary)
        .color(t.change.deleted.text)
        .wrap()
        .selectable(true)
        .live_region(LiveRegion::Polite)
        .grow(1.0)
        .shrink();
    let strip = row()
        .key("filter-error")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .gap(t.space.md)
        .center_y()
        .fill(t.change.deleted.fill)
        .child(Icon::Error.view(t))
        .child(message)
        .children(retry);
    Some(strip)
}

/// Says in the bottom bar that the rows are filtered while the bar is closed.
pub fn indicator(s: &AppState, tt: &TableTab, t: &Theme) -> Option<El> {
    if tt.filter.open || !tt.is_filtered() {
        return None;
    }
    let label = match (tt.query.raw_where.is_some(), tt.active_filters()) {
        (true, _) => "Filtered with SQL".to_owned(),
        (false, 1) => "1 active filter".to_owned(),
        (false, n) => format!("{n} active filters"),
    };
    let open = Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, FILTER, tx);
        })
        .build(&t.kit)
        .key(SHOW)
        .help("Show the filters");
    let whole = row()
        .key("active-filters")
        .gap(t.space.xs)
        .center_y()
        .child(open)
        .child(command_button(s, CLEAR, "Clear", t).help("Show all rows again"));
    Some(whole)
}
