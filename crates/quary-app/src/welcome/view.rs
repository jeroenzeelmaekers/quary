//! The welcome window's page: a search field over the saved connections, grouped, then the way
//! into a new connection or the demo database.

use quary_core::connection::{ConnectionConfig, ConnectionStore, Environment, GroupId, ListSection, Step, sections};
use rune::{Cx, El, Key, KeyEvent, ScrollSpec, Tx, col, color::hex, el, icon, row, text};
use rune_kit::shell::{Page, Reorder, Sidebar, SidebarRow, SidebarSection};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, TextInput};

use crate::commands;
use crate::source::Source;
use crate::state::AppState;
use crate::transfer;
use crate::ui::icons::Icon;
use crate::ui::{self, Theme};
use crate::windows;

use super::{CONNECT, DELETE, FIND, NEW, Saved, Welcome};

const TITLE: &str = "Welcome to Quary";

/// Where a saved connection points: `host:port/database`, or for a file its path.
fn address(config: &ConnectionConfig) -> String {
    if config.host.is_empty() {
        return config.database.clone().unwrap_or_default();
    }
    let mut out = config.host.clone();
    if let Some(port) = config.effective_port() {
        out.push_str(&format!(":{port}"));
    }
    if let Some(database) = &config.database {
        out.push('/');
        out.push_str(database);
    }
    out
}

/// What a key in the search field does to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListKey {
    Step(Step),
    Connect,
    Delete,
    ClearSearch,
}

/// The list's keys, read in the search field: plain arrows move the selection (with ⌘ or ⌥
/// they move the caret), Return connects, Escape clears the search, and the delete command's
/// keys delete once the field is empty, where they would edit nothing.
fn list_key(ev: &KeyEvent, searching: bool, delete_keys: bool) -> Option<ListKey> {
    let m = ev.mods;
    let plain = !m.shift && !m.cmd && !m.alt && !m.ctrl;
    match ev.key {
        Key::Up if plain => Some(ListKey::Step(Step::Up)),
        Key::Down if plain => Some(ListKey::Step(Step::Down)),
        Key::Enter if plain => Some(ListKey::Connect),
        Key::Escape if plain && searching => Some(ListKey::ClearSearch),
        _ if delete_keys && !searching => Some(ListKey::Delete),
        _ => None,
    }
}

fn on_list_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let searching = !s.welcome.search.text.is_empty();
    let delete_keys = s
        .keymap
        .keys(DELETE)
        .is_some_and(|keys| keys.chords().iter().any(|chord| chord.matches_tx(ev, tx)));
    match list_key(ev, searching, delete_keys) {
        Some(ListKey::Step(to)) => {
            s.welcome.step(to);
            true
        }
        Some(ListKey::Connect) => super::open_searched_url(s) || commands::press(s, CONNECT, tx),
        Some(ListKey::Delete) => commands::press(s, DELETE, tx),
        Some(ListKey::ClearSearch) => {
            s.welcome.clear_search();
            true
        }
        None => false,
    }
}

fn environment_tag(environment: Environment, t: &Theme) -> El {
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

/// The driver's icon, in the connection's own colour when it has one.
fn lead(config: &ConnectionConfig, t: &Theme) -> El {
    let colour = config.colour.as_deref().and_then(hex);
    let glyph = icon(Icon::Database.svg(), 16.0).color(colour.unwrap_or(t.kit.c.icon_muted));
    match colour {
        Some(colour) => row()
            .key("colour")
            .size(16.0, 16.0)
            .center()
            .child(glyph)
            .child(el().absolute(11.0, 11.0).size(6.0, 6.0).radius(3.0).fill(colour)),
        None => glyph,
    }
}

struct Place {
    group: Option<GroupId>,
    index: usize,
    count: usize,
    reorder: Reorder,
}

fn connection_row(config: &ConnectionConfig, selected: bool, place: Option<Place>, t: &Theme) -> El {
    let id = config.id.clone();
    let mut row = SidebarRow::new(config.name.clone())
        .avatar(lead(config, t))
        .subtitle(format!("{} · {}", config.driver.label(), address(config)))
        .trailing(environment_tag(config.environment, t))
        .selected(selected)
        .select_only();
    if !Source::supports(config) {
        row = row.detail("Not supported yet");
    }
    let pick = id.clone();
    row = row.on_select(move |s: &mut AppState, tx| {
        windows::adopt(s, tx);
        s.welcome.select(&pick);
    });
    let open = id.clone();
    row = row.on_double_click(move |s: &mut AppState, tx| {
        s.welcome.select(&open);
        commands::press(s, CONNECT, tx);
    });
    if let Some(place) = place {
        let (group, lens) = (place.group.clone(), place.group);
        row = row.reorder(
            &place.reorder,
            place.index,
            place.count,
            move |s: &mut AppState| s.welcome.reorder.entry(lens.clone()).or_default(),
            move |s: &mut AppState, from, to| super::reorder(s, group.as_ref(), from, to),
        );
    }
    let menu = id.clone();
    row.build(&t.kit)
        .key(format!("welcome/connection/{id}"))
        .on_secondary_press(move |s: &mut AppState, at, tx: &mut Tx| {
            windows::adopt(s, tx);
            s.welcome.select(&menu);
            tx.popup_menu(super::context_menu(s), at, |s: &mut AppState, picked, tx| {
                if let Some(picked) = picked {
                    commands::press(s, picked, tx);
                }
            });
        })
}

fn section(w: &Welcome, store: &ConnectionStore, listed: &ListSection<'_>, t: &Theme) -> SidebarSection {
    let group = listed.group_id().cloned();
    let title = match listed.group {
        Some(group) => group.name.clone(),
        None if store.groups().is_empty() => "Connections".to_owned(),
        None => "Ungrouped".to_owned(),
    };
    let key = match &group {
        Some(id) => format!("welcome/group/{id}"),
        None => "welcome/ungrouped".to_owned(),
    };
    let reorder = w
        .filter()
        .is_empty()
        .then(|| w.reorder.get(&group).copied().unwrap_or_default());
    let count = listed.connections.len();
    let rows = listed.connections.iter().enumerate().map(|(index, config)| {
        let place = reorder.map(|reorder| Place {
            group: group.clone(),
            index,
            count,
            reorder,
        });
        connection_row(config, w.selected.as_ref() == Some(&config.id), place, t)
    });
    let toggled = group.clone();
    SidebarSection::new(title)
        .key(key)
        .count(count)
        .collapsed(w.is_collapsed(group.as_ref()))
        .on_toggle(move |s: &mut AppState, _| s.welcome.toggle(toggled.clone()))
        .rows(rows.collect::<Vec<_>>())
}

fn message(title: &str, detail: Option<String>, t: &Theme) -> El {
    let mut body = col()
        .key("welcome/message")
        .items_center()
        .gap(t.space.sm)
        .py(t.space.xxl)
        .child(text(title).font(t.ty.title).color(t.kit.c.text_muted));
    if let Some(detail) = detail {
        body = body.child(
            text(detail)
                .font(t.ty.secondary)
                .color(t.faint_text)
                .wrap()
                .selectable(true),
        );
    }
    body
}

fn search(w: &Welcome, s: &AppState, t: &Theme) -> El {
    let shortcut = commands::shortcut(s, FIND);
    let hint = if shortcut.is_empty() {
        "Search connections".to_owned()
    } else {
        format!("Search connections ({shortcut})")
    };
    TextInput::new(&w.search)
        .placeholder(hint)
        .label("Search connections")
        .leading_icon(t.kit.glyph.search)
        .clear_button()
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.welcome.search)
        .on_change(|s: &mut AppState, _| super::searched(s))
        .on_key(on_list_key)
        .build(&t.kit)
        .key("welcome/search")
}

fn button(s: &AppState, id: &'static str, label: &str, t: &Theme) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        })
        .build(&t.kit)
        .key(format!("welcome/{}", id.trim_start_matches("welcome.")))
}

fn demo(t: &Theme) -> El {
    Button::new("Try the Demo Database")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut AppState| {
            windows::open_workspace(s, Source::demo());
        })
        .build(&t.kit)
        .key("welcome/demo")
}

fn actions(s: &AppState, t: &Theme) -> El {
    row()
        .key("welcome/actions")
        .gap(t.space.md)
        .child(button(s, NEW, "New Connection", t))
        .child(demo(t))
}

fn list(s: &AppState, store: &ConnectionStore, t: &Theme) -> El {
    let w = &s.welcome;
    let filter = w.filter();
    let listed = sections(store, &filter);
    let mut sidebar = Sidebar::new()
        .label("Saved connections")
        .inset(t.space.md)
        .header(search(w, s, t));
    if listed.is_empty() {
        sidebar = sidebar.child(message(
            "No connections match",
            Some(format!("Nothing saved matches “{}”.", w.search.text.trim())),
            t,
        ));
    }
    for listed in &listed {
        sidebar = sidebar.section(section(w, store, listed, t));
    }
    sidebar.footer(actions(s, t)).build(&t.kit).key("welcome/connections")
}

fn body(s: &AppState, t: &Theme) -> El {
    match &s.welcome.saved {
        Saved::Loading => message("Loading connections…", None, t),
        Saved::Failed(err) => col()
            .items_center()
            .child(message("The saved connections could not be read", Some(err.clone()), t))
            .child(demo(t)),
        Saved::Loaded(store) if store.connections().is_empty() && store.groups().is_empty() => col()
            .key("welcome/empty")
            .items_center()
            .gap(t.space.md)
            .child(message(
                "No saved connections yet",
                Some("Add a connection, open a server with --url, or look around the demo database.".to_owned()),
                t,
            ))
            .child(actions(s, t)),
        Saved::Loaded(store) => list(s, store, t),
    }
}

fn confirm_delete(s: &AppState, t: &Theme, layer: &mut Vec<El>) {
    let w = &s.welcome;
    let config = w.confirm_delete.as_ref().and_then(|id| w.store()?.connection(id));
    let name = config.map(|c| c.name.clone()).unwrap_or_default();
    let id = config.map(|c| c.id.clone());
    let cancel = Button::new("Cancel")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState| s.welcome.confirm_delete = None)
        .build(&t.kit)
        .key("cancel");
    let delete = Button::new("Delete")
        .variant(ButtonVariant::Danger)
        .on_press(move |s: &mut AppState| {
            if let Some(id) = &id {
                super::delete(s, id);
            }
        })
        .build(&t.kit)
        .key("delete")
        .default_button();
    Dialog::new("welcome/confirm-delete", format!("Delete “{name}”?"))
        .open(config.is_some())
        .description(
            "The connection and the passwords saved for it in the Keychain are removed. This cannot be undone.",
        )
        .width(400.0)
        .fit()
        .footer(row().gap(t.space.md).justify_end().w_full().child(cancel).child(delete))
        .on_close(|s: &mut AppState| s.welcome.confirm_delete = None)
        .build(&t.kit, layer);
}

/// The most room the messages take above the list, in points; more of them scroll.
const MESSAGES_HEIGHT: f32 = 120.0;

/// What there is to say above the list, in line with its search field; `None` when there is
/// nothing.
fn messages(s: &AppState, t: &Theme) -> Option<El> {
    let problem = s.prefs_notice().map(|problem| {
        ui::notice(
            "welcome/prefs",
            &problem,
            "Dismiss the preferences message",
            |s| s.prefs_problems.clear(),
            t,
        )
    });
    let notice = s.welcome.notice.as_ref().map(|notice| {
        ui::notice(
            "welcome/notice",
            notice,
            "Dismiss the connections message",
            |s| s.welcome.notice = None,
            t,
        )
    });
    let shown: Vec<El> = [problem, notice, transfer::note(s, t)].into_iter().flatten().collect();
    if shown.is_empty() {
        return None;
    }
    let lines = col()
        .key("welcome/message-lines")
        .w_full()
        .px(t.space.md)
        .gap(t.space.md)
        .children(shown);
    Some(
        col()
            .key("welcome/messages")
            .w_full()
            .max_h(MESSAGES_HEIGHT)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(lines),
    )
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx, &s.prefs.get());
    let content = col()
        .key("welcome")
        .w_full()
        .h_full()
        .min_h(0.0)
        .max_w(t.size.message)
        .gap(t.space.md)
        .children(messages(s, &t))
        .child(body(s, &t).grow(1.0).min_h(0.0));
    let page = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .padding(t.space.xxl)
        .child(content);
    let page = Page::new(page)
        .title(TITLE)
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .build(&t.kit);
    let mut layer = Vec::new();
    confirm_delete(s, &t, &mut layer);
    crate::connection_form::view(s, &t, &mut layer);
    transfer::view(s, &t, &mut layer);
    crate::diagnostics::prompt(s, cx.window_key(), &t, &mut layer);
    rune_kit::root(page, layer)
}

#[cfg(test)]
mod tests {
    use quary_core::connection::DriverKind;
    use rune::Mods;

    use super::*;

    #[test]
    fn a_connection_reads_as_host_port_and_database() {
        let mut config = ConnectionConfig::new("Local", DriverKind::Postgres);
        config.host = "localhost".into();
        assert_eq!(address(&config), "localhost:5432");
        config.port = Some(6543);
        config.database = Some("shop".into());
        assert_eq!(address(&config), "localhost:6543/shop");
        let mut file = ConnectionConfig::new("Notes", DriverKind::Sqlite);
        file.database = Some("notes.db".into());
        assert_eq!(address(&file), "notes.db");
    }

    fn key(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    #[test]
    fn arrows_move_the_selection_and_return_connects() {
        let none = Mods::default();
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        assert_eq!(
            list_key(&key(Key::Up, none), false, false),
            Some(ListKey::Step(Step::Up))
        );
        assert_eq!(
            list_key(&key(Key::Down, none), true, false),
            Some(ListKey::Step(Step::Down))
        );
        assert_eq!(list_key(&key(Key::Up, cmd), false, false), None);
        assert_eq!(list_key(&key(Key::Down, cmd), true, false), None);
        assert_eq!(list_key(&key(Key::Enter, none), true, false), Some(ListKey::Connect));
        assert_eq!(list_key(&key(Key::Enter, shift), false, false), None);
        assert_eq!(list_key(&key(Key::Left, none), false, false), None);
    }

    #[test]
    fn escape_clears_a_search_and_the_delete_keys_wait_for_an_empty_field() {
        let none = Mods::default();
        assert_eq!(
            list_key(&key(Key::Escape, none), true, false),
            Some(ListKey::ClearSearch)
        );
        assert_eq!(list_key(&key(Key::Escape, none), false, false), None);
        let backspace = key(Key::Backspace, Mods::default());
        assert_eq!(list_key(&backspace, false, true), Some(ListKey::Delete));
        assert_eq!(list_key(&backspace, true, true), None);
        assert_eq!(list_key(&backspace, false, false), None);
    }
}
