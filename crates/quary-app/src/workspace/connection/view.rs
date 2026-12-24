//! The connection on screen: a page while nothing else is there to show, and a banner over the
//! tabs once they hold something.

use quary_core::error::DbError;
use rune::{El, Key, KeyEvent, Mods, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Spinner};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;

use super::commands::{CANCEL, EDIT, RETRY};
use super::machine::Stage;
use super::{Conn, Tab, Workspace};

/// One thing to do about the connection.
struct Action {
    id: &'static str,
    label: &'static str,
    variant: ButtonVariant,
}

/// What the page and the banner say of a connection that is not open.
struct Notice {
    title: String,
    detail: Vec<(&'static str, String)>,
    busy: bool,
    actions: Vec<Action>,
}

fn stage(stage: Stage) -> &'static str {
    match stage {
        Stage::Tunnel => "Starting the SSH tunnel…",
        Stage::Server => "Connecting to the server…",
        Stage::Schema => "Loading the schema…",
    }
}

fn explained(error: &DbError) -> Vec<(&'static str, String)> {
    let mut lines = vec![("error", error.message.clone())];
    lines.extend(error.detail.clone().map(|detail| ("error-detail", detail)));
    lines.extend(error.hint.clone().map(|hint| ("error-hint", hint)));
    lines
}

fn edit() -> Action {
    Action {
        id: EDIT,
        label: "Edit Connection…",
        variant: ButtonVariant::Outline,
    }
}

fn cancel() -> Action {
    Action {
        id: CANCEL,
        label: "Cancel",
        variant: ButtonVariant::Outline,
    }
}

fn retry() -> Action {
    Action {
        id: RETRY,
        label: "Retry",
        variant: ButtonVariant::Submit,
    }
}

fn notice(w: &Workspace) -> Option<Notice> {
    let name = &w.source.name;
    Some(match &w.conn {
        Conn::Ready(_) => return None,
        Conn::Connecting(at) => Notice {
            title: format!("Opening {name}"),
            detail: vec![("stage", stage(*at).to_owned())],
            busy: true,
            actions: vec![edit(), cancel()],
        },
        Conn::Reconnecting { .. } => Notice {
            title: "Reconnecting…".to_owned(),
            detail: vec![(
                "note",
                format!(
                    "The connection to {name} dropped. A query that only reads waits for it, unless its \
                     tab had settings of its own. Anything else stops and has to be run again."
                ),
            )],
            busy: true,
            actions: vec![edit(), cancel(), retry()],
        },
        Conn::Failed(error) => Notice {
            title: format!("Could not connect to {name}"),
            detail: explained(error),
            busy: false,
            actions: vec![edit(), retry()],
        },
        Conn::Lost { error, .. } => Notice {
            title: format!("The connection to {name} was lost"),
            detail: explained(error),
            busy: false,
            actions: vec![edit(), retry()],
        },
        Conn::Cancelled => Notice {
            title: format!("{name} is not connected"),
            detail: vec![("note", "Connecting was cancelled.".to_owned())],
            busy: false,
            actions: vec![edit(), retry()],
        },
    })
}

fn button(s: &AppState, action: &Action, size: ControlSize, t: &Theme) -> El {
    let id = action.id;
    let mut button = Button::new(action.label)
        .variant(action.variant)
        .control_size(size)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        });
    if let Some(reason) = commands::missing(s, id) {
        button = button.help(reason);
    }
    button.build(&t.kit).key(id)
}

/// Whether the connection has the pane to itself: it never opened, and no tab holds anything or
/// was typed in.
fn fills_the_pane(w: &Workspace) -> bool {
    let is_untouched = |tab: &Tab| w.is_blank(tab.id) && !tab.as_query().is_some_and(|query| query.sql.has_history());
    w.conn.database().is_none() && w.tabs.iter().all(is_untouched)
}

/// Return and Escape on the page, which stand for its Retry and its Cancel.
pub fn connection_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let shown = s.current().is_some_and(|w| !w.conn.is_ready() && fills_the_pane(w));
    match ev.key {
        Key::Enter if shown && ev.mods == Mods::default() => commands::press(s, RETRY, tx),
        Key::Escape if shown && ev.mods == Mods::default() => commands::press(s, CANCEL, tx),
        _ => false,
    }
}

/// The connection in place of the tab's pane, while there is nothing in the tabs to look at.
pub fn page(s: &AppState, w: &Workspace, t: &Theme) -> Option<El> {
    let notice = notice(w).filter(|_| fills_the_pane(w))?;
    let mut body = col()
        .items_center()
        .gap(t.space.md)
        .max_w(t.size.message)
        .role(if notice.busy { "status" } else { "alert" })
        .label(notice.title.clone())
        .key("notice");
    if notice.busy {
        body = body.child(Spinner::new().size(t.size.icon).build(&t.kit).key("spinner"));
    }
    body = body.child(
        text(notice.title)
            .key("title")
            .font(t.ty.title)
            .color(t.kit.c.text_base),
    );
    for (key, line) in notice.detail {
        let color = if key == "error" {
            t.kit.c.text_base
        } else {
            t.kit.c.text_muted
        };
        body = body.child(text(line).key(key).font(t.ty.body).color(color).wrap().selectable(true));
    }
    let actions = notice
        .actions
        .iter()
        .map(|action| button(s, action, ControlSize::Regular, t));
    body = body.child(row().key("actions").pt(t.space.md).gap(t.space.md).children(actions));
    Some(
        col()
            .key("connection-page")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .padding(t.space.xxl)
            .child(body),
    )
}

/// The connection above the tab's pane, which stays in use under it.
pub fn banner(s: &AppState, w: &Workspace, t: &Theme) -> Option<El> {
    let notice = notice(w).filter(|_| !fills_the_pane(w))?;
    let detail: Vec<String> = notice.detail.into_iter().map(|(_, line)| line).collect();
    let mut callout = match (&w.conn, notice.busy) {
        (Conn::Reconnecting { .. }, _) => Callout::warning(),
        (_, true) => Callout::info(),
        (Conn::Cancelled, _) => Callout::neutral(),
        _ => Callout::danger(),
    }
    .banner()
    .role(if notice.busy { "status" } else { "alert" })
    .title(notice.title)
    .description(detail.join("\n"));
    if notice.busy {
        callout = callout.leading(Spinner::new().size(t.size.icon).build(&t.kit));
    }
    if !notice.actions.is_empty() {
        let actions = notice
            .actions
            .iter()
            .map(|action| button(s, action, ControlSize::Small, t));
        callout = callout.trailing(row().key("actions").gap(t.space.md).center_y().children(actions));
    }
    Some(callout.build(&t.kit).key("connection-banner"))
}
