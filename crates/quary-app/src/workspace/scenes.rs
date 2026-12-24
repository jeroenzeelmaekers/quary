//! The connections the headless scenes show a workspace on, set up on the demo's data.

use quary_core::connection::Environment;
use quary_core::driver::ServerInfo;

use super::Workspace;

fn connected(w: &mut Workspace, name: &str, colour: &str, environment: Environment) {
    w.source.name = name.to_owned();
    w.source.colour = Some(colour.to_owned());
    w.source.environment = Some(environment);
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

/// The production connection with the pill's popover open.
pub fn info(w: &mut Workspace) {
    production(w);
    w.info_open = true;
}
