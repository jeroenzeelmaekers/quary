//! The window that asks about one link or file at a time, with everything the link says that the
//! user needs to decide.

use quary_core::connection::{
    ConnectionConfig, ConnectionStore, DatabaseLink, Detail, DriverKind, Link, connection_details,
};
use rune::{Cx, El, Tx, col, el, row, text};
use rune_kit::shell::Page;
use rune_kit::{Button, ButtonVariant, Dialog};

use crate::source::Source;
use crate::state::AppState;
use crate::ui::Theme;
use crate::welcome::Saved;

use super::files::SqlFile;
use super::{Asked, Found, Item, answered, cancel_all, connect, drawn, find, open_in, open_with};

const TITLE: &str = "Open in Quary";
const WIDTH: f32 = 460.0;
const LABEL: f32 = 96.0;

/// What a question shows between its title and its buttons.
struct Question {
    title: String,
    why: String,
    body: Vec<El>,
    /// The button that agrees, for a question that has one.
    agree: Option<El>,
}

fn key(number: u64, part: &str) -> String {
    format!("incoming/{number}/{part}")
}

fn line(what: impl Into<String>, t: &Theme) -> El {
    text(what.into())
        .font(t.ty.secondary)
        .color(t.kit.c.text_muted)
        .wrap_anywhere()
}

fn warnings(all: Vec<String>, t: &Theme) -> Option<El> {
    let warning = |what: String| {
        text(what)
            .font(t.ty.secondary)
            .color(t.change.deleted.text)
            .wrap_anywhere()
    };
    (!all.is_empty()).then(|| col().w_full().gap(t.space.xs).children(all.into_iter().map(warning)))
}

fn details(rows: impl IntoIterator<Item = Detail>, t: &Theme) -> Vec<El> {
    let shown = |detail: Detail| {
        let value = text(detail.value)
            .font(t.ty.body)
            .color(t.kit.c.text_base)
            .wrap_anywhere();
        row()
            .w_full()
            .gap(t.space.md)
            .child(line(detail.label, t).w(LABEL))
            .child(value.grow(1.0).shrink().min_w(0.0))
    };
    rows.into_iter().map(shown).collect()
}

fn connect_button(number: u64, ready: bool, t: &Theme) -> El {
    Button::new("Connect")
        .variant(ButtonVariant::Outline)
        .disabled(!ready)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.instant();
            connect(s, number);
        })
        .build(&t.kit)
        .key(key(number, "connect"))
}

fn unknown(s: &AppState, number: u64, link: &DatabaseLink, ready: bool, t: &Theme) -> Question {
    let is_server_saved = s.welcome.store().is_some_and(|store| link.is_server_saved(store));
    let also = match (ready, is_server_saved) {
        (false, _) => Some("Reading the saved connections…"),
        (true, true) => Some(
            "You have a saved connection to this server, but not with this user and database, so its password is \
             not used.",
        ),
        (true, false) => None,
    };
    let mut body: Vec<El> = warnings(link.warnings(), t).into_iter().collect();
    body.extend(also.map(|also| line(also, t)));
    body.extend(details(link.details(), t));
    let is_file = link.config().driver.form().database.is_file();
    let known = if is_file { "file" } else { "server" };
    Question {
        title: "Connect to this database?".to_owned(),
        why: format!("A link opened outside Quary asks for it. Connect only if you know the {known}."),
        body,
        agree: Some(connect_button(number, ready, t)),
    }
}

fn saved(number: u64, config: &ConnectionConfig, link: &Link, t: &Theme) -> Question {
    let rest = match link {
        Link::Saved(_) => "",
        Link::Database(_) => " Whatever else the link says is not used.",
    };
    let name = Detail {
        label: "Name",
        value: config.name.clone(),
    };
    Question {
        title: "Connect to this saved connection?".to_owned(),
        why: format!(
            "A link opened outside Quary asks for this saved connection. It opens with its saved settings and \
             password.{rest}"
        ),
        body: details([name].into_iter().chain(connection_details(config)), t),
        agree: Some(connect_button(number, true, t)),
    }
}

fn not_opened(why: Vec<El>) -> Question {
    Question {
        title: "Not opened".to_owned(),
        why: String::new(),
        body: why,
        agree: None,
    }
}

fn link_question(s: &AppState, number: u64, link: &Link, t: &Theme) -> Question {
    match (find(s, link), link) {
        (Found::Saved(config), _) => saved(number, config, link, t),
        (Found::Unknown(database), _) => unknown(s, number, database, true, t),
        (Found::Nothing(why), _) => not_opened(vec![line(why, t)]),
        (Found::Reading, Link::Database(database)) => unknown(s, number, database, false, t),
        (Found::Reading, Link::Saved(_)) => Question {
            title: "Connect to a saved connection?".to_owned(),
            why: "Reading the saved connections…".to_owned(),
            body: Vec::new(),
            agree: Some(connect_button(number, false, t)),
        },
    }
}

/// A button for each saved connection the files can open with.
fn choices(number: u64, store: &ConnectionStore, t: &Theme) -> Vec<El> {
    let choice = |config: &ConnectionConfig| {
        let id = config.id.clone();
        Button::new(config.name.clone())
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.instant();
                open_with(s, number, &id);
            })
            .build(&t.kit)
            .key(key(number, &format!("connection/{}", config.id)))
    };
    let supported = store.connections().iter().filter(|config| Source::supports(config));
    supported.map(choice).collect()
}

fn files_question(s: &AppState, number: u64, files: &[SqlFile], t: &Theme) -> Question {
    let title = match files {
        [_] => "Open this SQL file?".to_owned(),
        files => format!("Open {} SQL files?", files.len()),
    };
    let names: Vec<&str> = files.iter().map(|file| file.name.as_str()).collect();
    let mut body = vec![line(names.join(", "), t)];
    let front = s.windows.front_workspace().and_then(|id| s.workspace(id));
    let offered = s.welcome.store().map(|store| choices(number, store, t));
    let why = match (&front, &offered) {
        (Some(_), _) => "It opens as text, and nothing runs.",
        (None, None) if matches!(s.welcome.saved, Saved::Failed(_)) => {
            "The saved connections could not be read. Open a connection, then come back to this window."
        }
        (None, None) => "Reading the saved connections…",
        (None, Some(offered)) if offered.is_empty() => {
            "There is no saved connection to open it with. Open a connection, then come back to this window."
        }
        (None, Some(_)) => "Choose the connection to open it with. It opens as text, and nothing runs.",
    };
    let agree = front.map(|w| {
        let id = w.id;
        Button::new(format!("Open in “{}”", w.source.name))
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.instant();
                open_in(s, number, id);
            })
            .build(&t.kit)
            .key(key(number, "open"))
    });
    if agree.is_none() {
        body.extend(offered.unwrap_or_default());
    }
    Question {
        title,
        why: why.to_owned(),
        body,
        agree,
    }
}

fn refused(why: &[String], more: usize, t: &Theme) -> Question {
    let mut lines: Vec<El> = why.iter().map(|why| line(why.clone(), t)).collect();
    if more > 0 {
        lines.push(line(format!("{more} more were not opened either."), t));
    }
    not_opened(lines)
}

/// What waits behind the question, and what no longer gets one.
fn behind(s: &AppState, t: &Theme) -> Option<El> {
    let waiting = s.incoming.waiting.len().saturating_sub(1);
    let waiting = (waiting > 0).then(|| format!("{waiting} more waiting."));
    let ignored = match s.incoming.ignored {
        0 => None,
        1 => Some("1 more was ignored.".to_owned()),
        n => Some(format!("{n} more were ignored.")),
    };
    let said: Vec<String> = [waiting, ignored].into_iter().flatten().collect();
    (!said.is_empty()).then(|| line(said.join(" "), t))
}

fn question(s: &AppState, asked: &Asked, t: &Theme, layer: &mut Vec<El>) {
    let number = asked.number;
    let mut shown = match &asked.item {
        Item::Link(link) => link_question(s, number, link, t),
        Item::Files(files) => files_question(s, number, files, t),
        Item::Refused { why, more } => refused(why, *more, t),
    };
    shown.body.extend(behind(s, t));
    let no = if shown.agree.is_some() || matches!(asked.item, Item::Files(_)) {
        "Cancel"
    } else {
        "OK"
    };
    let no = Button::new(no)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.instant();
            answered(s, number);
        })
        .build(&t.kit)
        .key(key(number, "cancel"))
        .autofocus();
    let mut footer = row().w_full().gap(t.space.md).justify_end();
    if s.incoming.waiting.len() > 1 {
        let all = Button::new("Cancel All")
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                tx.instant();
                cancel_all(s);
            })
            .build(&t.kit)
            .key(key(number, "cancel-all"));
        footer = footer.child(all);
    }
    footer = footer.child(no).children(shown.agree);
    let mut dialog = Dialog::new(key(number, "question"), shown.title)
        .open(true)
        .width(WIDTH)
        .fit()
        .footer(footer)
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| {
            tx.instant();
            answered(s, number);
        });
    if !shown.why.is_empty() {
        dialog = dialog.description(shown.why);
    }
    if !shown.body.is_empty() {
        let body = col().w_full().gap(t.space.sm).children(shown.body);
        dialog = dialog.body_padded(true).body_scrollable(true).child(body);
    }
    dialog.build(&t.kit, layer);
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx);
    let page = Page::new(el().w_full().h_full())
        .title(TITLE)
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .build(&t.kit);
    let mut layer = Vec::new();
    if let Some(asked) = s.incoming.front() {
        drawn(s);
        question(s, asked, &t, &mut layer);
    }
    rune_kit::root(page, layer)
}
