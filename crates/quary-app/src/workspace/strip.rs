//! The workspace's tab strip above the active tab, and the question a tab asks before it closes.

use rune::{Cx, El, Tx, row};
use rune_kit::shell::{TabDragState, TabItem, TabItemStatus, TabOrientation, TabOverflow, TabReorder, TabStrip};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, glyphs};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;

use super::commands::NEW;
use super::{Closing, Tab, Workspace, WorkspaceId};

const STRIP: &str = "tabs";
const PREVIEW_HELP: &str = "Preview: the next table you open takes its place. Double-click to keep it.";
const CONFIRM_WIDTH: f32 = 340.0;
/// Tabs share the strip down to a width that still shows their title, then it scrolls.
const OVERFLOW: TabOverflow = TabOverflow::ShrinkThenScroll {
    min_width: 120.0,
    max_width: 224.0,
    pinned_width: 36.0,
    fade_width: 24.0,
};

fn drag_mut(s: &mut AppState, id: WorkspaceId) -> &mut TabDragState {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => &mut workspace.tab_drag,
        None => &mut detached.tab_drag,
    }
}

fn closed(closing: Closing, tx: &mut Tx) {
    if closing == Closing::Empty {
        tx.close_window();
    }
}

fn status(tab: &Tab) -> Option<TabItemStatus> {
    if tab.is_running() {
        Some(TabItemStatus::Busy)
    } else if tab.is_dirty() {
        Some(TabItemStatus::Unread)
    } else {
        None
    }
}

/// The tabs of `w`: each with its kind's icon, its title and a dot while it holds unsaved SQL,
/// then the button that opens another.
pub fn view(s: &AppState, w: &Workspace, cx: &mut Cx<AppState>, t: &Theme) -> El {
    let k = &t.kit;
    let id = w.id;
    let keys: Vec<String> = w.tabs.iter().map(|tab| Tab::key(tab.id)).collect();
    let active = w.active_tab.map(Tab::key);
    let items = w.tabs.iter().zip(&keys).map(|(tab, key)| {
        let item = TabItem::new(key.as_str(), tab.title.as_str())
            .icon(tab.icon())
            .status(status(tab));
        if tab.is_preview() {
            item.help_detail(PREVIEW_HELP)
        } else {
            item
        }
    });
    let add = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .label("New Tab")
        .disabled(!commands::is_enabled(s, NEW))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, NEW, tx);
        })
        .build(k)
        .key("new-tab");
    let strip = TabStrip::new(STRIP, TabOrientation::Horizontal)
        .tabs(items)
        .active(active.as_deref())
        .viewport_width(cx.layout_size(STRIP).map(|size| size[0]))
        .overflow(OVERFLOW)
        .drag_state(&w.tab_drag, move |s: &mut AppState| drag_mut(s, id))
        .trailing_action(add)
        .fill(k.c.bg_base)
        .label("Tabs")
        .on_select(move |s: &mut AppState, key: &str, _: &mut Tx| {
            if let (Some(w), Some(tab)) = (s.workspace_mut(id), Tab::parse_key(key)) {
                w.select(tab);
            }
        })
        .on_double_click(move |s: &mut AppState, key: &str, _: &mut Tx| {
            if let (Some(w), Some(tab)) = (s.workspace_mut(id), Tab::parse_key(key)) {
                w.keep_tab(tab);
            }
        })
        .on_close(move |s: &mut AppState, key: &str, tx: &mut Tx| {
            if let (Some(w), Some(tab)) = (s.workspace_mut(id), Tab::parse_key(key)) {
                closed(w.request_close(tab), tx);
            }
        })
        .on_reorder(move |s: &mut AppState, r: TabReorder, _: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                w.move_tab(r.from, r.to);
            }
        })
        .build(k);
    row()
        .key("tab-bar")
        .w_full()
        .px(t.space.sm)
        .py(t.space.xs)
        .center_y()
        .fill(k.c.bg_base)
        .child(strip)
}

/// Asks whether to close the tab that holds unsaved SQL or a run, into `layer`.
pub fn confirm(w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    let k = &t.kit;
    let id = w.id;
    let tab = w.confirming();
    let title = tab.map_or_else(String::new, |tab| format!("Close “{}”?", tab.title));
    let why = match tab {
        Some(tab) if tab.is_running() => "Its query is still running. Closing the tab stops it.",
        _ => "Its SQL has changes that will be lost.",
    };
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState| {
            if let Some(w) = s.workspace_mut(id) {
                w.cancel_close();
            }
        })
        .build(k)
        .key("confirm/cancel");
    let close = Button::new("Close Tab")
        .variant(ButtonVariant::Danger)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                closed(w.confirm_close(), tx);
            }
        })
        .build(k)
        .key("confirm/close");
    Dialog::new("close-tab", title)
        .open(tab.is_some())
        .width(CONFIRM_WIDTH)
        .fit()
        .description(why)
        .on_close(move |s: &mut AppState| {
            if let Some(w) = s.workspace_mut(id) {
                w.cancel_close();
            }
        })
        .footer(row().w_full().gap(t.space.md).justify_end().child(cancel).child(close))
        .build(k, layer);
}
