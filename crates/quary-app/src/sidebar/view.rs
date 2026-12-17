//! The sidebar as drawn: the filter field over the object tree, its rows, and the context menu
//! of the row it was asked on.

use rune::{Chord, El, KeyEvent, Keybind, Tx, col, el, text};
use rune_kit::shell;
use rune_kit::{MenuItem, Spinner, State, TextInput, Tree, TreeItem, TreeRow, TreeStyle, context_menu};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::workspace::{Conn, Workspace, WorkspaceId};

use super::commands::{REFRESH, menu_for};
use super::outline::compact;
use super::{FILTER, Node, TREE, tree, tree_mut};

/// The keys that refresh the row under the cursor while the sidebar has focus, where the query's
/// Run would otherwise take them.
const REFRESH_KEYS: &str = "mod+r";

pub fn view(s: &AppState, w: &Workspace, t: &Theme, layer: &mut Vec<El>) -> El {
    let id = w.id;
    let k = &t.kit;
    let mut filter = TextInput::new(&w.sidebar.filter)
        .placeholder("Filter")
        .label("Filter objects")
        .leading_icon(Icon::Search.svg())
        .width(None);
    if !w.sidebar.filter.text.is_empty() {
        filter = filter.clear_button();
    }
    let filter = filter
        .on_edit_opt(move |s: &mut AppState| s.workspace_mut(id).map(|w| &mut w.sidebar.filter))
        .on_change(move |s: &mut AppState, _: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                w.sidebar_filtered();
            }
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                w.sidebar.select_first_match(tx);
            }
        })
        .build(k)
        .key(FILTER);
    let body = match &w.conn {
        Conn::Ready(_) => body(s, w, t),
        Conn::Connecting | Conn::Failed(_) => col().key("sidebar-idle"),
    };
    let sidebar = shell::Sidebar::new()
        .label("Objects")
        .header(filter)
        .body(body)
        .build(k)
        .chain_on_key(move |s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            refresh_keys(ev, tx) && commands::press(s, REFRESH, tx)
        });
    let anchor = menu(s, w, t, layer);
    sidebar.child(anchor)
}

fn refresh_keys(ev: &KeyEvent, tx: &Tx) -> bool {
    Chord::parse(REFRESH_KEYS).is_ok_and(|chord| chord.matches_tx(ev, tx))
}

fn body(s: &AppState, w: &Workspace, t: &Theme) -> El {
    let id = w.id;
    if w.sidebar.tree.is_filtering() && w.sidebar.tree.visible_len() == 0 {
        return message("No Matches", format!("Nothing is called “{}”.", w.sidebar.query()), t);
    }
    let query = w.sidebar.query().to_owned();
    let (muted, danger, faint) = (t.kit.c.text_muted, t.kit.c.danger.icon, t.faint_text);
    let caption = t.ty.caption;
    let spinner = t.size.icon;
    let k = t.kit.clone();
    let mut style = TreeStyle::from_kit(&t.kit);
    style.row_height = t.size.sidebar_row;
    Tree::new(
        move |s: &AppState| tree(s, id),
        move |s: &mut AppState| tree_mut(s, id),
        Node::label,
    )
    .name("Objects")
    .style(style)
    .row(move |node: &Node, _: &TreeRow| match node {
        Node::Schema(name) => TreeItem::new(name.clone()).icon(Icon::Schema.svg()),
        Node::Group { group, count, .. } => TreeItem::new(group.title())
            .icon(group.icon().svg())
            .badge(count.to_string()),
        Node::Object(object) => {
            let mut item = TreeItem::new(object.object.name.clone())
                .icon(Icon::of_kind(object.kind).svg())
                .highlight(query.clone());
            if let Some(rows) = object.estimated_rows {
                item = item.trailing(text(compact(rows)).font(caption).color(faint).key("rows"));
            }
            item
        }
        Node::Loading => TreeItem::new(node.label())
            .leading(Spinner::new().size(spinner).build(&k))
            .label_color(muted),
        Node::Failed(_) => TreeItem::new(node.label())
            .icon(Icon::Error.svg())
            .icon_color(danger)
            .label_color(danger),
        Node::Empty => TreeItem::new(node.label()).label_color(muted),
    })
    .on_toggle(move |s: &mut AppState, node: &str, open: bool, _: &mut Tx| {
        if let Some(w) = s.workspace_mut(id) {
            w.sidebar_toggled(node, open);
        }
    })
    .on_open(move |s: &mut AppState, node: &str, _: &mut Tx| {
        if let Some(w) = s.workspace_mut(id) {
            w.open_node(node);
        }
    })
    .on_menu(move |s: &mut AppState, node: &str, point, _: &mut Tx| {
        if let Some(w) = s.workspace_mut(id) {
            w.sidebar.tree.select(node);
            w.sidebar.menu = Some((node.to_owned(), point));
        }
    })
    .scroll_bar(true)
    .build(s, &t.kit)
    .px(t.space.md)
}

fn message(title: &str, detail: String, t: &Theme) -> El {
    col()
        .key("sidebar-message")
        .w_full()
        .items_center()
        .gap(t.space.xs)
        .py(t.space.xl)
        .px(t.space.md)
        .child(text(title).font(t.ty.body).color(t.kit.c.text_muted))
        .child(text(detail).font(t.ty.caption).color(t.faint_text).wrap())
}

/// The sidebar with the context menu of the row it was asked on, listing that row's commands.
fn menu(s: &AppState, w: &Workspace, t: &Theme, layer: &mut Vec<El>) -> El {
    let id = w.id;
    let open = w.sidebar.menu.as_ref();
    let node = open.and_then(|(node, _)| w.sidebar.tree.get(node));
    let mut menu = context_menu(
        "sidebar-menu",
        el().key("sidebar-menu-anchor"),
        node.and(open.map(|(_, point)| *point)),
    )
    .on_close_tx(move |s: &mut AppState, tx: &mut Tx| close_menu(s, id, tx));
    for entry in node.map(menu_for).unwrap_or_default() {
        menu = match entry {
            Some(command) => menu.item(item(s, id, command)),
            None => menu.separator(),
        };
    }
    menu.focus_return(TREE).build(&t.kit, layer)
}

fn item(s: &AppState, id: WorkspaceId, command: &'static str) -> MenuItem {
    let title = commands::find(command).map_or(command, |c| c.title);
    let mut item = MenuItem::new(title)
        .key(format!("sidebar-menu/{command}"))
        .on_select_tx(move |s: &mut AppState, tx: &mut Tx| {
            close_menu(s, id, tx);
            commands::press(s, command, tx);
        });
    let shortcut = if command == REFRESH {
        REFRESH_KEYS
            .parse::<Keybind>()
            .map(|keys| keys.label())
            .unwrap_or_default()
    } else {
        commands::shortcut(s, command)
    };
    if !shortcut.is_empty() {
        item = item.shortcut(shortcut);
    }
    if !commands::is_enabled(s, command) {
        item = item.state(State::Disabled);
    }
    item
}

/// Takes the menu away at once rather than fading it: a menu still fading out while its command
/// swaps the tab beside it trips Rune's layout.
fn close_menu(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    tx.instant();
    if let Some(w) = s.workspace_mut(id) {
        w.sidebar.menu = None;
    }
}
