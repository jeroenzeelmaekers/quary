//! The rows a settings pane is made of: what a setting is called and does on the left, the
//! control that changes it on the right.

use rune::{El, col, row, text};

use super::{Theme, rule};

/// One setting. The control carries `label` and `hint` as its own accessible label and
/// description, so VoiceOver reads the visible ones only through it.
pub fn setting(label: &str, hint: Option<&str>, control: El, t: &Theme) -> El {
    let mut said = col().grow(1.0).min_w(0.0).gap(t.space.xxs).child(
        text(label.to_owned())
            .font(t.ty.body)
            .color(t.kit.c.text_base)
            .wrap()
            .a11y_hidden(),
    );
    if let Some(hint) = hint {
        said = said.child(
            text(hint.to_owned())
                .font(t.ty.secondary)
                .color(t.faint_text)
                .wrap()
                .a11y_hidden(),
        );
    }
    row()
        .w_full()
        .gap(t.space.xl)
        .center_y()
        .child(said)
        .child(row().center_y().child(control))
}

/// The settings of a pane, a hairline between each two.
pub fn settings(rows: impl IntoIterator<Item = El>, t: &Theme) -> El {
    let mut out = col().w_full().gap(t.space.lg);
    for (at, row) in rows.into_iter().enumerate() {
        if at > 0 {
            out = out.child(rule(t));
        }
        out = out.child(row);
    }
    out
}
