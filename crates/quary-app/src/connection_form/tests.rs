use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use quary_core::connection::{ConnectionStore, Environment, TlsMode};
use quary_core::secrets::{MemorySecrets, SecretOp, Secrets, SecretsError};
use quary_core::selection::CellAt;
use quary_core::storage::{Storage, StorageError};
use rune::Tx;

use super::commands::{CANCEL, SAVE, SAVE_AND_CONNECT, STOP_TEST, TEST};
use super::*;
use crate::commands as registry;
use crate::source::Source;
use crate::table_tab::TableTab;
use crate::table_tab::edit::{Begin, Then};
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

/// A Keychain stand-in that can refuse to delete.
#[derive(Default)]
struct Keychain {
    held: MemorySecrets,
    refuse_delete: AtomicBool,
}

impl Secrets for Keychain {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        self.held.get(connection, kind)
    }

    fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError> {
        self.held.set(connection, kind, secret)
    }

    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        match self.refuse_delete.load(Ordering::Relaxed) {
            true => Err(SecretsError::new(SecretOp::Delete, connection, kind, "denied")),
            false => self.held.delete(connection, kind),
        }
    }
}

struct Fixture {
    s: AppState,
    storage: Arc<Held>,
    secrets: Arc<Keychain>,
    saved: ConnectionId,
}

fn fixture() -> Fixture {
    let secrets = Arc::new(Keychain::default());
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
fn a_refused_url_is_neither_saved_nor_tested_until_it_is_put_right() {
    let mut f = fixture();
    let id = f.saved.clone();
    open(&mut f.s, Some(&id));
    form_mut(&mut f.s).probe = echo_password;
    form_mut(&mut f.s).pane = Pane::Details;
    type_in(&mut f.s, Edit::Url, "postgres://app@elsewhere.example.com:0/shop");
    for command in [SAVE, SAVE_AND_CONNECT, TEST] {
        form_mut(&mut f.s).focus(Edit::Password);
        assert!(registry::invoke(&mut f.s, command, &mut tx()));
        let form = form(&f.s);
        assert!(form.url_error.is_some(), "{command}");
        assert_eq!(form.test, Test::Idle, "{command}");
        assert_eq!(form.pane, Pane::Connection, "{command}");
        assert!(form.url.focused && !form.password.focused, "{command}");
    }
    let host = |f: &Fixture| {
        let store = f.s.welcome.store().expect("the connections are loaded");
        store.connection(&id).map(|config| config.host.clone())
    };
    assert_eq!(host(&f).as_deref(), Some("db.example.com"));
    type_in(&mut f.s, Edit::Url, "postgres://app@elsewhere.example.com/shop");
    assert!(registry::invoke(&mut f.s, SAVE, &mut tx()));
    assert!(f.s.welcome.form.is_none());
    assert_eq!(host(&f).as_deref(), Some("elsewhere.example.com"));
}

/// What is saved in `store`, with `option` added to its only connection by hand.
fn with_option(store: &ConnectionStore, option: &str) -> ConnectionStore {
    let mut file: serde_json::Value = serde_json::from_slice(&store.to_bytes().unwrap()).unwrap();
    file["connections"][0]["options"] = serde_json::json!({ option: "127.0.0.1" });
    ConnectionStore::from_bytes(&serde_json::to_vec(&file).unwrap()).unwrap()
}

#[test]
fn a_saved_connection_that_is_refused_can_be_repaired_in_the_form() {
    let mut f = fixture();
    let id = f.saved.clone();
    let refused = with_option(f.s.welcome.store().unwrap(), "hostaddr");
    f.s.welcome.saved = Saved::Loaded(refused);
    open(&mut f.s, Some(&id));
    assert_eq!(form(&f.s).url.text, "postgres://app@db.example.com?hostaddr=127.0.0.1");
    save(&mut f.s, false);
    let notice = form(&f.s).notice.clone().expect("it is refused as it is");
    assert!(notice.contains("hostaddr") && !notice.contains("127.0.0.1"), "{notice}");
    type_in(&mut f.s, Edit::Url, "postgres://app@db.example.com");
    save(&mut f.s, false);
    assert!(f.s.welcome.form.is_none());
    let store = f.s.welcome.store().unwrap();
    assert_eq!(
        store.connection(&id).and_then(|config| config.overriding_option()),
        None
    );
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
fn saving_keeps_the_history_switch_as_it_was_turned_while_the_form_was_open() {
    let mut f = fixture();
    let id = f.saved.clone();
    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Field(TextField::Name), "Orders replica");
    let store = f.s.welcome.store_mut().expect("the store is loaded");
    let mut config = store.connection(&id).cloned().expect("it is stored");
    config.no_history = true;
    store.update(config).unwrap();
    save(&mut f.s, false);
    let stored = f.s.welcome.store().and_then(|store| store.connection(&id));
    assert_eq!(
        stored.map(|config| (config.name.as_str(), config.no_history)),
        Some(("Orders replica", true))
    );
}

#[test]
fn saving_the_connection_of_a_window_takes_its_history_switch_along() {
    for is_recording in [true, false] {
        let mut f = fixture();
        let url = Password::new("postgres://app@localhost/shop".to_owned());
        let window = f.s.open(Source::from_url(&url).expect("the URL is right"));
        let w = f.s.workspace(window).expect("it was just opened");
        w.history.journal.set_recording(is_recording);
        let unsaved = w.source.unsaved.clone().expect("it can be saved");
        open_unsaved(&mut f.s, &unsaved, window);
        with_form(&mut f.s, |form| form.set_field(TextField::Name, "Shop".into()));
        let id = form(&f.s).draft.id().clone();
        save(&mut f.s, false);
        let stored = f.s.welcome.store().and_then(|store| store.connection(&id));
        assert_eq!(stored.map(|config| config.no_history), Some(!is_recording));
    }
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
    with_form(&mut f.s, |form| form.set_driver(DriverKind::Demo));
    assert!(!registry::is_enabled(&f.s, TEST), "no connection is of this kind");
    with_form(&mut f.s, |form| form.set_driver(DriverKind::MySql));
    assert!(registry::is_enabled(&f.s, TEST));
    with_form(&mut f.s, |form| form.set_driver(DriverKind::Sqlite));
    assert!(registry::is_enabled(&f.s, TEST));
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
fn a_kind_without_a_driver_says_why_it_cannot_be_tested_or_opened() {
    let mut f = fixture();
    open(&mut f.s, None);
    assert_eq!(registry::missing(&f.s, TEST), None);
    with_form(&mut f.s, |form| form.set_driver(DriverKind::Demo));
    for id in [TEST, SAVE_AND_CONNECT] {
        assert!(!registry::is_enabled(&f.s, id), "{id}");
        let reason = registry::missing(&f.s, id);
        assert_eq!(reason.as_deref(), Some("Quary cannot connect to Demo databases yet."));
    }
    assert!(registry::is_enabled(&f.s, SAVE));
    assert_eq!(registry::missing(&f.s, SAVE), None);

    let mut rt = rune::Runtime::new(f.s, crate::view::view, (900.0, 800.0), rune::Env::new(false, 2.0));
    rt.frame(0.0);
    for key in ["connection-form/test", "connection-form/save_and_connect"] {
        let button = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
        let button = button.unwrap_or_else(|| panic!("no {key}"));
        assert!(button.disabled, "{key}");
        assert_eq!(
            button.help.as_deref(),
            Some("Quary cannot connect to Demo databases yet."),
            "{key}"
        );
    }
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

fn session_password(f: &Fixture, id: &ConnectionId) -> Option<String> {
    let kept = f.s.welcome.vault.get(id, SecretKind::DatabasePassword).unwrap();
    kept.map(|p| p.expose().to_owned())
}

fn keep_for_session(f: &mut Fixture) -> ConnectionId {
    let id = f.saved.clone();
    f.s.welcome
        .vault
        .remember(
            &id,
            SecretKind::DatabasePassword,
            &Password::new(SECRET),
            Persistence::NeverSave,
        )
        .unwrap();
    id
}

#[test]
fn the_keychain_box_opens_as_the_password_is_kept() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new(SECRET))
        .unwrap();
    open(&mut f.s, Some(&id));
    assert!(!form(&f.s).never_save && !form(&f.s).is_dirty());
    discard(&mut f.s);

    let id = keep_for_session(&mut f);
    open(&mut f.s, Some(&id));
    assert!(form(&f.s).never_save && !form(&f.s).is_dirty());
}

#[test]
fn ticking_the_keychain_box_is_an_edit_that_asks_before_closing() {
    let mut f = fixture();
    let id = f.saved.clone();
    open(&mut f.s, Some(&id));
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    assert!(form(&f.s).is_dirty());
    request_close(&mut f.s);
    assert!(form(&f.s).confirm_discard);
    with_form(&mut f.s, |form| form.confirm_discard = false);
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    assert!(!form(&f.s).is_dirty());
    request_close(&mut f.s);
    assert!(f.s.welcome.form.is_none());
}

#[test]
fn ticking_the_box_and_saving_moves_the_saved_password_to_the_session() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new(SECRET))
        .unwrap();
    open(&mut f.s, Some(&id));
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    save(&mut f.s, false);
    assert!(f.s.welcome.form.is_none());
    assert_eq!(saved_password(&f, &id), None);
    assert_eq!(session_password(&f, &id).as_deref(), Some(SECRET));
    open(&mut f.s, Some(&id));
    assert!(form(&f.s).never_save);
}

#[test]
fn unticking_the_box_saves_the_session_password_in_the_keychain() {
    let mut f = fixture();
    let id = keep_for_session(&mut f);
    open(&mut f.s, Some(&id));
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    save(&mut f.s, false);
    assert!(f.s.welcome.form.is_none());
    assert_eq!(saved_password(&f, &id).as_deref(), Some(SECRET));
    assert!(!f.s.welcome.vault.in_session(&id, SecretKind::DatabasePassword));
}

#[test]
fn unticking_the_box_without_a_session_password_asks_for_one() {
    let mut f = fixture();
    let id = keep_for_session(&mut f);
    open(&mut f.s, Some(&id));
    f.s.welcome.vault.forget(&id, SecretKind::DatabasePassword).unwrap();
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    save(&mut f.s, false);
    assert_eq!(form(&f.s).notice.as_deref(), Some(NEEDS_PASSWORD));
    assert!(form(&f.s).password.focused);
    type_in(&mut f.s, Edit::Password, SECRET);
    save(&mut f.s, false);
    assert!(f.s.welcome.form.is_none());
    assert_eq!(saved_password(&f, &id).as_deref(), Some(SECRET));
}

#[test]
fn a_keychain_that_refuses_the_delete_changes_nothing_and_says_why() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new(SECRET))
        .unwrap();
    f.secrets.refuse_delete.store(true, Ordering::Relaxed);
    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Field(TextField::Name), "Orders replica");
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    save(&mut f.s, false);
    let notice = form(&f.s).notice.clone().unwrap_or_default();
    assert!(notice.contains("denied") && !notice.contains(SECRET), "{notice}");
    assert!(form(&f.s).is_dirty());
    assert_eq!(saved_password(&f, &id).as_deref(), Some(SECRET));
    assert!(!f.s.welcome.vault.in_session(&id, SecretKind::DatabasePassword));
    let stored = f.s.welcome.store().and_then(|store| store.connection(&id)).cloned();
    assert_eq!(stored.map(|c| c.name).as_deref(), Some("Orders"));
}

#[test]
fn a_new_password_kept_for_the_session_leaves_the_keychain_one_when_its_delete_is_refused() {
    let mut f = fixture();
    let id = f.saved.clone();
    f.secrets
        .set(&id, SecretKind::DatabasePassword, &Password::new(SECRET))
        .unwrap();
    f.secrets.refuse_delete.store(true, Ordering::Relaxed);
    open(&mut f.s, Some(&id));
    type_in(&mut f.s, Edit::Password, "after");
    with_form(&mut f.s, ConnectionForm::toggle_never_save);
    save(&mut f.s, false);
    let notice = f.s.welcome.notice.clone().unwrap_or_default();
    assert!(notice.contains("denied") && !notice.contains("after"), "{notice}");
    assert_eq!(session_password(&f, &id).as_deref(), Some(SECRET));
}

fn open_window(f: &mut Fixture, id: &ConnectionId) -> crate::workspace::WorkspaceId {
    let config = f.s.welcome.store().unwrap().connection(id).unwrap().clone();
    f.s.open(crate::source::Source::saved(&config, None).unwrap())
}

fn marking(s: &AppState, id: crate::workspace::WorkspaceId) -> (String, Option<String>, Option<Environment>) {
    let source = &s.workspace(id).expect("the window is open").source;
    (source.name.clone(), source.colour.clone(), source.environment)
}

fn target(s: &AppState, id: crate::workspace::WorkspaceId) -> String {
    let source = &s.workspace(id).expect("the window is open").source;
    source.target().expect("it connects directly").as_str().to_owned()
}

/// Edits the connection `id` with `edit` in its form and saves it.
fn edit_and_save(s: &mut AppState, id: &ConnectionId, edit: impl FnOnce(&mut ConnectionForm)) {
    open(s, Some(id));
    with_form(s, edit);
    save(s, false);
    assert!(s.welcome.form.is_none(), "the edit was saved");
}

#[test]
fn saving_an_edit_marks_every_open_window_of_that_connection_and_no_other() {
    let mut f = fixture();
    let mut other = ConnectionConfig::new("Billing", DriverKind::Postgres);
    other.host = "db.example.com".into();
    other.user = Some("app".into());
    let other_id = other.id.clone();
    f.s.welcome.store_mut().unwrap().create(other).unwrap();
    let saved = f.saved.clone();
    let windows = [open_window(&mut f, &saved), open_window(&mut f, &saved)];
    let unrelated = open_window(&mut f, &other_id);
    let demo = f.s.open(crate::source::Source::demo());
    edit_and_save(&mut f.s, &saved, |form| {
        form.set_field(TextField::Name, "Orders staging".into());
        form.draft.colour = Some("#ff9500".into());
        form.draft.set_environment(Environment::Staging);
    });
    for window in windows {
        assert_eq!(
            marking(&f.s, window),
            (
                "Orders staging".to_owned(),
                Some("#ff9500".to_owned()),
                Some(Environment::Staging)
            )
        );
        assert_eq!(f.s.workspace(window).unwrap().title(), "Orders staging");
    }
    assert_eq!(
        marking(&f.s, unrelated),
        ("Billing".to_owned(), None, Some(Environment::Local))
    );
    assert_eq!(marking(&f.s, demo), ("Demo".to_owned(), None, None));
}

#[test]
fn a_window_keeps_its_marking_and_its_server_when_the_connection_moves_elsewhere() {
    let mut f = fixture();
    let saved = f.saved.clone();
    let window = open_window(&mut f, &saved);
    let (before, server) = (marking(&f.s, window), target(&f.s, window));
    assert_eq!(before.2, Some(Environment::Production));
    edit_and_save(&mut f.s, &saved, |form| {
        form.set_field(TextField::Name, "Orders local".into());
        form.set_field(TextField::Host, "localhost".into());
        form.draft.set_environment(Environment::Local);
    });
    assert_eq!(marking(&f.s, window), before);
    assert_eq!(
        target(&f.s, window),
        server,
        "a reconnect goes where the window was opened"
    );
    let reopened = open_window(&mut f, &saved);
    assert_eq!(marking(&f.s, reopened).2, Some(Environment::Local));
    assert!(target(&f.s, reopened).contains("localhost"));
    edit_and_save(&mut f.s, &saved, |form| {
        form.set_field(TextField::Host, "db.example.com".into());
    });
    let back = marking(&f.s, window);
    assert_eq!(back.0, "Orders local", "it is that connection again");
    assert_eq!(
        back.2,
        Some(Environment::Production),
        "Local was only ever said of localhost"
    );
    assert_eq!(marking(&f.s, reopened).2, Some(Environment::Local));
    assert!(target(&f.s, reopened).contains("localhost"));
}

#[test]
fn a_window_is_marked_production_by_a_save_that_also_changes_the_user_and_database() {
    let mut f = fixture();
    let saved = f.saved.clone();
    edit_and_save(&mut f.s, &saved, |form| form.draft.set_environment(Environment::Local));
    let window = open_window(&mut f, &saved);
    assert_eq!(marking(&f.s, window).2, Some(Environment::Local));
    edit_and_save(&mut f.s, &saved, |form| {
        form.set_field(TextField::User, "readonly".into());
        form.set_field(TextField::Database, "orders".into());
        form.draft.set_environment(Environment::Production);
    });
    assert_eq!(marking(&f.s, window).2, Some(Environment::Production));
    edit_and_save(&mut f.s, &saved, |form| form.draft.set_environment(Environment::Local));
    assert_eq!(
        marking(&f.s, window).2,
        Some(Environment::Production),
        "Local was said of another database"
    );
}

#[test]
fn a_window_takes_production_from_an_edit_that_writes_its_host_another_way() {
    let mut f = fixture();
    let saved = f.saved.clone();
    edit_and_save(&mut f.s, &saved, |form| form.draft.set_environment(Environment::Local));
    let window = open_window(&mut f, &saved);
    let server = target(&f.s, window);
    edit_and_save(&mut f.s, &saved, |form| {
        form.set_field(TextField::Host, "db".into());
        form.draft.set_environment(Environment::Production);
    });
    assert_eq!(marking(&f.s, window).2, Some(Environment::Production));
    assert_eq!(target(&f.s, window), server, "it stays on its server");
}

#[test]
fn a_window_whose_connection_was_deleted_stays_as_it_was() {
    let mut f = fixture();
    let saved = f.saved.clone();
    let window = open_window(&mut f, &saved);
    let (before, server) = (marking(&f.s, window), target(&f.s, window));
    welcome::delete(&mut f.s, &saved);
    assert!(f.s.welcome.store().unwrap().connection(&saved).is_none());
    assert_eq!(marking(&f.s, window), before);
    assert_eq!(target(&f.s, window), server);
}

#[test]
fn the_empty_ca_field_says_what_its_mode_does_without_one() {
    for mode in TlsMode::ALL {
        let shown = super::view::ca_placeholder(mode);
        assert_eq!(shown == "Required", mode.needs_ca_file(), "{mode:?}: {shown}");
        assert_eq!(
            shown.contains("system"),
            mode == TlsMode::VerifyFull,
            "{mode:?}: {shown}"
        );
    }
}

#[test]
fn a_url_opens_the_form_filled_with_its_password_in_the_password_field() {
    let mut f = fixture();
    open_on_url(&mut f.s, Some(format!("postgres://app:{SECRET}@localhost/shop")));
    let form = form(&f.s);
    assert_eq!(form.draft.text(TextField::Database), "shop");
    assert_eq!(form.url.text, "postgres://app@localhost/shop");
    assert_eq!(form.password.text, SECRET);
    assert!(form.password_touched && !form.editing);
    assert!(form.fields[&TextField::Name].focused);
}

#[test]
fn without_a_url_or_with_a_broken_one_the_url_field_has_focus() {
    let mut f = fixture();
    for (url, problem) in [(None, false), (Some("postgres://localhost:port/shop".to_owned()), true)] {
        open_on_url(&mut f.s, url);
        let form = form(&f.s);
        assert!(form.url.focused && !form.fields[&TextField::Name].focused);
        assert_eq!(form.url_error.is_some(), problem);
    }
}

/// The fixture with a window on its saved connection, which nothing listens for.
fn failed_window(f: &mut Fixture) -> WorkspaceId {
    let store = f.s.welcome.store_mut().unwrap();
    let mut config = store.connection(&f.saved).unwrap().clone();
    config.host = "127.0.0.1".into();
    config.port = Some(1);
    store.update(config).unwrap();
    welcome::connect(&mut f.s, &f.saved);
    let w = f.s.workspaces.last_mut().expect("a window opened");
    w.active_query_mut().expect("it opens with a query tab").sql = TextEdit::new("SELECT 1");
    w.id
}

#[test]
fn a_window_edits_its_connection_and_saving_connects_it_again_under_its_tabs() {
    for save in [SAVE, SAVE_AND_CONNECT] {
        let mut f = fixture();
        let window = failed_window(&mut f);
        assert!(registry::invoke(&mut f.s, "connection.edit", &mut tx()));
        assert!(f.s.windows.welcome_active());
        assert_eq!(form(&f.s).draft.id(), &f.saved);
        with_form(&mut f.s, |form| form.set_field(TextField::Name, "Orders 2".into()));
        assert!(registry::invoke(&mut f.s, save, &mut tx()));
        assert_eq!(f.s.workspaces.len(), 1, "no second window opened");
        let w = f.s.current().expect("its window came forward");
        assert_eq!((w.id, w.source.name.as_str()), (window, "Orders 2"));
        assert_eq!(w.active_query().map(|q| q.sql.text.as_str()), Some("SELECT 1"));
    }
}

#[test]
fn a_window_closed_while_its_connection_was_edited_opens_anew_only_when_asked() {
    for (save, windows) in [(SAVE, 0), (SAVE_AND_CONNECT, 1)] {
        let mut f = fixture();
        let window = failed_window(&mut f);
        assert!(registry::invoke(&mut f.s, "connection.edit", &mut tx()));
        f.s.close_workspace(window);
        assert!(registry::invoke(&mut f.s, save, &mut tx()));
        assert_eq!(f.s.workspaces.len(), windows);
    }
}

#[test]
fn a_window_in_use_again_keeps_its_connection_and_the_welcome_window_says_so() {
    for (save, windows) in [(SAVE, 1), (SAVE_AND_CONNECT, 2)] {
        let mut f = fixture();
        let window = failed_window(&mut f);
        assert!(registry::invoke(&mut f.s, "connection.edit", &mut tx()));
        f.s.workspace_mut(window).expect("the window is open").conn = crate::workspace::Conn::Ready("orders".into());
        assert!(registry::invoke(&mut f.s, save, &mut tx()));
        assert_eq!(f.s.workspaces.len(), windows);
        let notice = f.s.welcome.notice.clone().expect("it says what happened");
        assert!(notice.contains("kept its connection"), "{notice}");
    }
}

/// [`failed_window`] with a table tab behind its query, which has one staged edit.
fn edited_window(f: &mut Fixture) -> WorkspaceId {
    let window = failed_window(f);
    let demo = f.s.open(Source::demo());
    let w = f.s.workspace_mut(demo).expect("it was just opened");
    w.connect();
    let lines = w.tables.iter().position(|table| table.object.name == "order_lines");
    w.open_table(lines.expect("the demo has order lines"));
    let table = w.active_table_mut().expect("the table is shown");
    let typed = Begin::Typed("Standing desk".into());
    table
        .edit_cell(CellAt::new(2, 3), typed)
        .expect("the cell can be edited");
    table.finish_edit(Then::Stay).expect("the column takes a text");
    let tab = w.tabs.pop().expect("the table's tab is the last");
    f.s.close_workspace(demo);
    f.s.workspace_mut(window).expect("it is open").tabs.push(tab);
    assert_eq!(edited_rows(&f.s, window), 1);
    window
}

fn edited_rows(s: &AppState, window: WorkspaceId) -> usize {
    let w = s.workspace(window).expect("the window is open");
    let tables = w.tabs.iter().filter_map(crate::workspace::Tab::as_table);
    tables.map(TableTab::edited_rows).sum()
}

#[test]
fn a_window_with_edits_connects_again_with_another_password_and_keeps_them() {
    let mut f = fixture();
    let window = edited_window(&mut f);
    assert!(registry::invoke(&mut f.s, "connection.edit", &mut tx()));
    type_in(&mut f.s, Edit::Password, SECRET);
    assert!(registry::invoke(&mut f.s, SAVE, &mut tx()));
    assert!(f.s.welcome.form.is_none() && f.s.welcome.notice.is_none());
    assert!(
        target(&f.s, window).contains(SECRET),
        "it connects with the new password"
    );
    assert_eq!(edited_rows(&f.s, window), 1);
}

#[test]
fn a_window_with_edits_never_takes_another_server_or_database() {
    let changes = [
        (TextField::Host, "localhost"),
        (TextField::Host, "/var/run/postgresql"),
        (TextField::Port, "2"),
        (TextField::Database, "archive"),
    ];
    for ((field, text), save) in changes.into_iter().zip([SAVE, SAVE_AND_CONNECT].into_iter().cycle()) {
        let mut f = fixture();
        let window = edited_window(&mut f);
        let before = target(&f.s, window);
        assert!(registry::invoke(&mut f.s, "connection.edit", &mut tx()));
        with_form(&mut f.s, |form| form.set_field(field, text.into()));
        assert!(registry::invoke(&mut f.s, save, &mut tx()));
        assert_eq!(
            form(&f.s).notice.as_deref(),
            Some(
                "This window has edits made on 127.0.0.1:1. Commit or discard them first, or open the connection in \
                 a new window."
            ),
            "{text}"
        );
        assert_eq!((target(&f.s, window), edited_rows(&f.s, window)), (before, 1), "{text}");
        let elsewhere = form(&f.s).draft.to_config().expect("the form is right");
        let source = Source::saved(&elsewhere, None).expect("there is a driver for it");
        let w = f.s.workspace_mut(window).expect("the window is open");
        assert!(
            !w.takes(&source),
            "an edit made while the password was stored counts too"
        );
        w.tabs.pop();
        assert!(w.takes(&source));
        assert!(registry::invoke(&mut f.s, save, &mut tx()));
        assert!(f.s.welcome.form.is_none(), "nothing is left that could go elsewhere");
    }
}
