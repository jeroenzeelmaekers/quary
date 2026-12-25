//! How a grid draws its cells and its column headers: every type class in its own way, and
//! `NULL`, empty text and defaults told apart from values that spell the same.

use quary_core::display::{CellValue, Face, Kind, Shown};
use quary_core::prefs::Density;
use quary_core::type_class::TypeClass;
use rune::{Align, Color, El, Span, col, icon, row, text};
use rune_kit::{Cell, TableStyle};

use super::Theme;
use super::icons::Icon;
use super::theme::TypeColors;

const KEY_ICON: f32 = 12.0;

/// Draws the cells of a grid. Copied into the closure a table asks for its cells.
#[derive(Clone, Copy)]
pub struct Cells {
    /// Tells the colours of one theme from another's: the settings can change them while the
    /// value stays.
    look: [u32; 4],
    types: TypeColors,
    style: TableStyle,
}

impl Cells {
    pub fn new(t: &Theme) -> Cells {
        let Color { r, g, b, .. } = t.accent;
        Cells {
            look: [u32::from(t.dark), r.to_bits(), g.to_bits(), b.to_bits()],
            types: t.types,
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

    pub fn draw(&self, class: TypeClass, value: CellValue<'_>) -> El {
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
        let dimmed: Vec<Span> = shown
            .dimmed
            .iter()
            .map(|r| Span::new(r.start, r.end).color(self.types.null))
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
        if dimmed.is_empty() { cell } else { cell.spans(dimmed) }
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
