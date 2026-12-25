use std::sync::Mutex;

use quary_core::connection::{DriverKind, Environment, Password};
use quary_core::object::ObjectRef;
use quary_core::secrets::{MemorySecrets, SecretOp, SecretsError};
use quary_core::storage::StorageError;
use rune::Tx;

use super::intro::Start;
use super::*;
use crate::commands as registry;
use crate::windows::{MAIN, Role};

#[derive(Default)]
struct Held(Mutex<Option<Vec<u8>>>);

impl Held {
    fn stored(&self) -> ConnectionStore {
        let bytes = self.0.lock().unwrap().clone().expect("something was written");
        ConnectionStore::from_bytes(&bytes).unwrap()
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
    ids: Vec<ConnectionId>,
}

fn store() -> ConnectionStore {
    let mut store = ConnectionStore::new();
    let team = store.create_group("Team");
    for (name, group, environment) in [
        ("Scratch", None, Environment::Local),
        ("Orders", Some(&team), Environment::Production),
        ("Billing", Some(&team), Environment::Staging),
    ] {
        let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
        config.host = "localhost".into();
        config.user = Some("app".into());
        config.group_id = group.cloned();
        config.environment = environment;
        store.create(config).unwrap();
    }
    store
}

fn fixture() -> Fixture {
    let secrets = Arc::new(MemorySecrets::new());
    let mut s = AppState::new(None);
    s.welcome = Welcome::with_secrets(secrets.clone());
    s.windows.opened(MAIN, Role::Welcome);
    let storage = Arc::new(Held::default());
    s.welcome.storage = Some(storage.clone());
    s.welcome.loaded(Saved::Loaded(store()));
    let ids = s.welcome.reachable();
    Fixture {
        s,
        storage,
        secrets,
        ids,
    }
}

fn tx() -> Tx {
    Tx::default()
}

#[test]
fn no_store_yet_lists_no_connections() {
    assert_eq!(read(&Held::default()), Saved::Loaded(ConnectionStore::new()));
}

#[test]
fn a_store_that_does_not_read_says_why() {
    let held = Held(Mutex::new(Some(b"not json".to_vec())));
    assert!(matches!(read(&held), Saved::Failed(_)));
}

#[test]
fn loading_selects_the_first_connection_and_focuses_the_search() {
    let f = fixture();
    assert_eq!(f.ids.len(), 3);
    assert_eq!(f.s.welcome.selected, Some(f.ids[0].clone()));
    assert!(f.s.welcome.search.focused);
}

#[test]
fn arrows_skip_a_collapsed_group_and_searching_reaches_into_it() {
    let mut f = fixture();
    let w = &mut f.s.welcome;
    w.step(Step::Down);
    assert_eq!(w.selected, Some(f.ids[1].clone()));
    let team = w.store().unwrap().groups()[0].id.clone();
    w.toggle(Some(team.clone()));
    assert_eq!(w.reachable(), f.ids[..1]);
    assert_eq!(w.selected, Some(f.ids[0].clone()));
    w.search = TextEdit::new("bill");
    assert!(!w.is_collapsed(Some(&team)));
    w.reselect();
    assert_eq!(w.selected, Some(f.ids[2].clone()));
}

#[test]
fn connecting_reads_the_password_from_the_vault_and_opens_a_window() {
    let mut f = fixture();
    f.secrets
        .set(
            &f.ids[1],
            SecretKind::DatabasePassword,
            &Password::new("generated-secret"),
        )
        .unwrap();
    f.s.welcome.select(&f.ids[1]);
    assert!(registry::invoke(&mut f.s, CONNECT, &mut tx()));
    let w = f.s.workspaces.last().expect("a workspace opened");
    assert_eq!(w.source.name, "Orders");
    let target = w.source.target().expect("a connection without ssh connects directly");
    assert!(target.as_str().contains("generated-secret"));
    assert!(f.storage.stored().connection(&f.ids[1]).unwrap().last_used_at.is_some());
}

#[test]
fn a_connection_deleted_while_the_keychain_was_asked_opens_no_window() {
    let mut f = fixture();
    let config = f.s.welcome.store().unwrap().connection(&f.ids[1]).cloned().unwrap();
    delete(&mut f.s, &f.ids[1]);
    open_saved(&mut f.s, &config, None, |s, source| {
        windows::open_workspace(s, source);
    });
    assert!(f.s.workspaces.is_empty());
}

#[test]
fn a_connection_without_a_saved_password_opens_without_one() {
    let mut f = fixture();
    assert!(registry::invoke(&mut f.s, CONNECT, &mut tx()));
    let w = f.s.workspaces.last().expect("a workspace opened");
    assert_eq!(w.source.name, "Scratch");
    assert!(f.s.welcome.notice.is_none());
}

#[test]
fn a_database_without_a_driver_cannot_be_connected() {
    let mut f = fixture();
    let mut sqlite = ConnectionConfig::new("Mail", DriverKind::Sqlite);
    sqlite.database = Some("mail.db".into());
    let id = sqlite.id.clone();
    f.s.welcome.store_mut().unwrap().create(sqlite).unwrap();
    f.s.welcome.select(&id);
    assert!(!registry::is_enabled(&f.s, CONNECT));
    connect(&mut f.s, &id);
    assert!(f.s.workspaces.is_empty());
    assert!(f.s.welcome.notice.as_deref().unwrap().contains("SQLite"));
}

#[test]
fn deleting_asks_first_then_removes_the_connection_and_its_secrets() {
    let mut f = fixture();
    f.secrets
        .set(
            &f.ids[1],
            SecretKind::DatabasePassword,
            &Password::new("generated-secret"),
        )
        .unwrap();
    let orders = ObjectRef::new(Some("public"), "orders");
    f.s.prefs
        .update_connection(&f.ids[1], |state| state.pin("shop", &orders));
    f.s.welcome.select(&f.ids[1]);
    assert!(registry::invoke(&mut f.s, DELETE, &mut tx()));
    assert_eq!(f.s.welcome.confirm_delete, Some(f.ids[1].clone()));
    assert_eq!(f.s.welcome.store().unwrap().connections().len(), 3);
    assert!(f.s.prefs.connection(&f.ids[1]).is_pinned("shop", &orders));
    assert!(!registry::is_enabled(&f.s, DELETE));

    delete(&mut f.s, &f.ids[1]);
    assert_eq!(f.s.welcome.confirm_delete, None);
    assert!(f.s.welcome.store().unwrap().connection(&f.ids[1]).is_none());
    assert!(f.storage.stored().connection(&f.ids[1]).is_none());
    assert!(f.secrets.is_empty());
    assert!(!f.s.prefs.connection(&f.ids[1]).is_pinned("shop", &orders));
    assert_eq!(f.s.welcome.selected, Some(f.ids[2].clone()));
}

#[test]
fn duplicating_selects_the_copy_and_saves_it() {
    let mut f = fixture();
    f.s.welcome.select(&f.ids[2]);
    assert!(registry::invoke(&mut f.s, DUPLICATE, &mut tx()));
    let copy = f.s.welcome.selected_config().unwrap();
    assert_eq!(copy.name, "Billing copy");
    assert_ne!(copy.id, f.ids[2]);
    assert_eq!(f.storage.stored().connections().len(), 4);
}

#[test]
fn dragging_within_a_group_reorders_and_saves() {
    let mut f = fixture();
    let team = f.s.welcome.store().unwrap().groups()[0].id.clone();
    reorder(&mut f.s, Some(&team), 1, 0);
    let names: Vec<_> = f
        .storage
        .stored()
        .connections_in(Some(&team))
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["Billing", "Orders"]);
}

#[test]
fn the_url_leaves_the_password_out() {
    let f = fixture();
    assert_eq!(f.s.welcome.selected_url().as_deref(), Some("postgres://app@localhost"));
}

#[test]
fn the_newest_write_wins_whatever_order_writes_finish_in() {
    let written = Mutex::new(0);
    let storage = Held::default();
    let (older, newer) = (ConnectionStore::new(), store());
    write_newest(&written, 2, &newer, &storage).unwrap();
    write_newest(&written, 1, &older, &storage).unwrap();
    assert_eq!(storage.stored().connections().len(), 3);
}

#[test]
fn nothing_is_written_before_the_store_was_read() {
    let mut f = fixture();
    f.s.welcome.storage = None;
    let id = f.ids[0].clone();
    duplicate(&mut f.s, &id);
    assert!(f.storage.0.lock().unwrap().is_none());
}

#[test]
fn the_commands_wait_for_the_welcome_window_and_a_selection() {
    let mut f = fixture();
    for id in [NEW, FIND, CONNECT, EDIT, DUPLICATE, COPY_URL, DELETE] {
        assert!(registry::is_enabled(&f.s, id), "{id}");
    }
    assert!(registry::invoke(&mut f.s, EDIT, &mut tx()));
    for id in [NEW, EDIT] {
        assert!(!registry::is_enabled(&f.s, id), "{id} while the form is open");
    }
    f.s.welcome.form = None;
    f.s.welcome.selected = None;
    assert!(!registry::is_enabled(&f.s, CONNECT));
    f.s.welcome.reselect();
    crate::windows::open_workspace(&mut f.s, crate::source::Source::demo());
    for id in [NEW, FIND, CONNECT, EDIT, DUPLICATE, COPY_URL, DELETE] {
        assert!(!registry::is_enabled(&f.s, id), "{id} in a workspace window");
    }
}

#[test]
fn the_context_menu_lists_the_commands_as_they_stand() {
    let f = fixture();
    let menu = context_menu(&f.s);
    let items: Vec<_> = menu
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            rune::PopupEntry::Item(item) => Some((item.id().to_owned(), item.is_enabled())),
            _ => None,
        })
        .collect();
    assert_eq!(
        items,
        [
            (CONNECT.to_owned(), true),
            (EDIT.to_owned(), true),
            (DUPLICATE.to_owned(), true),
            (COPY_URL.to_owned(), true),
            (DELETE.to_owned(), true),
        ]
    );
    assert!(menu.find(DELETE).unwrap().is_destructive());
}

#[test]
fn find_focuses_the_search_and_selects_its_text() {
    let mut f = fixture();
    f.s.welcome.search = TextEdit::new("orders");
    assert!(registry::invoke(&mut f.s, FIND, &mut tx()));
    assert!(f.s.welcome.search.focused);
    assert_eq!((f.s.welcome.search.anchor, f.s.welcome.search.focus), (0, 6));
}

struct Denied;

impl Secrets for Denied {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        Err(SecretsError::new(SecretOp::Read, connection, kind, "access denied"))
    }

    fn set(&self, _: &ConnectionId, _: SecretKind, _: &Password) -> Result<(), SecretsError> {
        Ok(())
    }

    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        Err(SecretsError::new(SecretOp::Delete, connection, kind, "access denied"))
    }
}

#[test]
fn a_password_the_keychain_refuses_is_explained_in_the_window_it_was_for() {
    let mut f = fixture();
    f.s.welcome = Welcome::with_secrets(Arc::new(Denied));
    f.s.welcome.storage = Some(f.storage.clone());
    let mut unreachable = ConnectionConfig::new("Nowhere", DriverKind::Postgres);
    unreachable.host = "localhost".into();
    unreachable.port = Some(1);
    let id = unreachable.id.clone();
    let mut store = ConnectionStore::new();
    store.create(unreachable).unwrap();
    f.s.welcome.loaded(Saved::Loaded(store));
    connect(&mut f.s, &id);
    assert!(f.s.welcome.notice.as_deref().unwrap().contains("access denied"));
    let w = f.s.workspaces.last().expect("a workspace opened without it");
    assert_eq!(w.source.password_unread(), Some("access denied"));
}

#[test]
fn a_keychain_that_refuses_keeps_the_connection_so_deleting_can_retry() {
    let mut f = fixture();
    let storage = f.storage.clone();
    f.s.welcome = Welcome::with_secrets(Arc::new(Denied));
    f.s.welcome.storage = Some(storage);
    f.s.welcome.loaded(Saved::Loaded(store()));
    let id = f.s.welcome.reachable()[1].clone();
    f.s.welcome.select(&id);
    f.s.welcome.confirm_delete = Some(id.clone());
    delete(&mut f.s, &id);
    assert!(f.s.welcome.store().unwrap().connection(&id).is_some());
    assert_eq!(f.s.welcome.selected, Some(id.clone()));
    assert!(f.storage.0.lock().unwrap().is_none(), "nothing was saved");
    let notice = f.s.welcome.notice.clone().expect("the failure is shown");
    assert!(notice.contains("access denied") && notice.contains("kept"), "{notice}");
    assert!(registry::is_enabled(&f.s, DELETE), "deleting can be tried again");
}

#[test]
fn a_connection_with_no_stored_secrets_deletes_cleanly() {
    let mut f = fixture();
    assert!(f.secrets.is_empty());
    let id = f.ids[0].clone();
    delete(&mut f.s, &id);
    assert!(f.s.welcome.store().unwrap().connection(&id).is_none());
    assert!(f.storage.stored().connection(&id).is_none());
    assert!(f.s.welcome.notice.is_none());
}

/// The source Orders opens with when `edit` is saved while its password is read.
fn opened_after(edit: impl FnOnce(&mut ConnectionConfig)) -> (Source, Source) {
    let mut store = store();
    let config = store.connections()[1].clone();
    let mut edited = config.clone();
    edit(&mut edited);
    store.update(edited).unwrap();
    let opened = source_after_wait(&config, None, Some(&store)).unwrap();
    (opened, Source::saved(&config, None).unwrap())
}

#[test]
fn an_edit_saved_while_the_keychain_is_read_marks_the_window_but_does_not_move_it() {
    let (renamed, asked) = opened_after(|c| {
        c.name = "Orders primary".into();
        c.environment = Environment::Local;
    });
    assert_eq!(renamed.name, "Orders primary");
    assert_eq!(
        renamed.environment,
        Some(Environment::Production),
        "a wait never lowers it"
    );
    assert_eq!(renamed.target(), asked.target());

    let (moved, asked) = opened_after(|c| c.host = "db.example.com".into());
    assert_eq!(moved.name, "Orders");
    assert_eq!(moved.target(), asked.target());

    let mut store = store();
    let mut config = store.connections()[0].clone();
    let local = config.clone();
    config.user = Some("readonly".into());
    config.environment = Environment::Production;
    store.update(config).unwrap();
    let raised = source_after_wait(&local, None, Some(&store)).unwrap();
    assert_eq!(raised.environment, Some(Environment::Production));
    store.delete(&local.id).unwrap();
    let deleted = source_after_wait(&local, None, Some(&store)).unwrap();
    assert_eq!(deleted.environment, Some(Environment::Local));
}

fn search(s: &mut AppState, text: &str) {
    s.welcome.search.replace_text(text);
    searched(s);
}

#[test]
fn a_url_pasted_in_the_search_opens_the_form_and_leaves_no_password_behind() {
    let mut f = fixture();
    search(&mut f.s, " postgres://app:generated-secret@localhost/shop\n");
    let form = f.s.welcome.form.as_ref().expect("the form is open");
    assert_eq!(form.url.text, "postgres://app@localhost/shop");
    assert_eq!(form.password.text, "generated-secret");
    assert_eq!(f.s.welcome.search.text, "");
    crate::connection_form::discard(&mut f.s);
    search(&mut f.s, "postgres://localhost/other");
    assert!(f.s.welcome.form.is_some(), "a second paste opens it again");
}

#[test]
fn a_url_typed_in_the_search_waits_for_return() {
    let mut f = fixture();
    let url = "postgres://localhost/shop";
    for end in 1..=url.len() {
        search(&mut f.s, &url[..end]);
        assert!(f.s.welcome.form.is_none(), "{}", &url[..end]);
    }
    assert!(open_searched_url(&mut f.s));
    assert!(f.s.welcome.form.is_some());
}

#[test]
fn searching_for_a_name_never_opens_the_form() {
    let mut f = fixture();
    for text in ["bill", "https://example.com/shop", "postgres://"] {
        search(&mut f.s, text);
        assert!(!open_searched_url(&mut f.s), "{text}");
        f.s.welcome.clear_search();
    }
    assert!(f.s.welcome.form.is_none());
}

#[test]
fn a_connection_from_a_url_starts_from_any_window() {
    let mut f = fixture();
    windows::open_workspace(&mut f.s, Source::demo());
    assert!(!registry::is_enabled(&f.s, NEW), "a workspace is in front");
    assert!(registry::invoke(&mut f.s, NEW_FROM_URL, &mut Tx::default()));
    assert!(f.s.windows.welcome_active());
    assert!(f.s.welcome.form.as_ref().is_some_and(|form| form.url.focused));
    assert!(!registry::is_enabled(&f.s, NEW_FROM_URL), "a form is open");
}

/// An app that starts without a file of connections.
fn first_run() -> Fixture {
    let mut f = fixture();
    f.s.welcome.saved = Saved::Loaded(ConnectionStore::new());
    f.s.welcome.first_run = true;
    f
}

#[test]
fn a_first_run_is_introduced_until_that_is_dismissed() {
    let mut f = first_run();
    assert_eq!(intro::start(&f.s), Start::Intro);
    f.s.prefs.dismiss_intro();
    assert_eq!(intro::start(&f.s), Start::Empty);
    f.s.welcome.first_run = false;
    f.s.prefs = crate::prefs::Prefs::memory();
    assert_eq!(
        intro::start(&f.s),
        Start::Empty,
        "a file of connections means Quary was used before"
    );
}

#[test]
fn a_saved_connection_ends_the_first_run_also_once_it_is_deleted() {
    let mut f = first_run();
    let config = ConnectionConfig::new("Local", DriverKind::Postgres);
    let id = config.id.clone();
    f.s.welcome.store_mut().unwrap().create(config).unwrap();
    persist(&mut f.s);
    delete(&mut f.s, &id);
    assert_eq!(f.storage.stored().connections().len(), 0);
    assert_eq!(intro::start(&f.s), Start::Empty);
}

/// A Keychain that nothing may ask.
struct Untouched;

impl Secrets for Untouched {
    fn get(&self, _: &ConnectionId, _: SecretKind) -> Result<Option<Password>, SecretsError> {
        panic!("a secret was read")
    }

    fn set(&self, _: &ConnectionId, _: SecretKind, _: &Password) -> Result<(), SecretsError> {
        panic!("a secret was stored")
    }

    fn delete(&self, _: &ConnectionId, _: SecretKind) -> Result<(), SecretsError> {
        panic!("a secret was deleted")
    }
}

/// The welcome window on a first run at the smallest size, under a message about the preferences.
fn cramped() -> rune::Runtime<AppState> {
    cramped_to(windows::MIN_SIZE.1)
}

fn cramped_to(height: f32) -> rune::Runtime<AppState> {
    let mut f = first_run();
    let long = "settings.json could not be written: no space left on device. ".repeat(4);
    f.s.prefs_problems
        .push(crate::prefs::Problem::saving("settings.json", &long));
    let mut rt = rune::Runtime::new(
        f.s,
        crate::view::view,
        (windows::MIN_SIZE.0, height),
        rune::Env::new(false, 2.0),
    );
    draw(&mut rt);
    rt
}

fn draw(rt: &mut rune::Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn found(rt: &rune::Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
}

/// How much of the introduction does not fit in what the messages above it leave.
fn hidden(rt: &rune::Runtime<AppState>) -> f32 {
    let height = |key| found(rt, key).expect("the introduction is drawn").rect[3];
    height("welcome/intro") - height("welcome/intro-scroll")
}

fn assert_every_answer_can_be_reached(rt: &mut rune::Runtime<AppState>) {
    for key in ["welcome/demo", "welcome/new", "welcome/dismiss-intro"] {
        rt.update(move |_, tx| tx.scroll_into_view(key));
        draw(rt);
        let button = found(rt, key).expect("the answer is drawn");
        assert!(button.rect[3] > 16.0, "{key} is {:?}", button.rect);
        let cut = button.rect.iter().zip(button.visible).any(|(a, b)| (a - b).abs() > 0.5);
        assert!(!cut, "{key} at {:?} shows only {:?}", button.rect, button.visible);
    }
}

#[test]
fn every_answer_to_the_introduction_can_be_reached_in_the_smallest_window() {
    assert_every_answer_can_be_reached(&mut cramped());
}

#[test]
fn every_answer_to_the_introduction_can_be_reached_where_it_does_not_fit() {
    let below_the_buttons = 100.0;
    let mut height = windows::MIN_SIZE.1;
    let mut rt = cramped_to(height);
    while hidden(&rt) < below_the_buttons {
        height -= 20.0;
        assert!(height > 160.0, "the introduction always fits");
        rt = cramped_to(height);
    }
    assert_every_answer_can_be_reached(&mut rt);
}

#[test]
fn dismissing_the_introduction_moves_the_focus_to_the_first_action_left() {
    let mut rt = cramped();
    rt.update(|_, tx| tx.scroll_into_view("welcome/dismiss-intro"));
    draw(&mut rt);
    rt.click("welcome/dismiss-intro");
    draw(&mut rt);
    assert!(found(&rt, "welcome/dismiss-intro").is_none());
    assert!(found(&rt, "welcome/new").is_some_and(|button| button.focused));
}

#[test]
fn the_demo_opens_without_saving_a_connection_or_reaching_for_a_secret() {
    let mut f = first_run();
    let storage = f.storage.clone();
    f.s.welcome = Welcome::with_secrets(Arc::new(Untouched));
    f.s.welcome.storage = Some(storage);
    f.s.welcome.loaded(Saved::Loaded(ConnectionStore::new()));
    f.s.welcome.first_run = true;
    assert!(registry::invoke(&mut f.s, DEMO, &mut tx()));
    let w = f.s.workspaces.last().expect("a workspace opened");
    assert_eq!(w.source.name, "Demo");
    assert!(f.storage.0.lock().unwrap().is_none());
    assert_eq!(
        intro::start(&f.s),
        Start::Empty,
        "opening the demo answers the introduction"
    );
    assert!(
        registry::is_enabled(&f.s, DEMO),
        "the menu bar opens it from a workspace too"
    );
}
