//! What a commit shows: the line that says how it goes, and the sheets with the SQL to send and with
//! the changes to discard. The owner of the changes gives each a name, which their element keys start
//! with, and the functions their buttons call.

use rune::{El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, Dialog, Spinner};

use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::TabAt;

use super::Preview;

const PREVIEW_WIDTH: f32 = 640.0;
const PREVIEW_HEIGHT: f32 = 460.0;
const DISCARD_WIDTH: f32 = 480.0;
const DISCARD_HEIGHT: f32 = 400.0;
/// The most the strip grows to, so a long answer of the server leaves what is above it on screen.
const STRIP_HEIGHT: f32 = 120.0;

/// The line that says how the commit in flight or the last one goes, with what can be done about it.
pub struct Strip {
    pub name: &'static str,
    pub line: String,
    pub details: Vec<String>,
    pub is_waiting: bool,
    pub buttons: Vec<El>,
    /// Whether the buttons need a line of their own.
    pub is_crowded: bool,
}

impl Strip {
    pub fn build(self, t: &Theme) -> El {
        let name = self.name;
        let sign = if self.is_waiting {
            Spinner::new().size(t.size.icon).build(&t.kit)
        } else {
            Icon::Warning.view(t)
        };
        let said = text(self.line)
            .key(format!("{name}-line"))
            .font(t.ty.secondary)
            .color(t.kit.c.text_base)
            .wrap()
            .selectable(true);
        let details = self.details.into_iter().map(|detail| {
            text(detail)
                .font(t.ty.secondary)
                .color(t.kit.c.text_muted)
                .wrap()
                .selectable(true)
        });
        let buttons = row().gap(t.space.xs).center_y().children(self.buttons);
        let lines = col()
            .key(format!("{name}-lines"))
            .w_full()
            .gap(t.space.xxs)
            .child(said)
            .children(details);
        let words = col()
            .key(format!("{name}-words"))
            .grow(1.0)
            .min_w(0.0)
            .shrink()
            .max_h(STRIP_HEIGHT)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(lines);
        let line = row().w_full().gap(t.space.sm).center_y().child(sign).child(words);
        let strip = col()
            .key(format!("{name}-strip"))
            .w_full()
            .px(t.space.lg)
            .py(t.space.xs)
            .gap(t.space.xs);
        if self.is_crowded {
            strip.child(line).child(row().w_full().justify_end().child(buttons))
        } else {
            strip.child(line.child(buttons))
        }
    }
}

/// A button of a sheet.
pub fn button(
    key: impl Into<String>,
    title: &str,
    variant: ButtonVariant,
    t: &Theme,
    press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    Button::new(title)
        .variant(variant)
        .on_press(press)
        .build(&t.kit)
        .key(key.into())
}

/// The statements a commit would run, to read and copy before they are sent.
pub struct PreviewSheet {
    pub name: &'static str,
    pub title: &'static str,
    /// What the commit does beyond its own statements, as a sentence.
    pub also: Option<String>,
    pub at: TabAt,
    /// Finds the preview that is open in the tab.
    pub find: fn(&mut AppState, TabAt) -> Option<&mut Preview>,
    pub close: fn(&mut AppState, TabAt),
    /// Sends the statements, once the sheet is closed.
    pub commit: fn(&mut AppState, TabAt, &mut Tx),
}

impl PreviewSheet {
    pub fn show(self, preview: &Preview, t: &Theme, layer: &mut Vec<El>) {
        let PreviewSheet {
            name,
            title,
            also,
            at,
            find,
            close,
            commit,
        } = self;
        let count = preview.statements;
        let s = if count == 1 { "" } else { "s" };
        let mut what = format!("{count} statement{s} in one transaction. Nothing is sent until you commit.");
        if preview.shown < count {
            what = format!("{what} The first {} are shown; Copy takes all of them.", preview.shown);
        }
        if let Some(also) = also {
            what = format!("{what} {also}");
        }
        let sql = CodeEditor::new(&preview.text)
            .language("sql")
            .label("SQL of the changes")
            .read_only(true)
            .on_edit_opt(move |s: &mut AppState| find(s, at).map(|preview| &mut preview.text))
            .build(&t.kit)
            .key(format!("{name}/sql"))
            .w_full()
            .grow(1.0)
            .min_h(0.0);
        let copy = button(
            format!("{name}/copy"),
            "Copy",
            ButtonVariant::Outline,
            t,
            move |s, tx| {
                if let Some(preview) = find(s, at) {
                    tx.copy(preview.sql.clone());
                }
            },
        );
        let cancel = button(
            format!("{name}/cancel"),
            "Cancel",
            ButtonVariant::Ghost,
            t,
            move |s, _| close(s, at),
        );
        let send = button(
            format!("{name}/commit"),
            "Commit",
            ButtonVariant::Submit,
            t,
            move |s, tx| {
                close(s, at);
                commit(s, at, tx);
            },
        );
        Dialog::new(format!("{name}-changes"), title)
            .open(true)
            .description(what)
            .width(PREVIEW_WIDTH)
            .height(PREVIEW_HEIGHT)
            .on_close_tx(move |s: &mut AppState, _: &mut Tx| close(s, at))
            .child(sql)
            .footer(
                row()
                    .w_full()
                    .gap(t.space.md)
                    .child(copy)
                    .child(row().grow(1.0))
                    .child(cancel)
                    .child(send),
            )
            .build(&t.kit, layer);
    }
}

/// Something staged, as the discard sheet lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Names it among the others for as long as it is staged.
    pub id: u64,
    pub name: String,
    /// Where it is, when it is not on screen.
    pub place: Option<&'static str>,
    /// What is staged on it, a line for each change.
    pub what: Vec<String>,
}

/// The staged changes, listed before they are dropped. Each can be taken back by itself.
pub struct DiscardSheet {
    pub name: &'static str,
    pub title: String,
    pub description: &'static str,
    /// Why the last one could not be taken back.
    pub error: Option<String>,
    pub items: Vec<Item>,
    /// What to say of those that are not listed.
    pub more: Option<String>,
    /// Whether nothing can be taken back by itself now.
    pub is_locked: bool,
    pub at: TabAt,
    /// Takes back the item with this id and says so aloud. Returns whether the sheet is still open.
    pub revert: fn(&mut AppState, TabAt, u64, &mut Tx) -> Option<bool>,
    pub close: fn(&mut AppState, TabAt),
    pub discard: fn(&mut AppState, TabAt, &mut Tx),
}

impl DiscardSheet {
    fn item(&self, item: Item, t: &Theme) -> El {
        let (list, at, revert) = (self.name, self.at, self.revert);
        let Item { id, name, place, what } = item;
        let place = place.map(|place| text(place).font(t.ty.caption).color(t.kit.c.text_muted));
        let lines = what
            .into_iter()
            .map(|line| text(line).font(t.ty.caption).color(t.kit.c.text_muted).wrap());
        let back = Button::new("Revert")
            .variant(ButtonVariant::Ghost)
            .disabled(self.is_locked)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if revert(s, at, id, tx) == Some(true) {
                    tx.focus(format!("{list}/cancel"), false);
                }
            })
            .build(&t.kit)
            .label(format!("Revert {name}"))
            .key(format!("{list}/revert-{id}"));
        let called = row()
            .gap(t.space.sm)
            .center_y()
            .child(text(name).font(t.ty.body).color(t.kit.c.text_base).wrap())
            .children(place);
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .shrink()
            .gap(t.space.xxs)
            .child(called)
            .children(lines);
        row()
            .key(format!("{list}/row-{id}"))
            .role("listitem")
            .w_full()
            .gap(t.space.md)
            .center_y()
            .child(words)
            .child(back)
    }

    pub fn show(mut self, t: &Theme, layer: &mut Vec<El>) {
        let (name, at, close, discard) = (self.name, self.at, self.close, self.discard);
        let items = std::mem::take(&mut self.items);
        let lines: Vec<El> = items.into_iter().map(|item| self.item(item, t)).collect();
        let refused = self.error.map(|why| {
            text(why)
                .key(format!("{name}/error"))
                .font(t.ty.secondary)
                .color(t.kit.c.text_base)
                .wrap()
        });
        let more = self
            .more
            .map(|more| text(more).font(t.ty.caption).color(t.kit.c.text_muted));
        let list = col()
            .key(format!("{name}/rows"))
            .role("list")
            .w_full()
            .gap(t.space.md)
            .children(refused)
            .children(lines)
            .children(more);
        let cancel = button(
            format!("{name}/cancel"),
            "Cancel",
            ButtonVariant::Ghost,
            t,
            move |s, _| close(s, at),
        );
        let drop_all = button(
            format!("{name}/all"),
            "Discard All",
            ButtonVariant::Danger,
            t,
            move |s, tx| discard(s, at, tx),
        );
        Dialog::new(format!("{name}-changes"), self.title)
            .open(true)
            .description(self.description)
            .width(DISCARD_WIDTH)
            .height(DISCARD_HEIGHT)
            .body_padded(true)
            .body_scrollable(true)
            .on_close_tx(move |s: &mut AppState, _: &mut Tx| close(s, at))
            .child(list)
            .footer(
                row()
                    .w_full()
                    .gap(t.space.md)
                    .justify_end()
                    .child(cancel.default_button())
                    .child(drop_all),
            )
            .build(&t.kit, layer);
    }
}
