//! The panel as drawn: what it shows, the search field, and the fields as one list of which only
//! those on screen are built. A long value is a list of its own in there, whose text is selected and
//! copied as one.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use quary_core::detail::{Place, is_long, size};
use quary_core::display::CellValue;
use quary_core::grid::thousands;
use quary_core::type_class::TypeClass;
use rune::{El, GrowthSpec, Key, KeyEvent, Mods, ScrollSpec, Tx, VirtualDocumentEndpoint, col, el, row, text};
use rune_kit::{IconButton, IconButtonVariant, ScrollBar, TextInput};

use crate::state::AppState;
use crate::ui::icons::Icon;
use crate::ui::{Theme, rule, value};
use crate::workspace::{Workspace, WorkspaceId};

use super::{Listed, SEARCH_FIELD, Staged, Subject, back_to_grid, copy_field, subject};

/// About how high the name of a field and a line of its value are, until they are measured.
const NAME: f32 = 40.0;
const LINE: f32 = 18.0;
/// The least a piece of text takes that is not the last of its value: a kilobyte in the widest
/// panel.
const PIECE: f32 = 128.0;
/// Rune takes no estimate above this.
const MOST: f32 = 1_000_000.0;

pub fn view(s: &AppState, w: &Workspace, t: &Theme) -> El {
    let panel = &w.row_detail;
    let root = col()
        .key("row-detail")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT);
    if !panel.is_open() {
        panel.forget();
        return root;
    }
    let subject = subject(s, w);
    let listed = match subject {
        Subject::Row { grid, at, row, .. } => {
            let table = s.tab(at).and_then(|tab| tab.as_table());
            let staged = table.into_iter().flat_map(|table| table.staged_cells(row));
            let staged = staged.map(|(column, value)| Staged::new(column, value)).collect();
            panel.listed(grid, row, staged)
        }
        _ => None,
    };
    if listed.is_none() {
        panel.forget();
    }
    let title = match subject {
        Subject::NoGrid | Subject::Nothing => "No Row Selected".to_owned(),
        Subject::Row { is_new: true, .. } => "New Row".to_owned(),
        Subject::Row { number, .. } => format!("Row {}", thousands(number)),
        Subject::Several { rows, .. } => format!("{} Rows Selected", thousands(rows as u64)),
    };
    let head = text(title)
        .key("row-detail-title")
        .font(t.ty.title)
        .color(t.kit.c.text_base)
        .truncate()
        .role("heading")
        .level(1);
    let mut head = col()
        .key("row-detail-head")
        .w_full()
        .px(t.space.lg)
        .py(t.space.md)
        .gap(t.space.md)
        .child_exit_motion(rune::Anim::INSTANT)
        .child(head);
    let body = match (&listed, subject) {
        (Some(listed), _) => {
            head = head.child(search(w, t));
            fields(w.id, listed, t)
        }
        (None, Subject::Several { rows, columns }) => hint(several(rows, columns), t),
        (None, Subject::NoGrid) => hint("There are no rows here to show in full.".to_owned(), t),
        (None, _) => hint("Select a cell in the grid to see its whole row here.".to_owned(), t),
    };
    root.role("group")
        .label("Row Detail")
        .fill(t.kit.c.bg_base)
        .child(head)
        .child(rule(t))
        .child(body)
}

fn several(rows: usize, columns: usize) -> String {
    let unit = if columns == 1 { "column" } else { "columns" };
    let cells = thousands((rows as u64).saturating_mul(columns as u64));
    let columns = thousands(columns as u64);
    format!("{cells} cells in {columns} {unit}. Select one row to see its values.")
}

fn hint(words: String, t: &Theme) -> El {
    col()
        .key("row-detail-hint")
        .w_full()
        .padding(t.space.lg)
        .child(text(words).font(t.ty.secondary).color(t.faint_text).wrap())
}

fn search(w: &Workspace, t: &Theme) -> El {
    let id = w.id;
    let filter = &w.row_detail.filter;
    let mut field = TextInput::new(filter)
        .placeholder("Filter by name or value")
        .label("Filter fields")
        .leading_icon(Icon::Search.svg())
        .width(None);
    if !filter.text.is_empty() {
        field = field.clear_button();
    }
    field
        .on_edit_opt(move |s: &mut AppState| s.workspace_mut(id).map(|w| &mut w.row_detail.filter))
        .on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            let leaves = ev.key == Key::Escape && ev.mods == Mods::default();
            if leaves {
                back_to_grid(s, id, tx);
            }
            leaves
        })
        .build(&t.kit)
        .key(SEARCH_FIELD)
}

fn fields(id: WorkspaceId, listed: &Rc<Listed>, t: &Theme) -> El {
    let partial = listed.listing.is_partial.then(|| {
        note("Not all of the long values were searched.", t)
            .key("row-detail-partial")
            .px(t.space.lg)
            .py(t.space.sm)
    });
    if listed.listing.fields.is_empty() {
        let words = if listed.query.is_empty() {
            "This row has no columns.".to_owned()
        } else {
            format!("No field matches “{}”.", listed.query)
        };
        return col().w_full().child(hint(words, t)).children(partial);
    }
    let (keys, sizes, rows) = (Rc::clone(listed), Rc::clone(listed), Rc::clone(listed));
    let copied = Rc::clone(listed);
    let theme = Rc::new(t.clone());
    let list = col()
        .key("row-detail-fields")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            listed.listing.fields.len(),
            NAME + LINE,
            move |_: &AppState, i| match keys.listing.fields.get(i) {
                Some(field) => Cow::Owned(format!("row-{}-field-{field}", keys.row)),
                None => Cow::Borrowed(""),
            },
            move |_: &AppState, i| match rows.listing.fields.get(i) {
                Some(&field) => col()
                    .w_full()
                    .px(theme.space.lg)
                    .child(name(id, &rows, field, &theme))
                    .child(whole(&rows, field, &theme)),
                None => el(),
            },
        )
        .virtual_row_estimates(move |_: &AppState, i| {
            let value = sizes.listing.fields.get(i).map_or(LINE, |&field| {
                let pieces = sizes.detail.pieces(field);
                height(&sizes, field, 0..pieces)
            });
            (NAME + value).min(MOST)
        })
        .virtual_row_estimates_version(listed.serial)
        .virtual_rows_version(listed.serial)
        .virtual_document_copy(listed.serial, move |range| {
            let (start, end) = (range.start(), range.end());
            let &field = copied.listing.fields.get(start.row_index())?;
            let place = |end: &VirtualDocumentEndpoint| {
                let piece = piece_of(field, end.child_path())?;
                let at = end.byte_offset();
                Some(Place { piece, at })
            };
            if start.row_index() != end.row_index() {
                return None;
            }
            copied.detail.copied(field, place(start)?, place(end)?)
        });
    let list = col()
        .key("row-detail-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list)
        .scroll_bar(&t.kit);
    col()
        .key("row-detail-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(partial)
        .child(list)
}

/// About how high the pieces `wanted` of a value are, and rather too low than too high.
fn height(listed: &Listed, field: usize, wanted: Range<usize>) -> f32 {
    if let Some(lines) = listed.detail.lines(field, wanted.clone()) {
        return lines as f32 * LINE;
    }
    let full = wanted.end.min(listed.detail.pieces(field).saturating_sub(1));
    let full = full.saturating_sub(wanted.start);
    let last = wanted.len().saturating_sub(full).max(usize::from(full == 0));
    full as f32 * PIECE + last as f32 * LINE
}

/// The key of a piece of a value.
fn piece_key(field: usize, piece: usize) -> String {
    format!("field-{field}-{piece}")
}

/// The piece of the value of `field` that is drawn at `path`.
fn piece_of(field: usize, path: &str) -> Option<usize> {
    let key = path.rsplit('/').next()?;
    let piece = key.strip_prefix("field-")?.strip_prefix(&field.to_string())?;
    piece.strip_prefix('-')?.parse().ok()
}

fn note(words: &'static str, t: &Theme) -> El {
    text(words).font(t.ty.caption).color(t.faint_text).wrap()
}

/// The line over a value: what the column is called, its type, and the button that copies it.
fn name(id: WorkspaceId, listed: &Listed, index: usize, t: &Theme) -> El {
    let Some(field) = listed.detail.fields.get(index) else {
        return el();
    };
    let value = listed.detail.value(index);
    let size = value
        .filter(|value| field.class == TypeClass::Binary || is_long(value))
        .map(|value| size(value, field.class));
    let about = match size {
        Some(size) => format!("{} · {size}", field.ty),
        None => field.ty.clone(),
    };
    let copy = IconButton::new(Icon::Copy.svg())
        .variant(IconButtonVariant::GhostMuted)
        .label(format!("Copy {}", field.name))
        .disabled(value.is_none())
        .on_press(move |s: &mut AppState, tx: &mut Tx| copy_field(s, id, index, tx))
        .build(&t.kit)
        .key(format!("copy-field-{index}"));
    let line = row()
        .w_full()
        .gap(t.space.sm)
        .center_y()
        .child(
            text(field.name.as_str())
                .font(t.ty.title)
                .color(t.kit.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0)
                .help_when_truncated(field.name.as_str()),
        )
        .child(
            text(about)
                .font(t.ty.caption)
                .color(t.faint_text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(copy);
    let too_large = field
        .is_too_large()
        .then(|| note("Too large or nested too deep to lay out, so shown as it was sent.", t));
    col().w_full().pt(t.space.md).child(line).children(too_large)
}

/// The value of a field, read-only. What is copied from its text comes from the value and not from
/// what is drawn, so that it has no marks.
fn whole(listed: &Rc<Listed>, field: usize, t: &Theme) -> El {
    let class = listed.detail.fields.get(field).map_or(TypeClass::Other, |f| f.class);
    let pieces = listed.detail.pieces(field);
    let copied = Rc::clone(listed);
    if listed.is_default(field) {
        return value::word(CellValue::Default, t).key(piece_key(field, 0));
    }
    if pieces <= 1 {
        let piece = listed.detail.piece(field, 0);
        return value::view(piece.as_ref(), class, t)
            .key(piece_key(field, 0))
            .selection_copy(move |selection| {
                let taken = selection.texts().iter().find(|text| text.is_selected())?.range();
                let place = |at| Place { piece: 0, at };
                copied.detail.copied(field, place(taken.start), place(taken.end))
            })
            .selection_copy_html(|_| None);
    }
    let (lines, sizes) = (Rc::clone(listed), Rc::clone(listed));
    let theme = t.clone();
    col()
        .key(format!("value-{field}"))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            pieces,
            PIECE,
            move |_: &AppState, piece| Cow::Owned(piece_key(field, piece)),
            move |_: &AppState, piece| value::view(lines.detail.piece(field, piece).as_ref(), class, &theme),
        )
        .virtual_rows_version(listed.serial)
        .virtual_row_estimates(move |_: &AppState, piece| height(&sizes, field, piece..piece + 1).min(MOST))
        .virtual_row_estimates_version(listed.serial)
        .selection_group(true)
        .virtual_document_copy(listed.serial, move |range| {
            let place = |end: &VirtualDocumentEndpoint| Place {
                piece: end.row_index(),
                at: end.byte_offset(),
            };
            copied.detail.copied(field, place(range.start()), place(range.end()))
        })
}
