use std::sync::{Arc, Mutex};

use quary_core::connection::{ConnectionStore, Environment, Storage, StorageError, TlsMode};
use quary_core::secrets::{MemorySecrets, Secrets};
use rune::Tx;

use super::commands::{CANCEL, SAVE, STOP_TEST, TEST};
use super::*;
use crate::commands as registry;
use crate::welcome::{EDIT, NEW, Saved, Welcome};
use crate::windows::{MAIN, Role};

const SECRET: &str = "generated-test-secret";

#[derive(Default)]
struct Held(Mutex<Option<Vec<u8>>>);

impl Held {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap().clone().unwrap_or_default();
        String::from_utf8(bytes).unwrap()
    }
}

impl Storage for Held {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        *self.0.lock().unwrap() = Some(bytes.to_vec());
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        Ok("aside".into())
    }
}

struct Fixture {
    s: AppState,
    storage: Arc<Held>,
    secrets: Arc<MemorySecrets>,
    saved: ConnectionId,
}

fn fixture() -> Fixture {
    let secrets = Arc::new(MemorySecrets::new());
    let mut s = AppState::new(None);
    s.welcome = Welcome::with_secrets(secrets.clone());
    s.windows.opened(MAIN, Role::Welcome);
    let storage = Arc::new(Held::default());
    s.welcome.storage = Some(storage.clone());
    let mut store = ConnectionStore::new();
    let mut config = ConnectionConfig::new("Orders", DriverKind::Postgres);
    config.host = "db.example.com".into();
    config.user = Some("app".into());
    config.environment = Environment::Production;
    let saved = config.id.clone();
    store.create(config).unwrap();
    s.welcome.saved = Saved::Loaded(store);
    s.welcome.select(&saved);
    Fixture {
        s,
        storage,
        secrets,
        saved,
    }
}

fn tx() -> Tx {
    Tx::default()
}

fn form(s: &AppState) -> &ConnectionForm {
    s.welcome.form.as_ref().expect("the form is open")
}

fn form_mut(s: &mut AppState) -> &mut ConnectionForm {
    s.welcome.form.as_mut().expect("the form is open")
}

fn type_in(s: &mut AppState, edit: Edit, text: &str) {
    text_mut(s, edit).replace_text(text);
    with_form(s, |form| form.typed(edit));
}

fn echo_password(_: &ConnectionConfig, password: Option<&Password>) -> Result<String, String> {
    match password {
        Some(password) => Ok(format!("given {}", password.expose())),
        None => Err("no password".into()),
    }
}

fn saved_password(f: &Fixture, id: &ConnectionId) -> Option<String> {
    f.secrets
        .get(id, SecretKind::DatabasePassword)
        .unwrap()
        .map(|p| p.expose().to_owned())
}

#[test]
fn new_opens_an_empty_form_and_edit_one_filled_from_the_store() {
    let mut f = fixture();
    assert!(registry::invoke(&mut f.s, NEW, &mut tx()));
    assert!(!form(&f.s).editing);
    assert_eq!(form(&f.s).draft.name, "");
    assert!(form(&f.s).fields[&TextField::Name].focused);
    assert!(registry::invoke(&mut f.s, CANCEL, &mut tx()));
    assert!(f.s.welcome.form.is_none());
    assert!(registry::invoke(&mut f.s, EDIT, &mut tx()));
    let form = form(&f.s);
    assert!(form.editing && !form.is_dirty());
    assert_eq!(form.fields[&TextField::Host].text, "db.example.com");
    assert_eq!(form.url.text, "postgres://app@db.example.com");
    assert_eq!(form.draft.id(), &f.saved);
}

#[test]
fn a_pasted_url_fills_the_fields_and_its_password_moves_to_the_secure_field() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(
        &mut f.s,
        Edit::Url,
        &format!("postgres://shop:{SECRET}@[::1]:6543/shop"),
    );
    let form = form(&f.s);
    assert_eq!(form.url.text, "postgres://shop@[::1]:6543/shop");
    assert!(!form.url.text.contains(SECRET));
    assert_eq!(form.password.text, SECRET);
    assert!(form.password.is_secure() && form.password_touched);
    assert_eq!(form.fields[&TextField::Host].text, "::1");
    assert_eq!(form.fields[&TextField::Port].text, "6543");
    assert_eq!(form.fields[&TextField::Name].text, "shop@::1");
    assert_eq!(form.url_error, None);
}

#[test]
fn a_password_typed_into_the_url_leaves_it_once_the_field_is_left() {
    let mut f = fixture();
    open(&mut f.s, None);
    let url = format!("postgres://app:{SECRET}@db.example.com:6543/shop");
    for end in 1..=url.len() {
        text_mut(&mut f.s, Edit::Url).replace_text(&url[..end]);
        with_form(&mut f.s, |form| form.typed(Edit::Url));
    }
    assert_eq!(form(&f.s).url.text, url, "typing is not interrupted");
    assert_eq!(form(&f.s).password.text, SECRET);
    assert_eq!(form(&f.s).fields[&TextField::Host].text, "db.example.com");
    with_form(&mut f.s, ConnectionForm::settle_url);
    assert_eq!(form(&f.s).url.text, "postgres://app@db.example.com:6543/shop");
}

#[test]
fn a_url_that_does_not_parse_says_why_without_the_password() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(
        &mut f.s,
        Edit::Url,
        &format!("postgres://app:{SECRET}@localhost:0/shop"),
    );
    let form = form(&f.s);
    let error = form.url_error.clone().expect("the URL is refused");
    assert!(error.contains("port") && !error.contains(SECRET), "{error}");
    assert_eq!(form.password.text, "");
    assert_eq!(form.fields[&TextField::Host].text, "localhost");
}

#[test]
fn typing_in_a_field_rewrites_the_url() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::User), "app");
    type_in(&mut f.s, Edit::Field(TextField::Database), "my shop");
    assert_eq!(form(&f.s).url.text, "postgres://app@localhost/my%20shop");
    with_form(&mut f.s, |form| form.set_driver(DriverKind::MySql));
    assert_eq!(form(&f.s).fields[&TextField::Port].text, "3306");
    assert_eq!(form(&f.s).url.text, "mysql://app@localhost/my%20shop");
}

#[test]
fn saving_a_new_connection_writes_the_store_and_the_password_only_to_the_keychain() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::Name), "Local shop");
    type_in(&mut f.s, Edit::Password, SECRET);
    with_form(&mut f.s, |form| form.draft.tls_mode = TlsMode::Require);
    let id = form(&f.s).draft.id().clone();
    assert!(registry::invoke(&mut f.s, SAVE, &mut tx()));
    assert!(f.s.welcome.form.is_none());
    let config = f.s.welcome.store().and_then(|store| store.connection(&id)).cloned();
    let config = config.expect("the connection is stored");
    assert_eq!(
        (config.name.as_str(), config.tls.mode),
        ("Local shop", TlsMode::Require)
    );
    assert_eq!(f.s.welcome.selected.as_ref(), Some(&id));
    let written = f.storage.text();
    assert!(written.contains("Local shop") && !written.contains(SECRET));
    assert_eq!(saved_password(&f, &id).as_deref(), Some(SECRET));
}

#[test]
fn never_save_keeps_the_password_for_the_session_only() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::Name), "Local shop");
    type_in(&mut f.s, Edit::Password, SECRET);
    with_form(&mut f.s, |form| form.never_save = true);
    let id = form(&f.s).draft.id().clone();
    save(&mut f.s, false);
    assert_eq!(saved_password(&f, &id), None);
    let kept = f.s.welcome.vault.get(&id, SecretKind::DatabasePassword).unwrap();
    assert_eq!(kept.map(|p| p.expose().to_owned()).as_deref(), Some(SECRET));
}

#[test]
fn editing_leaves_the_saved_password_unless_it_is_typed_over_or_cleared() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new("before"))
        .unwrap();
    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Field(TextField::Name), "Orders replica");
    save(&mut f.s, false);
    assert_eq!(saved_password(&f, &id).as_deref(), Some("before"));
    let stored = f.s.welcome.store().and_then(|store| store.connection(&id)).cloned();
    assert_eq!(stored.map(|c| c.name).as_deref(), Some("Orders replica"));
    assert_eq!(f.s.welcome.store().map(|s| s.connections().len()), Some(1));

    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Password, "after");
    save(&mut f.s, false);
    assert_eq!(saved_password(&f, &id).as_deref(), Some("after"));

    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Password, "");
    save(&mut f.s, false);
    assert_eq!(saved_password(&f, &id), None);
}

#[test]
fn a_form_with_problems_stays_open_and_shows_the_page_that_has_them() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::Name), "Tunnelled");
    with_form(&mut f.s, |form| {
        form.draft.use_ssh = true;
        form.pane = Pane::Details;
    });
    assert_eq!(form(&f.s).problem(TextField::SshHost), None, "problems wait for a save");
    assert!(registry::invoke(&mut f.s, SAVE, &mut tx()));
    let form = form(&f.s);
    assert_eq!(form.pane, Pane::Ssh);
    assert_eq!(form.problems_in(Pane::Ssh), 1);
    assert_eq!(
        form.problem(TextField::SshHost),
        Some("Give the SSH server to tunnel through.")
    );
    assert_eq!(f.s.welcome.store().map(|s| s.connections().len()), Some(1));
}

#[test]
fn closing_asks_only_when_there_are_edits() {
    let mut f = fixture();
    open(&mut f.s, None);
    request_close(&mut f.s);
    assert!(f.s.welcome.form.is_none());
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::Name), "Draft");
    request_close(&mut f.s);
    assert!(form(&f.s).confirm_discard);
    discard(&mut f.s);
    assert!(f.s.welcome.form.is_none());
    assert_eq!(f.s.welcome.store().map(|s| s.connections().len()), Some(1));
}

#[test]
fn a_test_connects_with_the_typed_password_and_shows_the_answer() {
    let mut f = fixture();
    open(&mut f.s, None);
    type_in(&mut f.s, Edit::Field(TextField::Name), "Local shop");
    form_mut(&mut f.s).probe = echo_password;
    assert!(registry::invoke(&mut f.s, TEST, &mut tx()));
    assert_eq!(form(&f.s).test, Test::Failed("no password".into()));
    type_in(&mut f.s, Edit::Password, SECRET);
    assert_eq!(form(&f.s).test, Test::Idle, "an edit clears the result");
    assert!(registry::invoke(&mut f.s, TEST, &mut tx()));
    assert_eq!(form(&f.s).test, Test::Passed(format!("given {SECRET}")));
}

#[test]
fn a_test_of_an_edited_connection_reads_the_saved_password() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new("from the keychain"))
        .unwrap();
    open(&mut f.s, Some(&id));
    form_mut(&mut f.s).probe = echo_password;
    test(&mut f.s);
    assert_eq!(form(&f.s).test, Test::Passed("given from the keychain".into()));
}

#[test]
fn a_form_with_problems_is_not_tested_and_stop_waits_for_a_test() {
    let mut f = fixture();
    open(&mut f.s, None);
    form_mut(&mut f.s).probe = echo_password;
    assert!(!registry::is_enabled(&f.s, STOP_TEST));
    test(&mut f.s);
    assert_eq!(form(&f.s).test, Test::Idle);
    assert!(form(&f.s).checked);
    with_form(&mut f.s, |form| form.set_driver(DriverKind::Sqlite));
    assert!(!registry::is_enabled(&f.s, TEST), "Quary has no SQLite driver yet");
    assert_eq!(form(&f.s).panes(), [Pane::Connection, Pane::Details]);
}

#[test]
fn the_form_commands_wait_for_an_open_form_in_the_welcome_window() {
    let mut f = fixture();
    for id in [SAVE, TEST, CANCEL] {
        assert!(!registry::is_enabled(&f.s, id), "{id}");
    }
    open(&mut f.s, None);
    for id in [SAVE, TEST, CANCEL] {
        assert!(registry::is_enabled(&f.s, id), "{id}");
    }
    crate::windows::open_workspace(&mut f.s, crate::source::Source::demo());
    assert!(!registry::is_enabled(&f.s, SAVE));
}

#[test]
fn each_form_opened_has_an_id_of_its_own() {
    let mut f = fixture();
    open(&mut f.s, None);
    let first = form(&f.s).generation;
    discard(&mut f.s);
    open(&mut f.s, None);
    assert_ne!(form(&f.s).generation, first);
}

#[test]
fn every_field_belongs_to_a_page() {
    assert_eq!(Pane::of(TextField::Port), Pane::Connection);
    assert_eq!(Pane::of(TextField::ClientKey), Pane::Tls);
    assert_eq!(Pane::of(TextField::SshJump), Pane::Ssh);
    let labels: Vec<_> = [Pane::Connection, Pane::Details, Pane::Tls, Pane::Ssh]
        .iter()
        .map(|p| p.label())
        .collect();
    assert_eq!(labels, ["Connection", "Details", "TLS", "SSH"]);
}
