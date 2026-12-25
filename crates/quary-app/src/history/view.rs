//! The history panel as drawn: the search field, the entries under their days, the switch that
//! stops recording and the button that clears everything.

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Chord, El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx, col, row, text};
use rune_kit::shell::SidebarRow;
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, ScrollBar, Switch, TextInput};

use crate::commands;
use crate::state::AppState;
use crate::ui::icons::Icon;
use crate::ui::{Theme, rule};
use crate::workspace::{Workspace, WorkspaceId};

use super::commands::{CLEAR, DELETE, INSERT, OPEN, RECORD, context_menu};
use super::journal::Keeping;
use super::listing::{Item, Line, Listing};
use super::{LIST, Panel, SEARCH, listing};

/// Opens the current entry in a new tab, where the query's Run would otherwise take the keys.
const OPEN_KEYS: &str = "mod+enter";
/// Deletes the chosen entry while the search is empty, where the keys would edit nothing. Holding
/// them down, as when clearing the search, deletes nothing.
const DELETE_KEYS: &str = "mod+backspace";
const ROW_HEIGHT: f32 = 40.0;
const CONFIRM_WIDTH: f32 = 340.0;

/// What a key in the search field does to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKey {
    Step(isize),
    Insert,
    ClearSearch,
    Close,
}

fn list_key(ev: &KeyEvent, searching: bool) -> Option<ListKey> {
    let m = ev.mods;
    if m.shift || m.cmd || m.alt || m.ctrl {
        return None;
    }
    match ev.key {
        Key::Up => Some(ListKey::Step(-1)),
        Key::Down => Some(ListKey::Step(1)),
        Key::Enter => Some(ListKey::Insert),
        Key::Escape if searching => Some(ListKey::ClearSearch),
        Key::Escape => Some(ListKey::Close),
        _ => None,
    }
}

pub(super) fn on_key(s: &mut AppState, id: WorkspaceId, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let is = |keys: &str, tx: &Tx| Chord::parse(keys).is_ok_and(|chord| chord.matches_tx(ev, tx));
    let Some(w) = s.workspace_mut(id) else { return false };
    let searching = !w.history.search.text.is_empty();
    if is(OPEN_KEYS, tx) {
        commands::press(s, OPEN, tx);
        return true;
    }
    if !searching && is(DELETE_KEYS, tx) {
        if w.history.is_chosen() && !tx.key_repeat() {
            commands::press(s, DELETE, tx);
        }
        return true;
    }
    match list_key(ev, searching) {
        Some(ListKey::Step(offset)) => w.history.step(offset, tx),
        Some(ListKey::Insert) => {
            commands::press(s, INSERT, tx);
        }
        Some(ListKey::ClearSearch) => w.history.clear_search(tx),
        Some(ListKey::Close) => w.toggle_history(tx),
        None => return false,
    }
    true
}

/// The panel of `w`, empty while it is closed.
pub fn view(s: &AppState, w: &Workspace, t: &Theme) -> El {
    let panel = &w.history;
    let page = col()
        .key("history")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT);
    if !panel.pane.is_open() {
        panel.forget_listing();
        return page;
    }
    let listing = panel.listing();
    let body = if listing.ids.is_empty() {
        empty(panel, t)
    } else {
        list(w.id, listing, panel.current(), t)
    };
    page.child(search(w, t))
        .children(notice(panel, t))
        .child(body)
        .child(rule(t))
        .child(footer(s, panel, t))
}

fn search(w: &Workspace, t: &Theme) -> El {
    let id = w.id;
    let mut field = TextInput::new(&w.history.search)
        .placeholder("Search History")
        .label("Search history")
        .leading_icon(Icon::Search.svg())
        .active_descendant(w.history.current().map(listing::entry_key))
        .width(None);
    if !w.history.search.text.is_empty() {
        field = field.clear_button();
    }
    let field = field
        .on_edit_opt(move |s: &mut AppState| s.workspace_mut(id).map(|w| &mut w.history.search))
        .on_change(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                w.history.searched(tx);
            }
        })
        .on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| on_key(s, id, ev, tx))
        .build(&t.kit)
        .key(SEARCH);
    col().key("history-header").w_full().padding(t.space.md).child(field)
}

fn notice(panel: &Panel, t: &Theme) -> Option<El> {
    let notice = panel.journal.lock().notice.clone()?;
    Some(
        col().w_full().px(t.space.lg).pb(t.space.md).child(
            text(notice)
                .key("history-notice")
                .font(t.ty.caption)
                .color(t.kit.c.danger.fg)
                .wrap()
                .selectable(true),
        ),
    )
}

/// What stands in for a list with nothing in it.
fn empty(panel: &Panel, t: &Theme) -> El {
    let (keeping, recording, unread) = {
        let shared = panel.journal.lock();
        let unread = shared.ledger.history().is_empty() && !shared.ledger.is_empty();
        (shared.keeping, shared.recording, unread)
    };
    let (title, detail) = if keeping == Keeping::Loading {
        ("Loading…", None)
    } else if !panel.query().is_empty() {
        (
            "No Matches",
            Some(format!("No statement contains “{}”.", panel.query())),
        )
    } else if unread {
        (
            "Nothing to Show",
            Some("This version of Quary cannot read what the history file holds. Clear… deletes it.".to_owned()),
        )
    } else if !recording {
        (
            "History Is Off",
            Some("Statements run here are not recorded.".to_owned()),
        )
    } else {
        let kept = match keeping {
            Keeping::InMemory => " They are kept only until this window closes.",
            _ => "",
        };
        (
            "No History Yet",
            Some(format!("The statements a query tab runs are listed here.{kept}")),
        )
    };
    let mut message = col()
        .key("history-message")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .gap(t.space.xs)
        .py(t.space.xl)
        .px(t.space.lg)
        .child(text(title).font(t.ty.body).color(t.kit.c.text_muted));
    if let Some(detail) = detail {
        message = message.child(text(detail).font(t.ty.caption).color(t.faint_text).wrap());
    }
    message
}

/// What a row of the list draws with, kept by the closure that builds the rows in view.
struct RowStyle {
    kit: Kit,
    mono: rune::TextStyle,
    caption: rune::TextStyle,
    faint: rune::Color,
    failed: rune::Color,
}

fn list(id: WorkspaceId, listing: Arc<Listing>, current: Option<u64>, t: &Theme) -> El {
    let style = RowStyle {
        kit: t.kit.clone(),
        mono: t.ty.mono,
        caption: t.ty.caption,
        faint: t.faint_text,
        failed: t.kit.c.danger.fg,
    };
    let version = listing.version;
    let keys = Arc::clone(&listing);
    let rows = col()
        .key("history-rows")
        .role("list")
        .label("Query history")
        .w_full()
        .px(t.space.md)
        .pb(t.space.md)
        .growth(GrowthSpec::default())
        .virtual_rows(
            listing.lines.len(),
            ROW_HEIGHT,
            move |_: &AppState, index| Cow::Owned(keys.lines.get(index).map(Line::key).unwrap_or_default()),
            move |_: &AppState, index| match listing.lines.get(index) {
                Some(Line::Day { title, .. }) => day(title, &style),
                Some(Line::Entry(item)) => entry(id, item, current == Some(item.id), &style),
                None => col(),
            },
        )
        .virtual_rows_version(version);
    col()
        .key(LIST)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(rows)
        .scroll_bar(&t.kit)
}

fn day(title: &str, style: &RowStyle) -> El {
    row()
        .w_full()
        .px(8.0)
        .pt(8.0)
        .pb(4.0)
        .child(text(title.to_owned()).font(style.caption).color(style.faint).truncate())
}

fn entry(id: WorkspaceId, item: &Item, current: bool, style: &RowStyle) -> El {
    let entry = item.id;
    let select = move |s: &mut AppState| {
        if let Some(w) = s.workspace_mut(id) {
            w.history.selected = Some(entry);
        }
    };
    SidebarRow::new(item.summary.clone())
        .subtitle(item.detail.clone())
        .detail(item.time.clone())
        .title_style(style.mono)
        .subtitle_color(if item.failed { style.failed } else { style.faint })
        .height(ROW_HEIGHT)
        .selected(current)
        .select_only()
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            select(s);
            tx.focus(SEARCH, false);
        })
        .on_double_click(move |s: &mut AppState, tx: &mut Tx| {
            select(s);
            commands::press(s, INSERT, tx);
        })
        .build(&style.kit)
        .on_secondary_press(move |s: &mut AppState, at, tx: &mut Tx| {
            crate::windows::adopt(s, tx);
            select(s);
            tx.popup_menu(context_menu(s), at, |s: &mut AppState, picked, tx| {
                if let Some(picked) = picked {
                    commands::press(s, picked, tx);
                }
            });
        })
}

fn footer(s: &AppState, panel: &Panel, t: &Theme) -> El {
    let record = Switch::new(panel.journal.is_recording())
        .label("Record history")
        .on_toggle_tx(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, RECORD, tx);
        })
        .build(&t.kit)
        .key("history-record");
    let clear = Button::new("Clear…")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(!commands::is_enabled(s, CLEAR))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, CLEAR, tx);
        })
        .build(&t.kit)
        .key("history-clear");
    row()
        .key("history-footer")
        .w_full()
        .px(t.space.lg)
        .py(t.space.sm)
        .center_y()
        .justify_between()
        .child(record)
        .child(clear)
}

/// Asks whether to clear the whole history, into `layer`.
pub fn confirm(w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    let id = w.id;
    let keep = move |s: &mut AppState| {
        if let Some(w) = s.workspace_mut(id) {
            w.history.keep_entries();
        }
    };
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .on_press(keep)
        .build(&t.kit)
        .key("history-clear/cancel");
    let clear = Button::new("Clear History")
        .variant(ButtonVariant::Danger)
        .on_press(move |s: &mut AppState| {
            if let Some(w) = s.workspace_mut(id) {
                w.history.clear();
            }
        })
        .build(&t.kit)
        .key("history-clear/confirm");
    Dialog::new("clear-history", "Clear the query history?")
        .open(w.history.is_clearing())
        .width(CONFIRM_WIDTH)
        .fit()
        .description("Every statement recorded for this connection is deleted. This cannot be undone.")
        .on_close(keep)
        .footer(row().w_full().gap(t.space.md).justify_end().child(cancel).child(clear))
        .build(&t.kit, layer);
}

#[cfg(test)]
mod tests {
    use rune::Mods;

    use super::*;

    fn key(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods::default(),
        }
    }

    #[test]
    fn arrows_step_return_inserts_and_escape_clears_before_it_closes() {
        for searching in [true, false] {
            assert_eq!(list_key(&key(Key::Up), searching), Some(ListKey::Step(-1)));
            assert_eq!(list_key(&key(Key::Down), searching), Some(ListKey::Step(1)));
            assert_eq!(list_key(&key(Key::Enter), searching), Some(ListKey::Insert));
            assert_eq!(list_key(&key(Key::Left), searching), None);
        }
        assert_eq!(list_key(&key(Key::Escape), true), Some(ListKey::ClearSearch));
        assert_eq!(list_key(&key(Key::Escape), false), Some(ListKey::Close));
    }

    #[test]
    fn a_key_with_a_modifier_is_left_to_the_field_and_the_shortcuts() {
        let mods = Mods {
            shift: true,
            ..Mods::default()
        };
        for key in [Key::Up, Key::Down, Key::Enter, Key::Escape] {
            assert_eq!(list_key(&KeyEvent { key, mods }, false), None);
        }
    }
}
