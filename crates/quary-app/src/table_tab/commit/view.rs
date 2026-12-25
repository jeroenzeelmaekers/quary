//! What a table tab shows of its commits: the line over the bottom bar, and the sheets with the SQL
//! and with the edits to discard.

use rune::{El, LiveRegion, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, Dialog, Spinner};

use crate::commands;
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::edit::after_edits;
use crate::table_tab::structure::SHOW_DATA;
use crate::table_tab::view::command_button;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::{Tab, TabAt};

use super::commands::{COMPARE, DISCARD, KEEP_MINE, SHOW_REFUSED, STOP, USE_THEIRS, commit};
use super::{Preview, Sheet, StagedRow, rows_label};

const CANCEL_DISCARD: &str = "discard/cancel";
const PREVIEW_WIDTH: f32 = 640.0;
const PREVIEW_HEIGHT: f32 = 460.0;
const DISCARD_WIDTH: f32 = 480.0;
const DISCARD_HEIGHT: f32 = 400.0;
/// The most the strip grows to, so a long answer of the server leaves the rows on screen.
const STRIP_HEIGHT: f32 = 120.0;

fn table_mut(s: &mut AppState, at: TabAt) -> Option<&mut TableTab> {
    s.tab_mut(at).and_then(Tab::as_table_mut)
}

/// The line that says how the commit in flight or the last one goes, with what can be done about it.
/// That takes the rows, so on the structure side a button brings them back.
pub fn strip(s: &AppState, tt: &TableTab, t: &Theme) -> Option<El> {
    let line = tt.commit_line()?;
    let sign = if tt.waits_for_commit() {
        Spinner::new().size(t.size.icon).build(&t.kit)
    } else {
        Icon::Warning.view(t)
    };
    let said = text(line)
        .key("commit-line")
        .font(t.ty.secondary)
        .color(t.kit.c.text_base)
        .wrap()
        .selectable(true);
    let details = tt.problem().into_iter().flat_map(|problem| problem.details.clone());
    let details = tt.clash_lines().into_iter().chain(details).map(|detail| {
        text(detail)
            .font(t.ty.secondary)
            .color(t.kit.c.text_muted)
            .wrap()
            .selectable(true)
    });
    let button = |id, title: &str| command_button(s, id, title, t);
    let mut buttons = row().gap(t.space.xs).center_y();
    if tt.waits_for_commit() {
        let stop = button(STOP, "Stop");
        buttons = buttons.child(match commands::missing(s, STOP) {
            Some(why) => stop.help(why),
            None => stop,
        });
    }
    let on_structure = tt.shows_structure();
    if on_structure {
        buttons = buttons.child(button(SHOW_DATA, "Show Data"));
    }
    if !on_structure && tt.failed_place().is_some() {
        buttons = buttons.child(button(SHOW_REFUSED, "Show Row"));
    }
    if !on_structure && tt.can_keep_mine() {
        buttons = buttons.child(button(KEEP_MINE, "Keep My Edit"));
    }
    if !on_structure && tt.can_use_theirs() {
        buttons = buttons.child(button(USE_THEIRS, tt.theirs_title()));
    }
    if !on_structure && tt.can_compare() {
        buttons = buttons.child(button(COMPARE, "Compare Rows"));
    }
    if !on_structure && !tt.waits_for_commit() {
        buttons = buttons.child(button(DISCARD, "Discard…"));
    }
    let lines = col()
        .key("commit-lines")
        .w_full()
        .gap(t.space.xxs)
        .child(said)
        .children(details);
    let words = col()
        .key("commit-words")
        .grow(1.0)
        .min_w(0.0)
        .shrink()
        .max_h(STRIP_HEIGHT)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(lines);
    let line = row().w_full().gap(t.space.sm).center_y().child(sign).child(words);
    let strip = col()
        .key("commit-strip")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .gap(t.space.xs);
    Some(if !on_structure && tt.can_use_theirs() {
        strip.child(line).child(row().w_full().justify_end().child(buttons))
    } else {
        strip.child(line.child(buttons))
    })
}

fn close(s: &mut AppState, at: TabAt) {
    if let Some(table) = table_mut(s, at) {
        table.close_sheet();
    }
}

fn button(
    key: &'static str,
    title: &str,
    variant: ButtonVariant,
    t: &Theme,
    press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    Button::new(title)
        .variant(variant)
        .on_press(press)
        .build(&t.kit)
        .key(key)
}

/// The sheet open over the table tab at `at`, if any, into `layer`.
pub fn sheet(tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    match &tt.commits.sheet {
        Some(Sheet::Preview(preview)) => show_preview(preview, tt.deletes_also(), at, t, layer),
        Some(Sheet::Discard { error }) => show_discard(tt, error.as_deref(), at, t, layer),
        None => {}
    }
}

fn show_preview(preview: &Preview, also: Option<String>, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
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
        .on_edit_opt(move |s: &mut AppState| preview_text(s, at))
        .build(&t.kit)
        .key("preview/sql")
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    let copy = button("preview/copy", "Copy", ButtonVariant::Outline, t, move |s, tx| {
        if let Some(preview) = table_mut(s, at).and_then(TableTab::preview_mut) {
            tx.copy(preview.sql.clone());
        }
    });
    let cancel = button("preview/cancel", "Cancel", ButtonVariant::Ghost, t, move |s, _| {
        close(s, at)
    });
    let send = button("preview/commit", "Commit", ButtonVariant::Submit, t, move |s, tx| {
        close(s, at);
        commit(s, at, tx);
    });
    Dialog::new("preview-changes", "Preview Changes")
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

fn preview_text(s: &mut AppState, at: TabAt) -> Option<&mut TextEdit> {
    Some(&mut table_mut(s, at)?.preview_mut()?.text)
}

/// One row of the discard sheet: what it is called, where it is, what is staged, and a way back.
fn staged_row(at: TabAt, staged: StagedRow, is_locked: bool, t: &Theme) -> El {
    let StagedRow {
        id,
        row: of,
        name,
        is_here,
        what,
    } = staged;
    let place = (!is_here).then(|| text("Not on this page").font(t.ty.caption).color(t.kit.c.text_muted));
    let lines = what
        .into_iter()
        .map(|line| text(line).font(t.ty.caption).color(t.kit.c.text_muted).wrap());
    let revert = Button::new("Revert")
        .variant(ButtonVariant::Ghost)
        .disabled(is_locked)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let Some(table) = table_mut(s, at) else { return };
            tx.announce(table.revert_listed(&of), LiveRegion::Polite);
            if table.has_sheet() {
                tx.focus(CANCEL_DISCARD, false);
            }
            after_edits(s, tx);
        })
        .build(&t.kit)
        .label(format!("Revert {name}"))
        .key(format!("discard/revert-{id}"));
    row()
        .key(format!("discard/row-{id}"))
        .role("listitem")
        .w_full()
        .gap(t.space.md)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .gap(t.space.xxs)
                .child(
                    row()
                        .gap(t.space.sm)
                        .center_y()
                        .child(text(name).font(t.ty.body).color(t.kit.c.text_base).wrap())
                        .children(place),
                )
                .children(lines),
        )
        .child(revert)
}

fn show_discard(tt: &TableTab, error: Option<&str>, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let rows = tt.edited_rows();
    let listed = tt.listed_rows();
    let more = rows.saturating_sub(listed.len());
    let is_locked = tt.commits.locked().is_some();
    let title = if rows == 0 {
        "Discard the open edit?".to_owned()
    } else {
        format!("Discard the changes to {}?", rows_label(rows))
    };
    let what = if tt.is_commit_unconfirmed() {
        "The last commit may have saved them already. Discarding only drops them here and reads the page again."
    } else {
        "They were not committed and cannot be brought back. Revert takes back a single row."
    };
    let lines = listed.into_iter().map(|staged| staged_row(at, staged, is_locked, t));
    let refused = error.map(|why| {
        text(why.to_owned())
            .key("discard/error")
            .font(t.ty.secondary)
            .color(t.kit.c.text_base)
            .wrap()
    });
    let mut list = col()
        .key("discard/rows")
        .role("list")
        .w_full()
        .gap(t.space.md)
        .children(refused)
        .children(lines);
    if more > 0 {
        list = list.child(
            text(format!("And {} more", rows_label(more)))
                .font(t.ty.caption)
                .color(t.kit.c.text_muted),
        );
    }
    let cancel = button(CANCEL_DISCARD, "Cancel", ButtonVariant::Ghost, t, move |s, _| {
        close(s, at)
    });
    let drop_all = button("discard/all", "Discard All", ButtonVariant::Danger, t, move |s, tx| {
        if let Some(w) = s.workspace_mut(at.workspace) {
            w.table_do(at.tab, TableTab::discard);
        }
        after_edits(s, tx);
    });
    Dialog::new("discard-changes", title)
        .open(true)
        .description(what)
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
