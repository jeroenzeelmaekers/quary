//! The connection pill in the toolbar, which says where the window's statements go: the
//! connection's colour, name, database and environment, with the driver and the server's version
//! in a popover.

use quary_core::connection::Environment;
use rune::{El, Tx, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, DescriptionList, Placement, Popover};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::connection::{environment_tag, mark};

use super::Workspace;
use super::commands::INFO;

const KEY: &str = "connection";
const NAME_MAX: f32 = 220.0;
const DATABASE_MAX: f32 = 160.0;
const INFO_WIDTH: f32 = 300.0;

/// The pill. In a narrow window its database shortens before its name, and its tag never does.
pub fn view(w: &Workspace, t: &Theme) -> El {
    let name = w.source.name.clone();
    let database = w.database().map(str::to_owned);
    let title = w.title();
    let mut spoken = title.clone();
    if let Some(environment) = w.source.environment {
        spoken.push_str(", ");
        spoken.push_str(environment.label());
    }
    let tag = w.source.environment.map(|environment| {
        environment_tag(environment, t)
            .key("connection/environment")
            .shrink_by(0.0)
    });
    let (gap, muted, secondary) = (t.space.sm, t.kit.c.text_muted, t.ty.secondary);
    Button::new(spoken)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .expanded(w.info_open)
        .help(title)
        .leading(mark(w.source.colour.as_deref(), t).shrink_by(0.0))
        .label_with(move |font, ink| {
            row()
                .gap(gap)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(text(name).font(font).color(ink).truncate().max_w(NAME_MAX))
                .children(database.map(|database| {
                    text(database)
                        .font(secondary)
                        .color(muted)
                        .truncate()
                        .shrink_by(4.0)
                        .max_w(DATABASE_MAX)
                }))
                .children(tag)
        })
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, INFO, tx);
        })
        .build(&t.kit)
        .key(KEY)
        .min_w(0.0)
}

fn server_version(w: &Workspace) -> String {
    match &w.server {
        None => "Not connected".to_owned(),
        Some(server) if server.version.is_empty() => "Not reported".to_owned(),
        Some(server) => server.version.clone(),
    }
}

/// The popover under the pill, into `layer` while it is open.
pub fn info(w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    let id = w.id;
    let mut list = DescriptionList::new().key("connection/info").label("Connection");
    if let Some(server) = &w.source.server {
        list = list.item("Server", server.clone());
    }
    if let Some(database) = w.database() {
        list = list.item("Database", database);
    }
    if let Some(environment) = w.source.environment {
        list = list.item_el("Environment", row().child(environment_tag(environment, t)));
    }
    let list = list
        .item("Driver", w.source.driver.kind().label())
        .item("Server version", server_version(w));
    Popover::new("connection-info")
        .anchor_key(KEY)
        .placement(Placement::Bottom)
        .title(w.source.name.clone())
        .width(INFO_WIDTH)
        .open(w.info_open)
        .on_close(move |s: &mut AppState| {
            if let Some(w) = s.workspace_mut(id) {
                w.info_open = false;
            }
        })
        .child(list.build(&t.kit))
        .build_overlay(&t.kit, layer);
}

/// The line under the toolbar that marks a production connection.
pub fn production_edge(w: &Workspace, t: &Theme) -> Option<El> {
    (w.source.environment == Some(Environment::Production)).then(|| {
        el().key("production-edge")
            .w_full()
            .h(t.size.edge)
            .fill(t.environment.production.text)
    })
}
