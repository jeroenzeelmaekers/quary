//! The connections the headless scenes show a workspace on, set up on the demo's data.

use quary_core::connection::Environment;
use quary_core::driver::ServerInfo;

use super::Workspace;

fn connected(w: &mut Workspace, name: &str, colour: &str, environment: Environment) {
    w.source.name = name.to_owned();
    w.source.colour = Some(colour.to_owned());
    w.source.environment = Some(environment);
    w.source.server = Some("db.example.com:5432".to_owned());
    w.server = Some(ServerInfo {
        database: "shop".to_owned(),
        version: "17.2".to_owned(),
    });
}

pub fn local(w: &mut Workspace) {
    connected(w, "Local shop", "#30b0c7", Environment::Local);
}

pub fn production(w: &mut Workspace) {
    connected(w, "Shop production", "#ff3b30", Environment::Production);
}

/// A name and a database too long for the pill, on production.
pub fn long_name(w: &mut Workspace) {
    connected(
        w,
        "Shop production, read replica in the second region",
        "#ff3b30",
        Environment::Production,
    );
    if let Some(server) = &mut w.server {
        server.database = "shop_orders_archive_2026_q4".to_owned();
    }
}

/// [`long_name`] with the sidebar as wide as it goes.
pub fn wide_sidebar(w: &mut Workspace) {
    long_name(w);
    let widest = w.sidebar.pane.max_width();
    w.sidebar.pane.set_width(widest);
}

/// The production connection with the pill's popover open.
pub fn info(w: &mut Workspace) {
    production(w);
    w.info_open = true;
}
