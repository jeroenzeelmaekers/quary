//! The sheets over the welcome window that pick what to export and settle an import, and the
//! line that says how either ended.

use quary_core::connection::{ConnectionConfig, ConnectionStore, Import, OnConflict, format_connection_url};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Dialog};

use crate::state::AppState;
use crate::ui::Theme;

const WIDTH: f32 = 480.0;

fn key(part: &str) -> String {
    format!("transfer/{part}")
}

fn cancel(t: &Theme) -> El {
    Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState| super::close(s))
        .build(&t.kit)
        .key(key("cancel"))
}

fn choice(config: &ConnectionConfig, ticked: bool, t: &Theme) -> El {
    let id = config.id.clone();
    Checkbox::new(ticked)
        .label(config.name.clone())
        .description(format_connection_url(config, None))
        .on_toggle(move |s: &mut AppState| super::toggle(s, &id))
        .build(&t.kit)
        .key(key(&format!("connection/{}", config.id)))
}

fn export(s: &AppState, store: &ConnectionStore, t: &Theme, layer: &mut Vec<El>) {
    let Some(ticked) = &s.welcome.transfer.export else {
        return;
    };
    let all = store.connections().len();
    let every = Checkbox::new(ticked.len() == all)
        .indeterminate(!ticked.is_empty() && ticked.len() < all)
        .label("All connections")
        .on_toggle(|s: &mut AppState| super::toggle_all(s))
        .build(&t.kit)
        .key(key("all"));
    let choices = store
        .connections()
        .iter()
        .map(|config| choice(config, ticked.contains(&config.id), t));
    let body = col().w_full().gap(t.space.md).child(every).children(choices);
    let export = Button::new("Export…")
        .variant(ButtonVariant::Submit)
        .disabled(ticked.is_empty())
        .on_press(|_: &mut AppState, tx: &mut Tx| super::choose_destination(tx))
        .build(&t.kit)
        .key(key("export"))
        .default_button();
    let footer = row()
        .w_full()
        .gap(t.space.md)
        .justify_end()
        .child(cancel(t))
        .child(export);
    Dialog::new(key("export-sheet"), "Export Connections")
        .open(true)
        .description("The file holds no passwords. Whoever imports it types their own.")
        .width(WIDTH)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
        .on_close(|s: &mut AppState| super::close(s))
        .build(&t.kit, layer);
}

fn answer(label: &str, variant: ButtonVariant, on_conflict: OnConflict, part: &str, t: &Theme) -> El {
    Button::new(label)
        .variant(variant)
        .on_press(move |s: &mut AppState| super::settle(s, on_conflict))
        .build(&t.kit)
        .key(key(part))
}

fn conflicts(import: &Import, store: &ConnectionStore, t: &Theme, layer: &mut Vec<El>) {
    let names = import.conflicts(store).map(|config| {
        let saved = store.connection(&config.id).map_or("", |saved| saved.name.as_str());
        let line = match saved == config.name {
            true => config.name.clone(),
            false => format!("{saved} (“{}” in the file)", config.name),
        };
        text(line).font(t.ty.body).truncate()
    });
    let effect = text(
        "Keep Both adds the file's under a new name. Replace takes the file's settings, and the \
         password saved for the connection then goes to the server the file names.",
    )
    .font(t.ty.secondary)
    .color(t.kit.c.text_muted)
    .wrap();
    let body = col()
        .w_full()
        .gap(t.space.md)
        .child(col().w_full().gap(t.space.xs).children(names))
        .child(effect);
    let footer = row()
        .w_full()
        .gap(t.space.md)
        .justify_end()
        .child(cancel(t))
        .child(answer(
            "Replace",
            ButtonVariant::Danger,
            OnConflict::Replace,
            "replace",
            t,
        ))
        .child(answer(
            "Keep Both",
            ButtonVariant::Outline,
            OnConflict::KeepBoth,
            "keep-both",
            t,
        ))
        .child(
            answer(
                "Keep Saved",
                ButtonVariant::Submit,
                OnConflict::KeepSaved,
                "keep-saved",
                t,
            )
            .default_button(),
        );
    Dialog::new(key("import-sheet"), "Some connections are already saved")
        .open(true)
        .description("The file has other settings for these connections:")
        .width(WIDTH)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
        .on_close(|s: &mut AppState| super::close(s))
        .build(&t.kit, layer);
}

/// The open sheet, if any, into `layer`.
pub fn view(s: &AppState, t: &Theme, layer: &mut Vec<El>) {
    let Some(store) = s.welcome.store() else { return };
    export(s, store, t, layer);
    if let Some(import) = &s.welcome.transfer.import {
        conflicts(import, store, t, layer);
    }
}

/// How the last export or import ended, until it is dismissed.
pub fn note(s: &AppState, t: &Theme) -> Option<El> {
    let note = s.welcome.transfer.note.as_ref()?;
    let colour = match note.failed {
        true => t.change.deleted.text,
        false => t.kit.c.text_muted,
    };
    let dismiss = Button::new("Dismiss")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState| s.welcome.transfer.note = None)
        .build(&t.kit);
    let line = text(note.text.clone())
        .font(t.ty.secondary)
        .color(colour)
        .wrap()
        .grow(1.0)
        .shrink();
    Some(
        row()
            .key(key("note"))
            .w_full()
            .gap(t.space.md)
            .center_y()
            .child(line)
            .child(dismiss),
    )
}
