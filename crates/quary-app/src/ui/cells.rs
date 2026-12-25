//! How a grid draws its cells and its column headers: every type class in its own way, and
//! `NULL`, empty text and defaults told apart from values that spell the same.

use quary_core::display::{CellValue, Face, Kind, Shown};
use quary_core::grid::SortDir;
use quary_core::prefs::Density;
use quary_core::type_class::TypeClass;
use rune::{Align, Color, El, Span, col, el, icon, row, text};
use rune_kit::{Cell, TableStyle};

use super::Theme;
use super::icons::Icon;
use super::theme::{Tint, TypeColors, over_srgb};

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
    /// A cell of a new row, and one of a row staged to be deleted.
    inserted: Mark,
    deleted: Mark,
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

impl Look {
    fn words(self) -> &'static str {
        if self.refused { "refused" } else { self.state }
    }
}

/// What stands out about a cell: the colour of its text and of the bar at its left, over a fill.
#[derive(Clone, Copy)]
struct Mark {
    /// The keys of the fill and of the bar.
    keys: [&'static str; 2],
    text: Color,
    fill: Color,
    /// The fill while the cell is selected.
    selected: Color,
}

impl Mark {
    fn new(keys: [&'static str; 2], tint: Tint, t: &Theme) -> Mark {
        Mark {
            keys,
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
            edited: Mark::new(["edited-cell", "edited-bar"], t.change.modified, t),
            refused: Mark::new(["edited-cell", "edited-bar"], t.change.deleted, t),
            inserted: Mark::new(["new-cell", "new-bar"], t.change.inserted, t),
            deleted: Mark::new(["deleted-cell", "deleted-bar"], t.change.deleted, t),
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
            self.marked(mark, look.selected, class, cell).child(self.bar(mark))
        }))
    }

    /// [`Cells::cell`] in a row that is not in the database yet.
    pub fn inserted(&self, id: &str, class: TypeClass, value: CellValue<'_>, look: Look) -> Cell {
        let version = ("new", class, value.fingerprint(), look, self.look);
        let mark = if look.refused { self.refused } else { self.inserted };
        Cell::el(rune::memo(id, version, || {
            let shown = Shown::new(value, class);
            let label = format!("{}, new, {}", words(&shown), look.words());
            let cell = self.draw_with(class, value, mark.text).label(label);
            self.marked(mark, look.selected, class, cell)
        }))
    }

    /// [`Cells::cell`] in a row that is staged to be deleted: struck through.
    pub fn deleted(&self, id: &str, class: TypeClass, value: CellValue<'_>, look: Look) -> Cell {
        let version = ("deleted", class, value.fingerprint(), look, self.look);
        Cell::el(rune::memo(id, version, || {
            let shown = Shown::new(value, class);
            let label = format!("{}, deleted, {}", words(&shown), look.words());
            let cell = self
                .draw_with(class, value, self.deleted.text)
                .label(label)
                .strike(0, shown.text.len(), None);
            self.marked(self.deleted, look.selected, class, cell)
        }))
    }

    /// The row number of the new row `number`, counted from 1 among those that are not in the database
    /// yet, which have none: a plus sign. `state` says how its edits stand.
    pub fn new_row(&self, id: &str, number: usize, state: &'static str) -> Cell {
        Cell::el(rune::memo(id, ("new", number, state, self.look), || {
            let sign = text("+")
                .font(self.style.mono)
                .label(format!("New row {number}, {state}"));
            self.marked(self.inserted, false, TypeClass::Number, sign)
                .child(self.bar(self.inserted))
        }))
    }

    /// The row number `number` of a row that is staged to be deleted: struck through.
    pub fn deleted_row(&self, id: &str, number: u64, state: &'static str) -> Cell {
        Cell::el(rune::memo(id, ("deleted", number, state, self.look), || {
            let shown = number.to_string();
            let label = format!("Row {shown}, deleted, {state}");
            let number = text(shown.as_str())
                .font(self.style.mono)
                .strike(0, shown.len(), None)
                .label(label);
            self.marked(self.deleted, false, TypeClass::Number, number)
                .child(self.bar(self.deleted))
        }))
    }

    /// The bar at the left edge of a cell with `mark`, for a child of [`Cells::marked`].
    fn bar(&self, mark: Mark) -> El {
        el().key(mark.keys[1])
            .pin(Some(-self.style.cell_pad), Some(0.0), None, Some(0.0))
            .w(MARK_BAR)
            .fill(mark.text)
            .a11y_hidden()
    }

    /// `cell`, the content of a cell of `class`, in the colours of `mark`, which fill the whole cell:
    /// its padding too. The fill covers the tint of the selection, so it has one of its own for it.
    fn marked(&self, mark: Mark, selected: bool, class: TypeClass, cell: El) -> El {
        let edge = Some(-self.style.cell_pad);
        let fill = el()
            .key(mark.keys[0])
            .pin(edge, Some(0.0), edge, Some(0.0))
            .fill(if selected { mark.selected } else { mark.fill })
            .a11y_hidden();
        let content = row()
            .grow(1.0)
            .h_full()
            .min_w(0.0)
            .center_y()
            .child(fill)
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

fn words(shown: &Shown) -> String {
    spoken(shown).unwrap_or_else(|| shown.text.clone())
}

/// What VoiceOver reads for a cell with an edit.
fn edit_label(shown: &Shown, before: &Shown, look: Look) -> String {
    format!("{}, changed from {}, {}", words(shown), words(before), look.words())
}

/// What a column's header says beside its name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header<'a> {
    pub name: &'a str,
    pub primary_key: bool,
    pub foreign_key: bool,
    /// The type under the name, for a header that is to show it.
    pub type_name: Option<&'a str>,
    /// How the rows are sorted by the column, when they are.
    pub sorted: Option<Sorted>,
}

/// What a header says of a column the rows are sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sorted {
    pub dir: SortDir,
    /// Its place among the columns sorted by, from 1, when there are more.
    pub place: Option<usize>,
}

impl Sorted {
    fn label(self) -> String {
        let dir = match self.dir {
            SortDir::Ascending => "sorted ascending",
            SortDir::Descending => "sorted descending",
        };
        match self.place {
            Some(place) => format!("{dir}, number {place}"),
            None => dir.to_owned(),
        }
    }
}

impl Header<'_> {
    /// Whether it says no more than its name, as a table's own header does.
    pub fn is_plain(&self) -> bool {
        !self.primary_key && !self.foreign_key && self.type_name.is_none() && self.sorted.is_none()
    }

    /// What VoiceOver reads for the column.
    pub fn label(&self) -> String {
        let sorted = self.sorted.map(Sorted::label);
        let mut label = self.name.to_owned();
        for part in self
            .type_name
            .into_iter()
            .chain(self.primary_key.then_some("primary key"))
            .chain(self.foreign_key.then_some("foreign key"))
            .chain(sorted.as_deref())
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
        let sorted = self.sorted.map(|sorted| {
            let arrow = match sorted.dir {
                SortDir::Ascending => Icon::SortAscending,
                SortDir::Descending => Icon::SortDescending,
            };
            let place = sorted
                .place
                .map(|place| text(place.to_string()).font(colors.type_font).color(style.header_text));
            row()
                .center_y()
                .child(icon(arrow.svg(), KEY_ICON).color(style.header_text))
                .children(place)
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
            .children(sorted)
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
/// numbers are muted like a `NULL`, which reads on a selected row too. Its stripe is opaque, so that
/// the frozen row number, which the kit lays over the page by itself, has the colour the window gives
/// the rest of the row.
pub fn table_style(t: &Theme, density: Density, types: bool) -> TableStyle {
    let style = TableStyle::from_kit(&t.kit);
    TableStyle {
        row_height: t.row_height(density),
        muted: t.types.null,
        stripe: Color {
            a: 1.0,
            ..over_srgb(style.stripe, t.kit.c.bg_base)
        },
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
        let sorted = Header {
            sorted: Some(Sorted {
                dir: SortDir::Descending,
                place: None,
            }),
            ..plain
        };
        assert!(!sorted.is_plain());
        assert_eq!(sorted.label(), "id, sorted descending");
        let second = Header {
            sorted: Some(Sorted {
                dir: SortDir::Ascending,
                place: Some(2),
            }),
            ..full
        };
        assert_eq!(
            second.label(),
            "id, bigint, primary key, foreign key, sorted ascending, number 2"
        );
    }

    #[test]
    fn a_column_leaves_the_room_a_key_glyph_takes() {
        let t = Theme::new(false, rune::SystemAccent::DEFAULT.accent(false));
        assert!(widths::KEY_GLYPH >= KEY_ICON + t.space.xs);
    }

    #[test]
    fn a_stripe_is_opaque_and_differs_from_the_page() {
        for dark in [false, true] {
            let t = Theme::new(dark, rune::SystemAccent::DEFAULT.accent(dark));
            let stripe = table_style(&t, Density::default(), false).stripe;
            let tint = TableStyle::from_kit(&t.kit).stripe;
            assert!(tint.a > 0.0 && tint.a < 1.0, "the kit's stripe lets the page through");
            assert_eq!(
                stripe,
                Color {
                    a: 1.0,
                    ..over_srgb(tint, t.kit.c.bg_base)
                }
            );
            assert_ne!(stripe, t.kit.c.bg_base);
        }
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
