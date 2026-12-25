//! The connection form's headless scenes: generated connections on `localhost` and
//! `example.com`, secrets in memory, nothing real.

use quary_core::connection::{ConnectionStore, SafeMode, TextField, TlsMode};
use quary_core::driver::DriverKind;
use rune::machine::Attempt;

use crate::state::AppState;
use crate::welcome::scenes::{populated, show};

use super::{ConnectionForm, Pane, Test};

fn opened(s: &mut AppState, store: ConnectionStore, editing: Option<&str>) {
    show(s, store);
    let id = editing.and_then(|name| {
        let store = s.welcome.store()?;
        let found = store.connections().iter().find(|c| c.name == name)?;
        Some(found.id.clone())
    });
    super::open(s, id.as_ref());
}

fn form(s: &mut AppState) -> Option<&mut ConnectionForm> {
    s.welcome.form.as_mut()
}

/// A new connection to a shop database on this machine, as typed.
fn filled(s: &mut AppState) {
    opened(s, ConnectionStore::new(), None);
    let Some(form) = form(s) else { return };
    for (field, text) in [
        (TextField::Name, "Local shop"),
        (TextField::User, "app"),
        (TextField::Database, "shop"),
    ] {
        form.set_field(field, text.to_owned());
    }
    form.password.replace_text("generated-scene-password");
    form.password_touched = true;
}

pub fn new(s: &mut AppState) {
    opened(s, ConnectionStore::new(), None);
}

pub fn edit(s: &mut AppState) {
    opened(s, populated(), Some("Shop production"));
}

/// The details page of a production connection that asks before it writes.
pub fn details(s: &mut AppState) {
    edit(s);
    let Some(form) = form(s) else { return };
    form.draft.safe_mode = SafeMode::ConfirmWrites;
    form.pane = Pane::Details;
}

pub fn invalid(s: &mut AppState) {
    opened(s, ConnectionStore::new(), None);
    let Some(form) = form(s) else { return };
    form.set_field(TextField::Port, "99999".to_owned());
    form.set_field(TextField::Host, "db example.com".to_owned());
    form.check();
}

pub fn testing(s: &mut AppState) {
    filled(s);
    if let Some(form) = form(s) {
        form.test = Test::Testing { attempt: Attempt(1) };
    }
}

pub fn passed(s: &mut AppState) {
    filled(s);
    if let Some(form) = form(s) {
        form.test = Test::Passed("17.2".to_owned());
    }
}

pub fn failed(s: &mut AppState) {
    filled(s);
    if let Some(form) = form(s) {
        form.test = Test::Failed("password authentication failed for user \"app\"".to_owned());
    }
}

pub fn ssh(s: &mut AppState) {
    filled(s);
    let Some(form) = form(s) else { return };
    form.draft.use_ssh = true;
    for (field, text) in [
        (TextField::SshHost, "bastion.example.com"),
        (TextField::SshUser, "deploy"),
        (TextField::SshIdentity, "~/.ssh/id_ed25519"),
    ] {
        form.set_field(field, text.to_owned());
    }
    form.pane = Pane::Ssh;
}

/// The TLS page of a MySQL connection that checks the server's certificate and shows its own.
pub fn tls(s: &mut AppState) {
    filled(s);
    let Some(form) = form(s) else { return };
    form.set_driver(DriverKind::MySql);
    form.draft.tls_mode = TlsMode::VerifyFull;
    for (field, text) in [
        (TextField::ClientCert, "~/certificates/app.pem"),
        (TextField::ClientKey, "~/certificates/app-key.pem"),
    ] {
        form.set_field(field, text.to_owned());
    }
    form.pane = Pane::Tls;
}

/// The form filled from a pasted URL, its password in the password field.
pub fn from_url(s: &mut AppState) {
    show(s, populated());
    let url = "postgres://app:generated-scene-password@db.example.com/orders";
    super::open_on_url(s, Some(url.to_owned()));
}
