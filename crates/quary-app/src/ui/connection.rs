//! What marks a connection wherever it is named: its colour and its environment.

use quary_core::connection::Environment;
use rune::{El, color::hex, el, icon, row, text};

use super::Theme;
use super::icons::Icon;

/// The environment's name on its tint.
pub fn environment_tag(environment: Environment, t: &Theme) -> El {
    let tint = t.environment.of(environment);
    row()
        .key("environment")
        .h(18.0)
        .px(t.space.sm)
        .center_y()
        .radius(t.radius.sm)
        .fill(tint.fill)
        .child(text(environment.label()).font(t.ty.caption).color(tint.text))
}

/// The database icon, in the connection's own `colour` when it has one.
pub fn mark(colour: Option<&str>, t: &Theme) -> El {
    let colour = colour.and_then(hex);
    let glyph = icon(Icon::Database.svg(), t.size.icon).color(colour.unwrap_or(t.kit.c.icon_muted));
    match colour {
        Some(colour) => row()
            .key("colour")
            .size(t.size.icon, t.size.icon)
            .center()
            .child(glyph)
            .child(el().absolute(11.0, 11.0).size(6.0, 6.0).radius(3.0).fill(colour)),
        None => glyph,
    }
}
