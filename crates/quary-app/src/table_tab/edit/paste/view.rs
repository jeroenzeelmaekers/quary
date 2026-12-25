//! Reading the clipboard for a paste, and the sheets that say what is wrong with it or ask first.

use quary_core::grid::thousands;
use quary_core::pasted::{PasteError, Reading};
use rune::{El, KeyEvent, LiveRegion, Tx, col, row, text};
use rune_kit::{ButtonVariant, Dialog};

use crate::commands;
use crate::commit::button;
use crate::grid;
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::table_tab::commands::on_rows;
use crate::table_tab::edit::{ADD, after_edits};
use crate::ui::Theme;
use crate::workspace::{Tab, TabAt};

use super::{Commas, Faults, On, Plan, Sheet, Split, TableTab, Target, counted};

const WIDTH: f32 = 460.0;
const TABLE: &[u8] = b"<table";

fn table_mut(s: &mut AppState, at: TabAt) -> Option<&mut TableTab> {
    s.tab_mut(at).and_then(Tab::as_table_mut)
}

/// Pastes what is on the clipboard over the selected cells of the table tab at `at`. `false` when the
/// tab is no table or nothing is selected in it. A key held down pastes once.
pub fn paste(s: &mut AppState, at: TabAt, tx: &mut Tx) -> bool {
    let Some(table) = table_mut(s, at).filter(|table| table.ui.selection().is_some()) else {
        return false;
    };
    if tx.key_repeat() {
        return true;
    }
    let target = match table.paste_target() {
        Ok(target) => target,
        Err(why) => {
            tx.announce(why, LiveRegion::Polite);
            after_edits(s, tx);
            return true;
        }
    };
    tx.read_clipboard_format(grid::CELLS, move |s: &mut AppState, bytes, tx| {
        match bytes.as_deref().and_then(grid::read_cells) {
            Some(block) => arrived(s, at, target, block, tx),
            None => tx.read_clipboard(move |s: &mut AppState, content, tx| {
                let reading = Reading::of(content.text(), content.html().is_some_and(holds_table));
                arrived(s, at, target, reading, tx);
            }),
        }
    });
    true
}

/// Whether `html` is a table, as of cells copied in a spreadsheet.
fn holds_table(html: &str) -> bool {
    html.as_bytes()
        .windows(TABLE.len())
        .any(|part| part.eq_ignore_ascii_case(TABLE))
}

/// The table tab in front of the window, when its page can take new rows and shows none.
fn without_rows(s: &AppState) -> Option<&TableTab> {
    on_rows(s).filter(|table| table.error().is_none() && !table.is_loading() && table.grid.is_empty())
}

/// What to do before a paste when the table in front has no rows to paste over.
pub fn needs_a_row(s: &AppState) -> Option<String> {
    let table = without_rows(s)?;
    Some(match table.staging() {
        Err(why) => why,
        Ok(_) => match commands::shortcut(s, ADD) {
            keys if keys.is_empty() => "Add a row first, then paste".to_owned(),
            keys => format!("Add a row first ({keys}), then paste"),
        },
    })
}

/// Takes ⌘V when the table in front has no cells to paste over, and says why. A grid with cells has
/// the key before this.
pub fn key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let is_paste = ev.is_command('v') && !ev.mods.shift && !ev.mods.alt;
    if !is_paste || tx.text_focused() {
        return false;
    }
    if s.current().is_none_or(|w| w.has_overlay()) {
        return false;
    }
    let Some(why) = needs_a_row(s) else { return false };
    if let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) {
        tx.announce(table.refuse(On::Left, why), LiveRegion::Polite);
    }
    true
}

fn arrived(s: &mut AppState, at: TabAt, target: Target, reading: Result<Reading, PasteError>, tx: &mut Tx) {
    let Some(table) = table_mut(s, at) else { return };
    if let Some(said) = table.paste(target, reading).unwrap_or_else(Some) {
        tx.announce(said, LiveRegion::Polite);
        after_edits(s, tx);
    }
}

fn close(s: &mut AppState, at: TabAt, tx: &mut Tx) {
    if let Some(table) = table_mut(s, at) {
        table.close_paste();
    }
    after_edits(s, tx);
    tx.focus_when_shown(GRID, false);
}

fn confirm(s: &mut AppState, at: TabAt, tx: &mut Tx) {
    let Some(pasted) = table_mut(s, at).and_then(TableTab::confirm_paste) else {
        return;
    };
    tx.announce(pasted.unwrap_or_else(|why| why), LiveRegion::Polite);
    after_edits(s, tx);
    tx.focus_when_shown(GRID, false);
}

fn split(s: &mut AppState, at: TabAt, split: Split, tx: &mut Tx) {
    let Some(pasted) = table_mut(s, at).and_then(|table| table.split_paste(split)) else {
        return;
    };
    if let Some(said) = pasted.unwrap_or_else(Some) {
        tx.announce(said, LiveRegion::Polite);
        after_edits(s, tx);
    }
    if table_mut(s, at).is_some_and(|table| !table.has_paste_sheet()) {
        tx.focus_when_shown(GRID, false);
    }
}

/// The sheet a paste left open over the table tab at `at`, if any, into `layer`.
pub fn sheet(tt: &TableTab, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    match &tt.edits.paste {
        Some(Sheet::Refused(faults)) => show_refused(faults, at, t, layer),
        Some(Sheet::Splitting(commas)) => show_splitting(commas, at, t, layer),
        Some(Sheet::Adding(plan)) => show_adding(plan, at, t, layer),
        None => {}
    }
}

fn show_refused(faults: &Faults, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let more = faults.count - faults.listed.len();
    let rest = (more > 0).then(|| {
        format!(
            "And {} more problem{}",
            thousands(more as u64),
            if more == 1 { "" } else { "s" }
        )
    });
    let lines = faults.listed.iter().cloned().chain(rest);
    let lines = lines.enumerate().map(|(i, line)| {
        row()
            .key(format!("paste/fault-{i}"))
            .role("listitem")
            .w_full()
            .child(text(line).font(t.ty.body).color(t.kit.c.text_base).wrap())
    });
    let list = col()
        .key("paste/faults")
        .role("list")
        .w_full()
        .gap(t.space.xs)
        .children(lines);
    let ok = button("paste/close", "OK", ButtonVariant::Submit, t, move |s, tx| {
        close(s, at, tx);
    });
    Dialog::new("paste-refused", "Nothing was pasted")
        .open(true)
        .description("The cells are as they were. Correct this first, then paste again.")
        .width(WIDTH)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| close(s, at, tx))
        .child(list)
        .footer(row().w_full().justify_end().child(ok.default_button()))
        .build(&t.kit, layer);
}

fn show_splitting(commas: &Commas, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let one = "As one column, each line is a value with its commas.";
    let (title, what) = match &commas.csv {
        Ok(csv) => (
            format!("Paste as 1 column or {}?", csv.columns()),
            format!("The text can be read in two ways. {one} As CSV, the commas separate the values."),
        ),
        Err(fault) => (
            "Paste as 1 column?".to_owned(),
            format!("The text cannot be pasted as CSV. {fault}. {one}"),
        ),
    };
    let cancel = button("paste/cancel", "Cancel", ButtonVariant::Ghost, t, move |s, tx| {
        close(s, at, tx);
    });
    let csv = commas.csv.as_ref().ok().map(|csv| {
        let title = counted(csv.columns(), "Column");
        button("paste/csv", &title, ButtonVariant::Outline, t, move |s, tx| {
            split(s, at, Split::Csv, tx);
        })
    });
    let lines = button("paste/lines", "1 Column", ButtonVariant::Submit, t, move |s, tx| {
        split(s, at, Split::Lines, tx);
    });
    Dialog::new("paste-splitting", title)
        .open(true)
        .description(what)
        .width(WIDTH)
        .fit()
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| close(s, at, tx))
        .footer(
            row()
                .w_full()
                .gap(t.space.md)
                .justify_end()
                .child(cancel)
                .children(csv)
                .child(lines.default_button()),
        )
        .build(&t.kit, layer);
}

fn show_adding(plan: &Plan, at: TabAt, t: &Theme, layer: &mut Vec<El>) {
    let fitting = plan.rows.len() - plan.added;
    let added = counted(plan.added, "new row");
    let fit = if fitting == 1 { "fits" } else { "fit" };
    let mut what = format!(
        "{fitting} of the {} on the clipboard {fit} on the page from the selected cell on. The rest is added as {added}.",
        counted(plan.rows.len(), "row"),
    );
    if plan.goes_on {
        what = format!("{what} The rows of the next page are not changed.");
    }
    let cancel = button("paste/cancel", "Cancel", ButtonVariant::Ghost, t, move |s, tx| {
        close(s, at, tx);
    });
    let title = format!("Paste and Add {}", if plan.added == 1 { "Row" } else { "Rows" });
    let paste = button("paste/confirm", &title, ButtonVariant::Submit, t, move |s, tx| {
        confirm(s, at, tx);
    });
    Dialog::new("paste-adding", format!("Add {added}?"))
        .open(true)
        .description(format!("{what} Nothing is sent until you commit."))
        .width(WIDTH)
        .fit()
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| close(s, at, tx))
        .footer(
            row()
                .w_full()
                .gap(t.space.md)
                .justify_end()
                .child(cancel)
                .child(paste.default_button()),
        )
        .build(&t.kit, layer);
}
