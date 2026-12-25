//! Quary's design tokens: Rune's [`Kit`] for the palette, type and radius, and what a database
//! client adds on top of it. `docs/design.md` lists every token. Most are for features still to
//! come, so some go unread for now.

#![allow(dead_code)]

use quary_core::connection::Environment;
use quary_core::prefs::{Accent, Appearance, Density, Settings};
use quary_core::type_class::TypeClass;
use rune::{Color, Cx, TextStyle, color::hex, system_accent};
use rune_kit::{Kit, Radius, TableStyle, TreeStyle, legible_on_all};

/// WCAG AA contrast for normal-size text.
pub const AA: f32 = 4.5;
/// WCAG AA contrast for focus rings, the outlines of controls and a switch's knob on its track.
pub const AA_OUTLINE: f32 = 3.0;

/// A colour that fills a surface and the colour of text drawn on it, which also reads on the
/// page around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub fill: Color,
    pub text: Color,
}

/// What a staged edit does to a row or a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChangeColors {
    pub modified: Tint,
    pub inserted: Tint,
    pub deleted: Tint,
}

/// How a connection marks the environment it points at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvironmentColors {
    pub local: Tint,
    pub development: Tint,
    pub staging: Tint,
    pub production: Tint,
}

impl EnvironmentColors {
    pub fn of(&self, environment: Environment) -> Tint {
        match environment {
            Environment::Local => self.local,
            Environment::Development => self.development,
            Environment::Staging => self.staging,
            Environment::Production => self.production,
        }
    }
}

/// The text colour of a cell, by the class of its column, and of a `NULL`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeColors {
    pub number: Color,
    pub text: Color,
    pub bool: Color,
    pub date_time: Color,
    pub json: Color,
    pub binary: Color,
    pub uuid: Color,
    pub enumeration: Color,
    pub array: Color,
    pub other: Color,
    pub null: Color,
    /// The word that stands for empty text.
    pub empty: Color,
}

impl TypeColors {
    pub fn of(&self, class: TypeClass) -> Color {
        match class {
            TypeClass::Number => self.number,
            TypeClass::Text => self.text,
            TypeClass::Bool => self.bool,
            TypeClass::DateTime => self.date_time,
            TypeClass::Json => self.json,
            TypeClass::Binary => self.binary,
            TypeClass::Uuid => self.uuid,
            TypeClass::Enum => self.enumeration,
            TypeClass::Array => self.array,
            TypeClass::Other => self.other,
        }
    }
}

/// Text of a sidebar row beside its name, which also reads on the tint of a selected row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowColors {
    /// Counts and rows that hold no object.
    pub secondary: Color,
    /// A row that could not be loaded.
    pub danger: Color,
}

/// Gaps and padding, in points, on a 2 pt step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub xxs: f32,
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
}

pub const SPACE: Space = Space {
    xxs: 2.0,
    xs: 4.0,
    sm: 6.0,
    md: 8.0,
    lg: 12.0,
    xl: 16.0,
    xxl: 24.0,
};

/// Fixed sizes of the parts of a window, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub hairline: f32,
    /// The line that marks a production window under its toolbar.
    pub edge: f32,
    pub status_bar: f32,
    pub sidebar: f32,
    pub sidebar_min: f32,
    pub sidebar_max: f32,
    pub sidebar_row: f32,
    pub editor: f32,
    /// The widest a centred message runs before it wraps.
    pub message: f32,
    /// The width of the suggestions under the caret, and the height they scroll beyond.
    pub suggestions: f32,
    pub suggestions_height: f32,
    pub column_min: f32,
    /// The advance of one digit in the monospaced cell face.
    pub mono_digit: f32,
    pub grid_compact: f32,
    pub grid_regular: f32,
    /// A grid's header when it shows each column's type under its name.
    pub grid_typed_header: f32,
    /// An icon's square, as `ui::icons` draws it.
    pub icon: f32,
}

pub const SIZE: Size = Size {
    hairline: 1.0,
    edge: 2.0,
    status_bar: 26.0,
    sidebar: 240.0,
    sidebar_min: 160.0,
    sidebar_max: 480.0,
    sidebar_row: 28.0,
    editor: 132.0,
    message: 520.0,
    suggestions: 380.0,
    suggestions_height: 224.0,
    column_min: 48.0,
    mono_digit: 7.5,
    grid_compact: 22.0,
    grid_regular: 26.0,
    grid_typed_header: 42.0,
    icon: 16.0,
};

/// The text roles Quary draws with, each a step of the kit's type scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeScale {
    pub title: TextStyle,
    pub body: TextStyle,
    pub secondary: TextStyle,
    pub caption: TextStyle,
    pub mono: TextStyle,
}

/// Human Interface Guidelines system colours, light then dark.
mod hig {
    pub const RED: [&str; 2] = ["#ff3b30", "#ff453a"];
    pub const ORANGE: [&str; 2] = ["#ff9500", "#ff9f0a"];
    pub const YELLOW: [&str; 2] = ["#ffcc00", "#ffd60a"];
    pub const GREEN: [&str; 2] = ["#34c759", "#30d158"];
    pub const TEAL: [&str; 2] = ["#30b0c7", "#40cbe0"];
    pub const INDIGO: [&str; 2] = ["#5856d6", "#5e5ce6"];
    pub const PURPLE: [&str; 2] = ["#af52de", "#bf5af2"];
    pub const PINK: [&str; 2] = ["#ff2d55", "#ff375f"];
    pub const GRAY: [&str; 2] = ["#8e8e93", "#98989d"];
}

/// The colour of `accent` as macOS draws it in light or dark; `None` for the system's own choice.
pub fn accent_color(accent: Accent, dark: bool) -> Option<Color> {
    let pair = match accent {
        Accent::System => return None,
        Accent::Blue => ["#007aff", "#0a84ff"],
        Accent::Purple => ["#953d96", "#a550a7"],
        Accent::Pink => ["#f74f9e", "#f74f9e"],
        Accent::Red => ["#e0383e", "#ff5257"],
        Accent::Orange => ["#f7821b", "#f7821b"],
        Accent::Yellow => ["#ffc600", "#ffc600"],
        Accent::Green => ["#62ba46", "#62ba46"],
        Accent::Graphite => ["#989898", "#8c8c8c"],
    };
    hex(pair[dark as usize])
}

/// Whether a window draws dark: as `appearance` asks, or as the system does.
pub fn is_dark(appearance: Appearance, system_dark: bool) -> bool {
    match appearance {
        Appearance::System => system_dark,
        Appearance::Light => false,
        Appearance::Dark => true,
    }
}

/// Everything a view styles with. Build one per frame with [`Theme::of`].
pub struct Theme {
    pub kit: Kit,
    pub dark: bool,
    /// The user's accent colour, for marks and indicators. The kit fills its controls with one that
    /// a white knob or dot shows on.
    pub accent: Color,
    /// The accent as text on the page.
    pub accent_text: Color,
    /// The kit's faint text held to AA, for secondary text that carries information.
    pub faint_text: Color,
    pub row: RowColors,
    pub change: ChangeColors,
    pub environment: EnvironmentColors,
    pub types: TypeColors,
    pub space: Space,
    pub size: Size,
    pub radius: Radius,
    pub ty: TypeScale,
}

impl Theme {
    /// The theme of the window `cx` draws: the appearance and the accent `settings` ask for, or
    /// the system's where they follow it.
    pub fn of<S>(cx: &Cx<S>, settings: &Settings) -> Theme {
        let dark = is_dark(settings.appearance, cx.system_dark());
        let followed = cx.accent();
        let system = if dark == cx.system_dark() {
            followed
        } else {
            system_accent().accent(dark)
        };
        Theme::new(dark, accent_color(settings.accent, dark).unwrap_or(system))
    }

    pub fn new(dark: bool, accent: Color) -> Theme {
        let mut kit = Kit::neutral(dark);
        let page = [kit.c.bg_base, kit.c.page];
        let accent_text = legible_on_all(accent, &page, AA);
        kit.c.bg_accent = legible_on_all(accent, &[kit.c.knob_on], AA_OUTLINE);
        kit.c.layer_04 = legible_on_all(kit.c.layer_04, &[kit.c.knob, page[0], page[1]], AA_OUTLINE);
        kit.c.icon_accent = accent;
        kit.c.border_active = accent;
        kit.c.text_accent = accent_text;
        kit.c.border_focus = legible_on_all(accent, &page, AA_OUTLINE);
        let hig = |pair: [&str; 2]| hex(pair[dark as usize]).unwrap_or(kit.c.text_base);
        let tint = |pair: [&str; 2]| {
            let base = hig(pair);
            let fill = mix_srgb(kit.c.bg_base, base, if dark { 0.24 } else { 0.14 });
            Tint {
                fill,
                text: legible_on_all(base, &[fill, page[0], page[1]], AA),
            }
        };
        let selected = TreeStyle::from_kit(&kit).selected;
        let tree_rows = [
            page[0],
            page[1],
            over_srgb(selected, page[0]),
            over_srgb(selected, page[1]),
        ];
        let table = TableStyle::from_kit(&kit);
        let rows = [
            kit.c.bg_base,
            over_srgb(table.stripe, kit.c.bg_base),
            over_srgb(table.selected, kit.c.bg_base),
            over_srgb(table.selected, over_srgb(table.stripe, kit.c.bg_base)),
        ];
        let cell = |c: Color| legible_on_all(c, &rows, AA);
        let plain = cell(kit.c.text_base);
        let types = TypeColors {
            number: plain,
            text: plain,
            bool: cell(hig(hig::PURPLE)),
            date_time: cell(hig(hig::TEAL)),
            json: cell(hig(hig::ORANGE)),
            binary: cell(hig(hig::GRAY)),
            uuid: cell(hig(hig::INDIGO)),
            enumeration: cell(hig(hig::PINK)),
            array: cell(hig(hig::ORANGE)),
            other: plain,
            null: cell(kit.c.text_muted),
            empty: cell(over_srgb(kit.c.text_faint, kit.c.bg_base)),
        };
        let ty = TypeScale {
            title: kit.ty.body_medium,
            body: kit.ty.ui,
            secondary: kit.ty.text_small,
            caption: kit.ty.caption(),
            mono: kit.ty.mono,
        };
        Theme {
            dark,
            accent,
            accent_text,
            faint_text: legible_on_all(over_srgb(kit.c.text_faint, kit.c.bg_base), &page, AA),
            row: RowColors {
                secondary: legible_on_all(kit.c.text_muted, &tree_rows, AA),
                danger: legible_on_all(kit.c.danger.icon, &tree_rows, AA),
            },
            change: ChangeColors {
                modified: tint(hig::YELLOW),
                inserted: tint(hig::GREEN),
                deleted: tint(hig::RED),
            },
            environment: EnvironmentColors {
                local: tint(hig::GRAY),
                development: tint(hig::GREEN),
                staging: tint(hig::ORANGE),
                production: tint(hig::RED),
            },
            types,
            space: SPACE,
            size: SIZE,
            radius: kit.radius,
            ty,
            kit,
        }
    }

    /// The opaque `fill` under the tint of a grid's selection.
    pub fn selected_over(&self, fill: Color) -> Color {
        over_srgb(TableStyle::from_kit(&self.kit).selected, fill)
    }

    /// The text of `tint` in a grid's cell, which has to read on its fill when that is selected too.
    pub fn cell_text(&self, tint: Tint) -> Color {
        legible_on_all(tint.text, &[tint.fill, self.selected_over(tint.fill)], AA)
    }

    /// The height of a grid row at `density`.
    pub fn row_height(&self, density: Density) -> f32 {
        match density {
            Density::Compact => self.size.grid_compact,
            Density::Regular => self.size.grid_regular,
        }
    }

    /// The SQL editor's face at `points`, its lines as far apart for their size as in `ty.mono`.
    pub fn editor_font(&self, points: f32) -> TextStyle {
        let mono = self.ty.mono;
        TextStyle {
            size: points,
            line_height: (mono.line_height / mono.size * points).round(),
            ..mono
        }
    }
}

fn encode(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn decode(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `t` of the way from `a` to `b` in sRGB, as the window blends: an opaque colour.
fn mix_srgb(a: Color, b: Color, t: f32) -> Color {
    let m = |x: f32, y: f32| decode(encode(x) + (encode(y) - encode(x)) * t);
    Color {
        r: m(a.r, b.r),
        g: m(a.g, b.g),
        b: m(a.b, b.b),
        a: 1.0,
    }
}

/// `top` laid over opaque `bottom` in sRGB, as the window blends.
pub(super) fn over_srgb(top: Color, bottom: Color) -> Color {
    mix_srgb(bottom, Color { a: 1.0, ..top }, top.a.clamp(0.0, 1.0))
}

#[cfg(test)]
#[path = "theme_tests.rs"]
pub mod tests;
