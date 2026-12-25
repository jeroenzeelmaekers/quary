//! How a grid draws its cells and its column headers: every type class in its own way, and
//! `NULL`, empty text and defaults told apart from values that spell the same.

use quary_core::display::{CellValue, Face, Kind, Shown};
use quary_core::prefs::Density;
use quary_core::type_class::TypeClass;
use rune::{Align, Color, El, Span, col, el, icon, row, text};
use rune_kit::{Cell, TableStyle};

use super::Theme;
use super::icons::Icon;
use super::theme::{Tint, TypeColors};

const KEY_ICON: f32 = 12.0;
/// The width of the bar at the left of a cell that is marked.
const MARK_BAR: f32 = 2.0;

/// Draws the cells of a grid. Copied into the closure a table asks for its cells.
#[derive(Clone, Copy)]
pub struct Cells {
    /// Tells the colours of one theme from another's: the settings can change them while the
    /// value stays.
    look: [u32; 4],
    types: TypeColors,
    /// A cell with an edit that is not saved.
    edited: Mark,
    /// One the server refused.
    refused: Mark,
    style: TableStyle,
}

/// How a cell with an edit stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Look {
    pub selected: bool,
    /// The last commit failed on it.
    pub refused: bool,
    /// How the edit stands otherwise, as VoiceOver reads it.
    pub state: &'static str,
}

/// What stands out about a cell: the colour of its text and of the bar at its left, over a fill.
#[derive(Clone, Copy)]
struct Mark {
    text: Color,
    fill: Color,
    /// The fill while the cell is selected.
    selected: Color,
}

impl Mark {
    fn new(tint: Tint, t: &Theme) -> Mark {
        Mark {
            text: t.cell_text(tint),
            fill: tint.fill,
            selected: t.selected_over(tint.fill),
        }
    }
}

impl Cells {
    pub fn new(t: &Theme) -> Cells {
        let Color { r, g, b, .. } = t.accent;
        Cells {
            look: [u32::from(t.dark), r.to_bits(), g.to_bits(), b.to_bits()],
            types: t.types,
            edited: Mark::new(t.change.modified, t),
            refused: Mark::new(t.change.deleted, t),
            style: TableStyle::from_kit(&t.kit),
        }
    }

    /// The cell of the column `id`, of `class`, in a table's row. It is drawn once and then reused
    /// until its value or the theme changes, without allocating.
    pub fn cell<'a>(&self, id: &str, class: TypeClass, value: impl Into<CellValue<'a>>) -> Cell {
        let value = value.into();
        Cell::el(rune::memo(id, (class, value.fingerprint(), self.look), || {
            self.draw(class, value)
        }))
    }

    /// [`Cells::cell`] for a value that is not saved, over the one that `was` read: marked as an
    /// edit, with the value before it in the tooltip and in what VoiceOver reads.
    pub fn edited<'a>(&self, id: &str, class: TypeClass, value: CellValue<'a>, was: CellValue<'a>, look: Look) -> Cell {
        let version = (class, value.fingerprint(), was.fingerprint(), look, self.look);
        let mark = if look.refused { self.refused } else { self.edited };
        Cell::el(rune::memo(id, version, || {
            let (shown, before) = (Shown::new(value, class), Shown::new(was, class));
            let cell = self
                .draw_with(class, value, mark.text)
                .label(edit_label(&shown, &before, look))
                .help(format!("{}\nWas: {}", shown.text, before.text));
            self.marked(mark, look.selected, class, cell)
        }))
    }

    /// `cell`, the content of a cell of `class`, in the colours of `mark`, which fill the whole cell:
    /// its padding too. The fill covers the tint of the selection, so it has one of its own for it.
    fn marked(&self, mark: Mark, selected: bool, class: TypeClass, cell: El) -> El {
        let edge = Some(-self.style.cell_pad);
        let fill = el()
            .key("edited-cell")
            .pin(edge, Some(0.0), edge, Some(0.0))
            .fill(if selected { mark.selected } else { mark.fill })
            .a11y_hidden();
        let bar = el()
            .key("edited-bar")
            .pin(edge, Some(0.0), None, Some(0.0))
            .w(MARK_BAR)
            .fill(mark.text)
            .a11y_hidden();
        let content = row()
            .grow(1.0)
            .h_full()
            .min_w(0.0)
            .center_y()
            .child(fill)
            .child(bar)
            .child(cell.color(mark.text));
        match align(class) {
            Align::End => content.justify_end(),
            _ => content,
        }
    }

    pub fn draw(&self, class: TypeClass, value: CellValue<'_>) -> El {
        self.draw_with(class, value, self.types.null)
    }

    /// [`Cells::draw`] with the marks for characters that do not show in the colour `dimmed`.
    fn draw_with(&self, class: TypeClass, value: CellValue<'_>, dimmed: Color) -> El {
        let shown = Shown::new(value, class);
        let font = match shown.face {
            Face::Sans => self.style.font,
            Face::Mono => self.style.mono,
        };
        let (font, color) = match shown.kind {
            Kind::Null | Kind::Default => (font.italic(), self.types.null),
            Kind::Empty => (font.italic(), self.types.empty),
            Kind::Value => (font, self.types.of(class)),
        };
        let marks: Vec<Span> = shown
            .dimmed
            .iter()
            .map(|r| Span::new(r.start, r.end).color(dimmed))
            .collect();
        let label = spoken(&shown);
        let cell = text(shown.text.as_str())
            .font(font)
            .color(color)
            .align(align(class))
            .truncate()
            .shrink()
            .min_w(0.0)
            .help_when_truncated(shown.text);
        let cell = match label {
            Some(words) => cell.label(words),
            None => cell,
        };
        if marks.is_empty() { cell } else { cell.spans(marks) }
    }
}

/// Which side of its column a value of `class` is on: numbers line up on their last digit.
pub fn align(class: TypeClass) -> Align {
    if class == TypeClass::Number {
        Align::End
    } else {
        Align::Start
    }
}

/// What VoiceOver reads for a word that stands for something else, and for a value with marks in
/// it; any other value is read as it is.
fn spoken(shown: &Shown) -> Option<String> {
    match shown.kind {
        Kind::Null => Some("null value".to_owned()),
        Kind::Default => Some("default value".to_owned()),
        Kind::Empty => Some("empty text".to_owned()),
        Kind::Value => shown
            .marked
            .then(|| format!("{}, with marks for hidden characters", shown.text)),
    }
}

/// What VoiceOver reads for a cell with an edit.
fn edit_label(shown: &Shown, before: &Shown, look: Look) -> String {
    let state = if look.refused { "refused" } else { look.state };
    let words = |shown: &Shown| spoken(shown).unwrap_or_else(|| shown.text.clone());
    format!("{}, changed from {}, {state}", words(shown), words(before))
}

/// What a column's header says beside its name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header<'a> {
    pub name: &'a str,
    pub primary_key: bool,
    pub foreign_key: bool,
    /// The type under the name, for a header that is to show it.
    pub type_name: Option<&'a str>,
}

impl Header<'_> {
    /// Whether it says no more than its name, as a table's own header does.
    pub fn is_plain(&self) -> bool {
        !self.primary_key && !self.foreign_key && self.type_name.is_none()
    }

    /// What VoiceOver reads for the column.
    pub fn label(&self) -> String {
        let mut label = self.name.to_owned();
        for part in self
            .type_name
            .into_iter()
            .chain(self.primary_key.then_some("primary key"))
            .chain(self.foreign_key.then_some("foreign key"))
        {
            label.push_str(", ");
            label.push_str(part);
        }
        label
    }

    /// The content of the header cell; the column's own label is what assistive technology reads.
    pub fn draw(&self, colors: &HeaderColors) -> El {
        let style = &colors.style;
        let glyph = |on: bool, i: Icon| on.then(|| icon(i.svg(), KEY_ICON).color(colors.key));
        let name = text(self.name)
            .font(style.header_font)
            .color(style.header_text)
            .truncate()
            .min_w(0.0)
            .help_when_truncated(self.name);
        let type_name = self.type_name.map(|ty| {
            text(ty)
                .font(colors.type_font)
                .color(colors.type_name)
                .truncate()
                .min_w(0.0)
        });
        row()
            .gap(colors.gap)
            .center_y()
            .min_w(0.0)
            .shrink()
            .a11y_hidden()
            .children(glyph(self.primary_key, Icon::Key))
            .children(glyph(self.foreign_key, Icon::ForeignKey))
            .child(col().min_w(0.0).shrink().child(name).children(type_name))
    }
}

/// What a [`Header`] is drawn with, copied into the closure a table asks for its headers.
#[derive(Clone, Copy)]
pub struct HeaderColors {
    style: TableStyle,
    type_font: rune::TextStyle,
    type_name: Color,
    key: Color,
    gap: f32,
}

impl HeaderColors {
    pub fn new(t: &Theme) -> HeaderColors {
        HeaderColors {
            style: TableStyle::from_kit(&t.kit),
            type_font: t.ty.caption,
            type_name: t.faint_text,
            key: t.kit.c.icon_base,
            gap: t.space.xs,
        }
    }
}

/// A grid's metrics and colours at `density`, its header taller when it names the types. Its row
/// numbers are muted like a `NULL`, which reads on a selected row too.
pub fn table_style(t: &Theme, density: Density, types: bool) -> TableStyle {
    let style = TableStyle::from_kit(&t.kit);
    TableStyle {
        row_height: t.row_height(density),
        muted: t.types.null,
        header_height: if types {
            t.size.grid_typed_header
        } else {
            style.header_height
        },
        ..style
    }
}

#[cfg(test)]
mod tests {
    use quary_core::widths;

    use super::*;

    #[test]
    fn numbers_end_together_and_everything_else_starts_together() {
        assert_eq!(align(TypeClass::Number), Align::End);
        assert_eq!(align(TypeClass::Text), Align::Start);
        assert_eq!(align(TypeClass::DateTime), Align::Start);
    }

    #[test]
    fn a_mark_is_read_apart_from_the_same_text_typed_out() {
        let read = |value| spoken(&Shown::new(CellValue::Text(value), TypeClass::Text));
        assert_eq!(read("a⇥b"), None);
        assert_eq!(read("a\tb").as_deref(), Some("a⇥b, with marks for hidden characters"));
    }

    #[test]
    fn an_edited_cell_reads_the_value_before_it() {
        let shown = |value| Shown::new(value, TypeClass::Text);
        let look = |refused| Look {
            selected: false,
            refused,
            state: "not committed",
        };
        assert_eq!(
            edit_label(&shown(CellValue::Text("5")), &shown(CellValue::Null), look(false)),
            "5, changed from null value, not committed"
        );
        assert_eq!(
            edit_label(&shown(CellValue::Default), &shown(CellValue::Text("")), look(true)),
            "default value, changed from empty text, refused"
        );
    }

    #[test]
    fn a_header_reads_its_type_and_its_keys() {
        let plain = Header {
            name: "id",
            ..Header::default()
        };
        assert!(plain.is_plain());
        assert_eq!(plain.label(), "id");
        let full = Header {
            primary_key: true,
            foreign_key: true,
            type_name: Some("bigint"),
            ..plain
        };
        assert!(!full.is_plain());
        assert_eq!(full.label(), "id, bigint, primary key, foreign key");
    }

    #[test]
    fn a_column_leaves_the_room_a_key_glyph_takes() {
        let t = Theme::new(false, rune::SystemAccent::DEFAULT.accent(false));
        assert!(widths::KEY_GLYPH >= KEY_ICON + t.space.xs);
    }

    #[test]
    fn density_and_types_set_the_heights() {
        let t = Theme::new(false, rune::SystemAccent::DEFAULT.accent(false));
        let compact = table_style(&t, Density::Compact, false);
        let typed = table_style(&t, Density::Regular, true);
        assert_eq!(compact.row_height, t.size.grid_compact);
        assert_eq!(typed.row_height, t.size.grid_regular);
        assert!(typed.header_height > compact.header_height);
    }
}
