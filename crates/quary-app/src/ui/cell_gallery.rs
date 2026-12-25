//! The data cells of a grid in every type class and state, at both densities. The `cells` scene
//! shows it.

use quary_core::display::CellValue;
use quary_core::prefs::{Density, Settings};
use quary_core::type_class::TypeClass;
use rune::{Cx, El, col, el, row, text};

use super::cells::{Cells, Header, HeaderColors, align, table_style};
use super::{Theme, rule};

const NAME: f32 = 120.0;
const VALUE: f32 = 340.0;

const LONG: &str = "Ordered by telephone; the customer asked for delivery before noon, and for the old desk to be \
                    taken away on the same day.";

const SAMPLES: [(&str, TypeClass, CellValue<'static>); 19] = [
    ("number", TypeClass::Number, CellValue::Text("1024.50")),
    ("text", TypeClass::Text, CellValue::Text("Walnut desk")),
    ("long text", TypeClass::Text, CellValue::Text(LONG)),
    (
        "multi-line text",
        TypeClass::Text,
        CellValue::Text("Call before delivery.\nGate code on file"),
    ),
    (
        "hidden characters",
        TypeClass::Text,
        CellValue::Text("Walnut\u{a0}desk\u{200b}"),
    ),
    (
        "typed marks",
        TypeClass::Text,
        CellValue::Text("Walnut<U+00A0>desk<U+200B>"),
    ),
    ("true", TypeClass::Bool, CellValue::Text("t")),
    ("false", TypeClass::Bool, CellValue::Text("f")),
    ("date", TypeClass::DateTime, CellValue::Text("2026-03-14")),
    (
        "timestamp",
        TypeClass::DateTime,
        CellValue::Text("2026-03-14 09:26:53+01"),
    ),
    (
        "json",
        TypeClass::Json,
        CellValue::Text("{\n  \"channel\": \"web\",\n  \"tags\": [\"gift\", \"oak\"]\n}"),
    ),
    (
        "uuid",
        TypeClass::Uuid,
        CellValue::Text("5f0c1c2e-9a41-4b7e-8f0e-0d6f3b1ce21a"),
    ),
    (
        "binary",
        TypeClass::Binary,
        CellValue::Text("\\x89504e470d0a1a0a0000000d49484452"),
    ),
    ("array", TypeClass::Array, CellValue::Text("{1,2,3}")),
    ("enum", TypeClass::Enum, CellValue::Text("shipped")),
    ("other", TypeClass::Other, CellValue::Text("(1.5,2)")),
    ("null", TypeClass::Text, CellValue::Null),
    ("empty", TypeClass::Text, CellValue::Text("")),
    ("default", TypeClass::Number, CellValue::Default),
];

const HEADERS: [Header<'static>; 4] = [
    Header {
        name: "note",
        primary_key: false,
        foreign_key: false,
        type_name: Some("text"),
        sorted: None,
    },
    Header {
        name: "id",
        primary_key: true,
        foreign_key: false,
        type_name: Some("bigint"),
        sorted: None,
    },
    Header {
        name: "customer_id",
        primary_key: false,
        foreign_key: true,
        type_name: Some("bigint"),
        sorted: None,
    },
    Header {
        name: "order_id",
        primary_key: true,
        foreign_key: true,
        type_name: Some("bigint"),
        sorted: None,
    },
];

fn headers(t: &Theme, density: Density, types: bool) -> El {
    let style = table_style(t, density, types);
    let colors = HeaderColors::new(t);
    let cells = HEADERS.map(|header| {
        let header = Header {
            type_name: header.type_name.filter(|_| types),
            ..header
        };
        row()
            .w((NAME + VALUE) / HEADERS.len() as f32)
            .px(style.cell_pad)
            .child(header.draw(&colors))
    });
    row()
        .key(if types { "typed-headers" } else { "headers" })
        .w_full()
        .h(style.header_height)
        .center_y()
        .children(cells)
}

fn panel(t: &Theme, density: Density) -> El {
    let (key, title) = match density {
        Density::Regular => ("cells/regular", "Regular"),
        Density::Compact => ("cells/compact", "Compact"),
    };
    let style = table_style(t, density, false);
    let cells = Cells::new(t);
    let rows = SAMPLES.iter().enumerate().map(|(i, &(name, class, value))| {
        let side = row().w(VALUE).px(style.cell_pad).center_y();
        let side = if align(class) == rune::Align::End {
            side.justify_end()
        } else {
            side
        };
        let line = row()
            .key(format!("cell/{name}"))
            .w_full()
            .h(style.row_height)
            .center_y()
            .child(
                row()
                    .w(NAME)
                    .px(style.cell_pad)
                    .child(text(name).font(t.ty.secondary).color(t.faint_text)),
            )
            .child(side.child(cells.draw(class, value)));
        if i % 2 == 1 { line.fill(style.stripe) } else { line }
    });
    col()
        .key(key)
        .w(NAME + VALUE)
        .child(text(title).font(t.ty.title).color(t.kit.c.text_base))
        .child(el().h(t.space.md))
        .child(headers(t, density, false))
        .child(rule(t))
        .child(headers(t, density, true))
        .child(rule(t))
        .children(rows)
}

/// The cells in the appearance `cx` draws with.
pub fn view<S: 'static>(cx: &mut Cx<S>) -> El {
    let t = Theme::of(cx, &Settings::default());
    row()
        .key("cells")
        .w_full()
        .h_full()
        .fill(t.kit.c.bg_base)
        .padding(t.space.xxl)
        .gap(t.space.xxl * 2.0)
        .child(panel(&t, Density::Regular))
        .child(panel(&t, Density::Compact))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_class_has_a_sample() {
        for class in [
            TypeClass::Number,
            TypeClass::Text,
            TypeClass::Bool,
            TypeClass::DateTime,
            TypeClass::Json,
            TypeClass::Binary,
            TypeClass::Uuid,
            TypeClass::Enum,
            TypeClass::Array,
            TypeClass::Other,
        ] {
            assert!(
                SAMPLES
                    .iter()
                    .any(|s| s.1 == class && matches!(s.2, CellValue::Text(_))),
                "{class:?} has no sample"
            );
        }
    }
}
