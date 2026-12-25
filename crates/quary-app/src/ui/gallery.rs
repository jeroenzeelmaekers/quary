//! The component gallery: every design token and every component Quary draws, in the window's
//! appearance. The `gallery` scene shows it, and its snapshots are the swatches `docs/design.md`
//! points to.

use quary_core::connection::Environment;
use quary_core::display::CellValue;
use quary_core::prefs::Settings;
use quary_core::type_class::TypeClass;
use rune::{Color, Cx, El, col, el, row, text};
use rune_kit::shell::SidebarRow;
use rune_kit::{Button, ButtonVariant, ControlSize};

use super::cells::Cells;
use super::icons::{Group, Icon};
use super::{Theme, rule};

const SWATCH: (f32, f32) = (28.0, 20.0);
const COLUMN: f32 = 340.0;

const TYPE_SAMPLES: [(TypeClass, &str, &str); 10] = [
    (TypeClass::Number, "number", "1024.50"),
    (TypeClass::Text, "text", "Walnut desk"),
    (TypeClass::Bool, "bool", "true"),
    (TypeClass::DateTime, "date and time", "2026-03-14 09:26"),
    (TypeClass::Json, "json", "{\"channel\": \"web\"}"),
    (TypeClass::Array, "array", "{1,2,3}"),
    (TypeClass::Uuid, "uuid", "5f0c…e21a"),
    (TypeClass::Enum, "enum", "shipped"),
    (TypeClass::Binary, "binary", "\\x89504e47"),
    (TypeClass::Other, "other", "(1.5,2)"),
];

const ENVIRONMENTS: [(Environment, &str); 4] = [
    (Environment::Local, "local"),
    (Environment::Development, "development"),
    (Environment::Staging, "staging"),
    (Environment::Production, "production"),
];

/// `#rrggbb`, or `#rrggbbaa` for a translucent colour.
pub fn hex(c: Color) -> String {
    let full = c.hex();
    match full.strip_suffix("ff") {
        Some(opaque) if full.len() == 9 => opaque.to_owned(),
        _ => full,
    }
}

fn section(t: &Theme, key: &str, title: &str, body: impl IntoIterator<Item = El>) -> El {
    col()
        .key(format!("gallery/{key}"))
        .w_full()
        .gap(t.space.sm)
        .child(text(title).font(t.ty.title).color(t.kit.c.text_base))
        .children(body)
}

fn swatch(t: &Theme, name: &str, color: Color) -> El {
    row()
        .key(format!("swatch/{name}"))
        .gap(t.space.md)
        .center_y()
        .child(
            el().w(SWATCH.0)
                .h(SWATCH.1)
                .radius(t.radius.sm)
                .fill(color)
                .border(t.size.hairline, t.kit.c.border_weak),
        )
        .child(text(name).font(t.ty.body).color(t.kit.c.text_base).grow(1.0))
        .child(text(hex(color)).font(t.ty.mono).color(t.faint_text))
}

fn tint(t: &Theme, name: &str, fill: Color, ink: Color) -> El {
    row()
        .key(format!("tint/{name}"))
        .gap(t.space.md)
        .center_y()
        .child(
            row()
                .w(COLUMN / 2.0)
                .h(t.size.grid_regular)
                .px(t.space.md)
                .center_y()
                .radius(t.radius.xs)
                .fill(fill)
                .child(text(name).font(t.ty.body).color(ink)),
        )
        .child(
            text(format!("{} / {}", hex(fill), hex(ink)))
                .font(t.ty.mono)
                .color(t.faint_text),
        )
}

fn colours(t: &Theme) -> El {
    let c = &t.kit.c;
    section(
        t,
        "colours",
        "Colours",
        [
            swatch(t, "accent", t.accent),
            swatch(t, "accent_text", t.accent_text),
            swatch(t, "faint_text", t.faint_text),
            swatch(t, "row.secondary", t.row.secondary),
            swatch(t, "row.danger", t.row.danger),
            swatch(t, "kit text_base", c.text_base),
            swatch(t, "kit text_muted", c.text_muted),
            swatch(t, "kit bg_base", c.bg_base),
            swatch(t, "kit page", c.page),
            swatch(t, "kit border_weak", c.border_weak),
        ],
    )
}

fn changes(t: &Theme) -> El {
    let ch = &t.change;
    section(
        t,
        "change",
        "Change",
        [
            ("modified", ch.modified),
            ("inserted", ch.inserted),
            ("deleted", ch.deleted),
        ]
        .map(|(name, x)| tint(t, name, x.fill, x.text)),
    )
}

fn environments(t: &Theme) -> El {
    let pills = ENVIRONMENTS.map(|(env, name)| {
        let x = t.environment.of(env);
        row()
            .key(format!("environment/{name}"))
            .px(t.space.md)
            .py(t.space.xxs)
            .radius(t.radius.lg)
            .fill(x.fill)
            .child(text(name).font(t.ty.caption).color(x.text))
    });
    section(t, "environment", "Environment", [row().gap(t.space.sm).children(pills)])
}

fn cell_types(t: &Theme) -> El {
    let cells = Cells::new(t);
    let sample = |name: &str, class: TypeClass, value: CellValue<'_>| {
        row()
            .key(format!("type/{name}"))
            .h(t.size.grid_compact)
            .center_y()
            .child(
                text(name.to_owned())
                    .font(t.ty.secondary)
                    .color(t.faint_text)
                    .w(COLUMN / 2.5),
            )
            .child(cells.draw(class, value))
    };
    let rows = TYPE_SAMPLES
        .iter()
        .map(|&(class, name, value)| sample(name, class, CellValue::Text(value)));
    section(
        t,
        "types",
        "Cell types",
        rows.chain([
            sample("null", TypeClass::Text, CellValue::Null),
            sample("empty", TypeClass::Text, CellValue::Text("")),
            sample("default", TypeClass::Text, CellValue::Default),
        ]),
    )
}

fn type_scale(t: &Theme) -> El {
    let ty = &t.ty;
    let steps = [
        ("title", ty.title),
        ("body", ty.body),
        ("secondary", ty.secondary),
        ("caption", ty.caption),
        ("mono", ty.mono),
    ];
    section(
        t,
        "type",
        "Type",
        steps.map(|(name, style)| {
            row()
                .key(format!("type-scale/{name}"))
                .center_y()
                .child(text(name).font(t.ty.secondary).color(t.faint_text).w(COLUMN / 2.5))
                .child(text("Orders by customer").font(style).color(t.kit.c.text_base))
        }),
    )
}

fn measure(t: &Theme, key: String, label: String, shape: El) -> El {
    col()
        .key(key)
        .items_center()
        .gap(t.space.xs)
        .child(row().h(t.space.xxl).center_y().child(shape))
        .child(text(label).font(t.ty.caption).color(t.faint_text))
}

fn spacing(t: &Theme) -> El {
    let s = &t.space;
    let steps = [
        ("xxs", s.xxs),
        ("xs", s.xs),
        ("sm", s.sm),
        ("md", s.md),
        ("lg", s.lg),
        ("xl", s.xl),
        ("xxl", s.xxl),
    ];
    let squares = steps.map(|(name, value)| {
        let square = el().w(value).h(value).fill(t.accent);
        measure(t, format!("space/{name}"), format!("{name} {value}"), square)
    });
    section(t, "space", "Spacing", [row().gap(t.space.lg).children(squares)])
}

fn radii(t: &Theme) -> El {
    let r = &t.radius;
    let steps = [("xs", r.xs), ("sm", r.sm), ("md", r.md), ("lg", r.lg), ("xl", r.xl)];
    let boxes = steps.map(|(name, value)| {
        let shape = el()
            .w(t.space.xxl + t.space.lg)
            .h(t.space.xxl)
            .radius(value)
            .fill(t.kit.c.layer_02)
            .border(t.size.hairline, t.kit.c.border_base);
        measure(t, format!("radius/{name}"), format!("{name} {value}"), shape)
    });
    section(t, "radius", "Radius", [row().gap(t.space.lg).children(boxes)])
}

fn button(t: &Theme, label: &str, variant: ButtonVariant, disabled: bool) -> El {
    let b = Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Regular)
        .disabled(disabled);
    let b = if label == "Run" { b.shortcut("⌘↩") } else { b };
    b.build(&t.kit)
}

fn buttons(t: &Theme) -> El {
    section(
        t,
        "buttons",
        "Toolbar buttons",
        [row()
            .gap(t.space.md)
            .center_y()
            .child(button(t, "Run", ButtonVariant::Ghost, false))
            .child(button(t, "Stop", ButtonVariant::Ghost, false))
            .child(button(t, "Run", ButtonVariant::Ghost, true))],
    )
}

fn glyph(t: &Theme, i: Icon) -> El {
    row()
        .key(format!("icon/{}", i.label()))
        .w(t.size.icon + t.space.lg)
        .h(t.size.icon + t.space.lg)
        .center()
        .child(i.view(t))
}

fn icon_group(t: &Theme, group: Group) -> El {
    let icons = Icon::ALL.iter().filter(|i| i.group() == group);
    row()
        .key(format!("icons/{}", group.title()))
        .w_full()
        .child(
            text(group.title())
                .font(t.ty.secondary)
                .color(t.faint_text)
                .w(COLUMN / 4.5),
        )
        .child(row().grow(1.0).flex_wrap().children(icons.map(|&i| glyph(t, i))))
}

fn icon_set(t: &Theme) -> El {
    section(t, "icons", "Icons", Group::ALL.map(|g| icon_group(t, g)))
}

fn sidebar_rows(t: &Theme) -> El {
    let entry = |name: &str, detail: &str, i: Icon, selected: bool| {
        SidebarRow::new(name.to_owned())
            .icon(i.svg())
            .detail(detail.to_owned())
            .height(t.size.sidebar_row)
            .selected(selected)
            .build(&t.kit)
            .key(format!("sidebar-row/{name}"))
    };
    section(
        t,
        "sidebar",
        "Sidebar rows",
        [col()
            .w(t.size.sidebar)
            .child(entry("customers", "2.5k", Icon::Table, false))
            .child(entry("order_lines", "100k", Icon::Table, true))
            .child(entry("customer_orders", "", Icon::View, false))],
    )
}

fn messages(t: &Theme) -> El {
    let status = |key: &str, message: &str, color: Color| {
        row()
            .key(format!("status/{key}"))
            .w_full()
            .h(t.size.status_bar)
            .px(t.space.lg)
            .center_y()
            .justify_between()
            .child(text(message.to_owned()).font(t.ty.secondary).color(color))
            .child(text("demo").font(t.ty.secondary).color(t.faint_text))
    };
    section(
        t,
        "messages",
        "Messages and status line",
        [
            col()
                .key("empty")
                .w_full()
                .items_center()
                .gap(t.space.sm)
                .py(t.space.lg)
                .child(text("The query failed").font(t.ty.title).color(t.kit.c.text_muted))
                .child(
                    text("relation \"order_line\" does not exist")
                        .font(t.ty.secondary)
                        .color(t.faint_text),
                ),
            rule(t),
            status("done", "480 rows in 12 ms", t.kit.c.text_muted),
            rule(t),
            status("failed", "Failed", t.kit.c.danger.icon),
        ],
    )
}

fn column(t: &Theme, sections: impl IntoIterator<Item = El>) -> El {
    col().w(COLUMN).gap(t.space.xxl).children(sections)
}

/// The gallery in the appearance `cx` draws with.
pub fn view<S: 'static>(cx: &mut Cx<S>) -> El {
    let t = Theme::of(cx, &Settings::default());
    row()
        .key("gallery")
        .w_full()
        .h_full()
        .fill(t.kit.c.bg_base)
        .padding(t.space.xxl)
        .gap(t.space.xxl + t.space.xl)
        .child(column(&t, [colours(&t), changes(&t), environments(&t), spacing(&t)]))
        .child(column(&t, [cell_types(&t), type_scale(&t), radii(&t)]))
        .child(column(&t, [buttons(&t), icon_set(&t), sidebar_rows(&t), messages(&t)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_colours_drop_their_alpha_from_the_hex() {
        assert_eq!(
            hex(Color {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0
            }),
            "#ff0000"
        );
        assert_eq!(
            hex(Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.5
            }),
            "#00000080"
        );
    }

    #[test]
    fn every_type_class_and_environment_has_a_sample() {
        let classes: Vec<TypeClass> = TYPE_SAMPLES.iter().map(|s| s.0).collect();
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
            assert!(classes.contains(&class), "{class:?} has no sample");
        }
        assert_eq!(ENVIRONMENTS.len(), 4);
    }
}
