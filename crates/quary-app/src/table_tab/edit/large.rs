//! The larger editor, for JSON and for text that is too long for a cell. It holds the same edit as the
//! editor in the cell and closes the same way: with its text staged, or without it.

use quary_core::query::Lookup;
use quary_core::selection::CellAt;
use quary_core::type_class::TypeClass;
use rune::{El, LiveRegion, TextEdit, Tx, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, Dialog};

use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::{Tab, TabAt};

use super::field::Field;
use super::view::{after_edits, leave};
use super::{PAGE_FAILED, ROW_GONE, RowMark, Then};

/// The key of its text field.
pub const LARGE: &str = "large-cell-input";
/// The most bytes of a value it opens: a longer one is slow to lay out.
pub(super) const MAX_BYTES: usize = 256 * 1024;
/// Why the larger editor does not open.
pub(super) const NONE: &str = "Only JSON and text have a larger editor";
const WIDTH: f32 = 720.0;
const HEIGHT: f32 = 480.0;

/// What became of the page under the larger editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Apart {
    /// It could not be read again.
    Failed,
    /// It is another one, or its row is no longer there: the text still belongs to that row.
    Gone,
}

impl Apart {
    fn says(self) -> &'static str {
        match self {
            Apart::Failed => PAGE_FAILED,
            Apart::Gone => ROW_GONE,
        }
    }
}

impl Field {
    /// Whether it holds work a page may not take away.
    pub(super) fn is_large_work(&self) -> bool {
        self.large && self.is_changed()
    }

    /// What the footer says: what became of the page, and why the text cannot be kept.
    pub(super) fn remark(&self) -> Option<String> {
        let page = self.apart.map(|apart| apart.says().to_owned());
        let said: Vec<String> = page.into_iter().chain(self.outcome(false).err()).collect();
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// Whether its column takes a text of any length, which the larger editor is for.
    pub(super) fn can_be_large(&self) -> bool {
        self.choices.is_none() && self.reference.is_none() && is_long(self.class)
    }
}

/// Whether values of `class` are read as a text of any length.
pub(super) fn is_long(class: TypeClass) -> bool {
    matches!(class, TypeClass::Text | TypeClass::Json)
}

impl TableTab {
    /// Whether the larger editor is open.
    pub fn is_editing_large(&self) -> bool {
        self.editing().is_some_and(|(_, field)| field.large)
    }

    /// Whether the active cell can be edited in the larger editor, as far as its column tells.
    pub(super) fn has_large_editor(&self) -> bool {
        let selection = self.ui.selection().and_then(|s| s.kept_within(self.grid.size()));
        let column = selection.and_then(|s| self.grid.shown_columns().get(s.active().column));
        column.is_some_and(|column| {
            let is_listed = self
                .column_info(&column.name)
                .is_some_and(|c| !c.enum_values.is_empty());
            let points = |structure| Lookup::target(structure, &column.name).is_some();
            is_long(column.class) && !is_listed && !self.structure.as_ref().is_some_and(points)
        })
    }

    /// Keeps a larger editor open that holds something typed, although its page is `apart` from it, and
    /// has that said aloud; `false` for any other editor.
    pub(super) fn stays_open(&mut self, apart: Apart) -> bool {
        let Some(field) = self.edits.field.as_mut().filter(|field| field.is_large_work()) else {
            return false;
        };
        let apart = if field.apart == Some(Apart::Gone) {
            Apart::Gone
        } else {
            apart
        };
        field.apart = Some(apart);
        self.tell(apart.says().to_owned());
        true
    }

    /// Moves the edit of the cell `at` to the larger editor with what is typed so far; `false` when
    /// that cell is not being edited or its column has none.
    pub(super) fn enlarge(&mut self, at: CellAt) -> bool {
        let is_open = self.editing().is_some_and(|(open, _)| open == at);
        let Some(field) = self
            .edits
            .field
            .as_mut()
            .filter(|field| is_open && field.can_be_large())
        else {
            return false;
        };
        if !field.large {
            field.text.finish_composition();
            field.large = true;
            self.edits.opened += 1;
            field.id = self.edits.opened;
        }
        true
    }
}

fn table_mut(s: &mut AppState, at: TabAt) -> Option<&mut TableTab> {
    s.tab_mut(at).and_then(Tab::as_table_mut)
}

/// Closes the editor with its text staged, or without it.
fn close(s: &mut AppState, at: TabAt, keep: bool, tx: &mut Tx) {
    let Some(table) = table_mut(s, at).filter(|table| table.is_editing_large()) else {
        return;
    };
    let finished = if keep {
        table.finish_edit(Then::Stay)
    } else {
        table.cancel_edit();
        Ok(true)
    };
    match table.ui.layout() {
        Some(layout) => leave(table, finished, &layout, tx),
        None => {
            if let Err(why) = finished {
                tx.announce(why, LiveRegion::Polite);
            }
        }
    }
    after_edits(s, tx);
}

/// The larger editor in `layer`, while it is open.
pub fn large(table: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let Some((cell, field)) = table.editing().filter(|(_, field)| field.large) else {
        return;
    };
    let is_json = field.class == TypeClass::Json;
    let is_refused = field.outcome(false).is_err();
    let editor = CodeEditor::new(&field.text)
        .language_opt(is_json.then(|| "json".to_owned()))
        .line_numbers(is_json)
        .wrap(true)
        .indent_with_tab(false)
        .auto_indent(is_json)
        .auto_close_pairs(false)
        .label(field.column.clone())
        .placeholder(field.word)
        .invalid(is_refused)
        .reveal_caret_on_focus(true)
        .on_edit_opt(move |s: &mut AppState| -> Option<&mut TextEdit> { table_mut(s, at)?.editor_mut() })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| close(s, at, true, tx))
        .build(&t.kit)
        .key(LARGE)
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    let title = match table.row_mark(cell.row) {
        _ if field.apart == Some(Apart::Gone) => field.column.clone(),
        Some(RowMark::New) => format!("{}, new row {}", field.column, table.new_row_number(cell.row)),
        _ => format!("{}, row {}", field.column, table.paging.offset() + cell.row as u64 + 1),
    };
    Dialog::new("large-cell", title)
        .open(true)
        .width(WIDTH)
        .height(HEIGHT)
        .click_outside(false)
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| close(s, at, false, tx))
        .child(editor)
        .footer(footer(field.remark(), at, t))
        .build(&t.kit, layer);
}

fn footer(why: Option<String>, at: TabAt, t: &Theme) -> El {
    let problem = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(t.space.xs)
        .center_y()
        .children(why.map(|why| {
            row()
                .min_w(0.0)
                .gap(t.space.xs)
                .center_y()
                .child(Icon::Warning.view(t))
                .child(
                    text(why)
                        .key("large-cell-problem")
                        .font(t.ty.secondary)
                        .color(t.kit.c.text_muted)
                        .wrap()
                        .min_w(0.0)
                        .shrink(),
                )
        }));
    let font = t.ty.secondary;
    let button = |label: &str, keys: &'static str, variant, key: &'static str, keep| {
        Button::new(label)
            .variant(variant)
            .shortcut(keys)
            .trailing_with(move |color| text(keys).font(font).color(color))
            .on_press(move |s: &mut AppState, tx: &mut Tx| close(s, at, keep, tx))
            .build(&t.kit)
            .key(key)
    };
    row()
        .w_full()
        .gap(t.space.md)
        .center_y()
        .child(problem)
        .child(button("Cancel", "⎋", ButtonVariant::Ghost, "large-cell/cancel", false))
        .child(button("Done", "⌘↩", ButtonVariant::Submit, "large-cell/done", true))
}
