use rune::SystemAccent;

use super::*;

/// The WCAG contrast ratio of `fg` over `bg`, each laid over the one beneath it in sRGB.
pub fn contrast(fg: Color, bg: Color) -> f32 {
    let bg = Color { a: 1.0, ..bg };
    let fg = over_srgb(fg, bg);
    let (hi, lo) = if fg.luminance() > bg.luminance() {
        (fg.luminance(), bg.luminance())
    } else {
        (bg.luminance(), fg.luminance())
    };
    (hi + 0.05) / (lo + 0.05)
}

fn themes() -> Vec<(String, Theme)> {
    let mut out = Vec::new();
    for dark in [false, true] {
        let scheme = if dark { "dark" } else { "light" };
        out.push((
            format!("{scheme} default"),
            Theme::new(dark, SystemAccent::DEFAULT.accent(dark)),
        ));
        for accent in Accent::ALL {
            if let Some(color) = accent_color(accent, dark) {
                out.push((format!("{scheme} {}", accent.label()), Theme::new(dark, color)));
            }
        }
    }
    out
}

fn text_pairs(t: &Theme) -> Vec<(String, Color, Color)> {
    let c = &t.kit.c;
    let page = [("bg_base", c.bg_base), ("page", c.page)];
    let table = TableStyle::from_kit(&t.kit);
    let rows = [
        ("bg_base", c.bg_base),
        ("stripe", over_srgb(table.stripe, c.bg_base)),
        ("selected", over_srgb(table.selected, c.bg_base)),
        (
            "selected stripe",
            over_srgb(table.selected, over_srgb(table.stripe, c.bg_base)),
        ),
    ];
    let mut pairs = Vec::new();
    let on_page = [
        ("text_base", c.text_base),
        ("text_muted", c.text_muted),
        ("danger", c.danger.icon),
        ("faint_text", t.faint_text),
        ("accent_text", t.accent_text),
    ];
    for (name, fg) in on_page {
        for (bg_name, bg) in page {
            pairs.push((format!("{name} on {bg_name}"), fg, bg));
        }
    }
    let selected = TreeStyle::from_kit(&t.kit).selected;
    let on_sidebar_rows = [("row.secondary", t.row.secondary), ("row.danger", t.row.danger)];
    for (name, fg) in on_sidebar_rows {
        for (bg_name, bg) in page {
            pairs.push((format!("{name} on {bg_name}"), fg, bg));
            pairs.push((
                format!("{name} on a selected row of {bg_name}"),
                fg,
                over_srgb(selected, bg),
            ));
        }
    }
    let tints = [
        ("modified", t.change.modified),
        ("inserted", t.change.inserted),
        ("deleted", t.change.deleted),
        ("local", t.environment.local),
        ("development", t.environment.development),
        ("staging", t.environment.staging),
        ("production", t.environment.production),
    ];
    for &(name, tint) in &tints {
        pairs.push((format!("{name} text on its fill"), tint.text, tint.fill));
        for (bg_name, bg) in page {
            pairs.push((format!("{name} text on {bg_name}"), tint.text, bg));
        }
    }
    for (name, tint) in &tints[..3] {
        let text = t.cell_text(*tint);
        pairs.push((format!("{name} cell on its fill"), text, tint.fill));
        pairs.push((
            format!("{name} cell on its selected fill"),
            text,
            t.selected_over(tint.fill),
        ));
    }
    let classes = [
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
    ];
    let cells = classes
        .map(|class| (format!("{class:?} cell"), t.types.of(class)))
        .into_iter()
        .chain([
            ("null cell".to_owned(), t.types.null),
            ("empty cell".to_owned(), t.types.empty),
        ]);
    for (name, fg) in cells {
        for (bg_name, bg) in rows {
            pairs.push((format!("{name} on {bg_name}"), fg, bg));
        }
    }
    pairs
}

#[test]
fn every_text_pair_meets_wcag_aa() {
    let mut short = Vec::new();
    for (theme, t) in themes() {
        for (pair, fg, bg) in text_pairs(&t) {
            let ratio = contrast(fg, bg);
            if ratio < AA {
                short.push(format!("{theme}: {pair} is {ratio:.2}:1"));
            }
        }
    }
    assert!(short.is_empty(), "under {AA}:1:\n{}", short.join("\n"));
}

#[test]
fn contrast_matches_the_wcag_extremes() {
    assert!((contrast(Color::BLACK, Color::WHITE) - 21.0).abs() < 0.01);
    assert!((contrast(Color::WHITE, Color::WHITE) - 1.0).abs() < 1e-6);
    assert!((contrast(Color::BLACK.alpha(0.0), Color::WHITE) - 1.0).abs() < 1e-6);
}

#[test]
fn contrast_of_a_known_grey_on_white() {
    let grey = hex("#767676").unwrap_or(Color::WHITE);
    assert!((contrast(grey, Color::WHITE) - 4.54).abs() < 0.01);
}

#[test]
fn the_theme_follows_the_appearance() {
    let accent = SystemAccent::DEFAULT.accent(false);
    assert!(!Theme::new(false, accent).dark);
    assert!(Theme::new(true, accent).dark);
    assert_ne!(
        Theme::new(false, accent).kit.c.bg_base,
        Theme::new(true, accent).kit.c.bg_base
    );
}

#[test]
fn the_kit_is_the_neutral_kit_for_the_appearance() {
    for dark in [false, true] {
        let t = Theme::new(dark, SystemAccent::DEFAULT.accent(dark));
        let neutral = Kit::neutral(dark);
        assert_eq!(t.kit.c.bg_base, neutral.c.bg_base);
        assert_eq!(t.kit.c.text_muted, neutral.c.text_muted);
        assert_eq!(t.radius, neutral.radius);
        assert_eq!(t.ty.title, neutral.ty.body_medium);
    }
}

#[test]
fn the_accent_is_the_system_accent() {
    let accent = hex("#f7821b").unwrap_or(Color::BLACK);
    assert_eq!(Theme::new(false, accent).accent, accent);
}

#[test]
fn every_accent_but_the_system_s_has_its_own_colour() {
    for dark in [false, true] {
        assert_eq!(accent_color(Accent::System, dark), None);
        let mut seen: Vec<Color> = Vec::new();
        for accent in Accent::ALL.into_iter().filter(|a| *a != Accent::System) {
            let color = accent_color(accent, dark).unwrap_or_else(|| panic!("{accent:?} has no colour"));
            assert!(!seen.contains(&color), "{accent:?} looks like another accent");
            seen.push(color);
        }
    }
}

#[test]
fn the_focus_ring_and_a_switch_s_knob_show_with_every_accent() {
    for (name, t) in themes() {
        let c = &t.kit.c;
        let knob = contrast(c.knob_on, c.bg_accent);
        assert!(knob >= AA_OUTLINE, "{name}: the knob is {knob:.2}:1");
        for bg in [c.bg_base, c.page] {
            let ratio = contrast(c.border_focus, bg);
            assert!(ratio >= AA_OUTLINE, "{name}: the focus ring is {ratio:.2}:1");
        }
    }
}

#[test]
fn a_switch_that_is_off_shows_on_the_page_and_its_knob_on_it() {
    for (name, t) in themes() {
        let c = &t.kit.c;
        for around in [c.knob, c.bg_base, c.page] {
            let ratio = contrast(c.layer_04, around);
            assert!(ratio >= AA_OUTLINE, "{name}: the switch is {ratio:.2}:1");
        }
    }
}

#[test]
fn an_accent_a_knob_shows_on_fills_a_control_as_it_is() {
    for dark in [false, true] {
        let t = Theme::new(dark, SystemAccent::DEFAULT.accent(dark));
        assert_eq!(t.kit.c.bg_accent, t.accent);
    }
}

#[test]
fn the_chosen_appearance_wins_over_the_system_s() {
    for system in [false, true] {
        assert_eq!(is_dark(Appearance::System, system), system);
        assert!(!is_dark(Appearance::Light, system));
        assert!(is_dark(Appearance::Dark, system));
    }
}

#[test]
fn the_editor_s_lines_grow_with_its_font() {
    let t = Theme::new(false, SystemAccent::DEFAULT.accent(false));
    let small = t.editor_font(12.0);
    assert_eq!((small.size, small.line_height), (t.ty.mono.size, t.ty.mono.line_height));
    let large = t.editor_font(24.0);
    assert_eq!((large.size, large.line_height), (24.0, 36.0));
    assert_eq!(large.family, t.ty.mono.family);
}

#[test]
fn grid_density_sets_the_row_height() {
    let t = Theme::new(false, SystemAccent::DEFAULT.accent(false));
    assert_eq!(t.row_height(Density::Compact), 22.0);
    assert_eq!(t.row_height(Density::Regular), 26.0);
}

#[test]
fn environments_and_changes_are_told_apart() {
    for (_, t) in themes() {
        let e = t.environment;
        let fills = [e.local, e.development, e.staging, e.production].map(|tint| tint.fill);
        for (i, a) in fills.iter().enumerate() {
            assert!(fills[i + 1..].iter().all(|b| b != a));
        }
        let c = t.change;
        assert_ne!(c.modified.fill, c.inserted.fill);
        assert_ne!(c.inserted.fill, c.deleted.fill);
        assert_eq!(e.of(Environment::Production), e.production);
    }
}

#[test]
fn null_reads_apart_from_text() {
    let t = Theme::new(false, SystemAccent::DEFAULT.accent(false));
    assert_ne!(t.types.null, t.types.of(TypeClass::Text));
}
