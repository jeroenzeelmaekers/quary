//! The connection form: a sheet over the welcome window that creates or edits a saved
//! connection, tests it on a worker, and saves it to the store with its password in the
//! Keychain. The draft and its checks live in `quary_core::connection::ConnectionDraft`.

mod commands;
mod probe;
pub mod scenes;
mod view;

use std::collections::BTreeMap;
use std::sync::Arc;

use quary_core::connection::{ConnectionConfig, ConnectionDraft, ConnectionId, DriverKind, Password, TextField};
use quary_core::secrets::{Persistence, SecretKind};
use rune::machine::Seq;
use rune::{TextEdit, Tx};
use rune_kit::SelectState;

use crate::state::AppState;
use crate::unsaved::{self, Unsaved};
use crate::welcome::{self, Vault};
use crate::windows;
use crate::workspace::WorkspaceId;

pub use commands::{COMMANDS, missing};
pub use probe::State as Test;
pub use view::view;

/// What saving does to the password: keep it, replace or remove it from the field, or move
/// it unchanged to where the "Don't save in the Keychain" box now says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SecretChange {
    Keep,
    Replace,
    Remove,
    Move(Persistence),
}

/// Why the password could not move, which leaves it where it was.
enum MoveRefused {
    NoPassword,
    Store(String),
}

const NEEDS_PASSWORD: &str = "Type the password to save it in the Keychain.";

/// A page of the form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Connection,
    Details,
    Tls,
    Ssh,
}

impl Pane {
    pub fn label(self) -> &'static str {
        match self {
            Pane::Connection => "Connection",
            Pane::Details => "Details",
            Pane::Tls => "TLS",
            Pane::Ssh => "SSH",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Pane::Connection => "connection",
            Pane::Details => "details",
            Pane::Tls => "tls",
            Pane::Ssh => "ssh",
        }
    }

    /// The page a field is on.
    pub fn of(field: TextField) -> Pane {
        match field {
            TextField::Name | TextField::Host | TextField::Port | TextField::User | TextField::Database => {
                Pane::Connection
            }
            TextField::CaCert | TextField::ClientCert | TextField::ClientKey => Pane::Tls,
            TextField::SshHost
            | TextField::SshPort
            | TextField::SshUser
            | TextField::SshIdentity
            | TextField::SshJump => Pane::Ssh,
        }
    }
}

/// One of the form's editable texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Field(TextField),
    Url,
    Password,
}

/// The form's pop-up menus, open or shut.
#[derive(Default)]
pub struct Pickers {
    pub driver: SelectState,
    pub colour: SelectState,
    pub environment: SelectState,
    pub group: SelectState,
    pub safe_mode: SelectState,
    pub tls: SelectState,
}

/// What a control's handler edits when its form has closed under it, as one queued in the
/// frame that closed it can: the lenses text fields and pop-up menus take cannot decline.
#[derive(Default)]
pub struct Spare {
    text: TextEdit,
    pickers: Pickers,
}

/// Connects as a saved connection would and answers the server's version or why not.
pub type Probe = fn(&ConnectionConfig, Option<&Password>) -> Result<String, String>;

/// The window a form was opened from, and what saving does for it.
#[derive(Clone, Copy)]
enum Window {
    /// It waits for this saved connection, which saving connects again.
    Reconnects(WorkspaceId),
    /// Its temporary connection is what this saves.
    Saves(WorkspaceId),
}

pub struct ConnectionForm {
    pub draft: ConnectionDraft,
    original: ConnectionDraft,
    /// Whether the draft is a saved connection, else a new one.
    pub editing: bool,
    /// The window it was opened from, if any.
    window: Option<Window>,
    pub fields: BTreeMap<TextField, TextEdit>,
    pub url: TextEdit,
    /// Why the URL typed does not fill the fields; it never repeats the password.
    pub url_error: Option<String>,
    /// How long the URL was before the last change, which tells a paste from a keystroke.
    url_len: usize,
    pub password: TextEdit,
    /// Whether the password field was typed in or filled from a URL; an untouched field leaves
    /// the saved password as it is.
    pub password_touched: bool,
    pub never_save: bool,
    /// Whether the password was kept for the session only when the form opened.
    opened_never_save: bool,
    /// Whether the field problems show: from the first save or test on.
    pub checked: bool,
    pub pickers: Pickers,
    pub pane: Pane,
    pub test: Test,
    seq: Seq,
    pub confirm_discard: bool,
    /// Why the last save was refused.
    pub notice: Option<String>,
    probe: Probe,
    /// Which form this is, so a test answered after its form closed reaches no other.
    generation: u64,
    /// Whether the app quits once the user lets the edits go.
    quits: bool,
}

impl ConnectionForm {
    pub fn new(draft: ConnectionDraft, editing: bool, generation: u64) -> ConnectionForm {
        let mut form = ConnectionForm {
            original: draft.clone(),
            draft,
            editing,
            window: None,
            fields: BTreeMap::new(),
            url: TextEdit::default(),
            url_error: None,
            url_len: 0,
            password: TextEdit::default().secure(),
            password_touched: false,
            never_save: false,
            opened_never_save: false,
            checked: false,
            pickers: Pickers::default(),
            pane: Pane::default(),
            test: Test::Idle,
            seq: Seq::default(),
            confirm_discard: false,
            notice: None,
            probe: probe::run,
            generation,
            quits: false,
        };
        form.refill();
        if let Some(name) = form.fields.get_mut(&TextField::Name) {
            name.focused = true;
        }
        form
    }

    /// Writes every field, and the URL, from the draft.
    fn refill(&mut self) {
        for field in TextField::ALL {
            let text = self.draft.text(field).to_owned();
            self.fields.insert(field, TextEdit::new(text));
        }
        self.set_url(self.draft.url());
    }

    fn set_url(&mut self, url: String) {
        self.url_len = url.len();
        self.url = TextEdit::new(url);
    }

    pub fn edit(&self, edit: Edit) -> Option<&TextEdit> {
        match edit {
            Edit::Field(field) => self.fields.get(&field),
            Edit::Url => Some(&self.url),
            Edit::Password => Some(&self.password),
        }
    }

    fn edit_mut(&mut self, edit: Edit) -> Option<&mut TextEdit> {
        match edit {
            Edit::Field(field) => self.fields.get_mut(&field),
            Edit::Url => Some(&mut self.url),
            Edit::Password => Some(&mut self.password),
        }
    }

    /// The connection's name as the form opened with it.
    pub fn original_name(&self) -> &str {
        &self.original.name
    }

    /// Whether anything differs from what the form opened with.
    pub fn is_dirty(&self) -> bool {
        self.draft != self.original || self.password_touched || self.never_save != self.opened_never_save
    }

    /// Opens the "Don't save in the Keychain" box as the password is kept now.
    fn kept_for_session(mut self, never_save: bool) -> ConnectionForm {
        self.never_save = never_save;
        self.opened_never_save = never_save;
        self
    }

    /// Ticks or unticks the "Don't save in the Keychain" box.
    pub fn toggle_never_save(&mut self) {
        self.never_save = !self.never_save;
        self.notice = None;
    }

    /// The message beside `field`, once problems show.
    pub fn problem(&self, field: TextField) -> Option<&'static str> {
        if !self.checked {
            return None;
        }
        self.draft
            .problems()
            .into_iter()
            .find(|problem| problem.field == field)
            .map(|problem| problem.message)
    }

    /// The pages the driver has fields for.
    pub fn panes(&self) -> Vec<Pane> {
        let fields = self.draft.driver.form();
        [
            (Pane::Connection, true),
            (Pane::Details, true),
            (Pane::Tls, fields.tls),
            (Pane::Ssh, fields.ssh),
        ]
        .into_iter()
        .filter_map(|(pane, shown)| shown.then_some(pane))
        .collect()
    }

    /// How many problems a page shows.
    pub fn problems_in(&self, pane: Pane) -> usize {
        match self.checked {
            true => self
                .draft
                .problems()
                .iter()
                .filter(|p| Pane::of(p.field) == pane)
                .count(),
            false => 0,
        }
    }

    /// Gives `edit` the focus.
    fn focus(&mut self, edit: Edit) {
        let texts = TextField::ALL.map(Edit::Field);
        for each in texts.into_iter().chain([Edit::Url, Edit::Password]) {
            if let Some(text) = self.edit_mut(each) {
                text.focused = each == edit;
            }
        }
    }

    /// Whether the form can be used as it stands. If not it shows the problems, and the first
    /// page that has one. A URL that was refused did not fill the fields, which then still hold
    /// what they held before, so it is a problem like any other.
    fn check(&mut self) -> bool {
        self.settle_url();
        self.checked = true;
        if self.url_error.is_some() {
            self.pane = Pane::Connection;
            self.focus(Edit::Url);
            return false;
        }
        match self.draft.problems().first() {
            Some(problem) => {
                self.pane = Pane::of(problem.field);
                false
            }
            None => true,
        }
    }

    /// A field or a choice changed: the URL follows it, and an earlier test result goes with why the
    /// last save was refused.
    pub fn changed(&mut self) {
        self.notice = None;
        self.set_url(self.draft.url());
        self.url_error = None;
        self.edited();
    }

    fn edited(&mut self) {
        let _ = probe::step(&mut self.seq, &mut self.test, probe::Event::Edited);
    }

    /// A text was typed: the draft takes it, or for the URL the draft is filled from it.
    pub fn typed(&mut self, edit: Edit) {
        match edit {
            Edit::Field(field) => {
                let text = self.fields.get(&field).map(|e| e.text.clone()).unwrap_or_default();
                self.draft.set_text(field, text);
                self.changed();
            }
            Edit::Url => self.paste_url(),
            Edit::Password => {
                self.password_touched = true;
                self.edited();
            }
        }
    }

    /// Fills the fields from the URL field. A password in it moves to the password field, and
    /// out of the URL at once when it was pasted, else once the field loses focus: taking it out
    /// mid-keystroke would move the caret and split what is still being typed.
    fn paste_url(&mut self) {
        let typed = self.url.text.clone();
        let pasted = typed.len() > self.url_len + 1;
        self.url_len = typed.len();
        if typed.trim().is_empty() {
            self.url_error = None;
            return;
        }
        match self.draft.apply_url(&typed) {
            Ok(password) => {
                let url = std::mem::take(&mut self.url);
                self.refill();
                self.url = url;
                self.url_len = typed.len();
                self.url_error = None;
                if let Some(password) = password {
                    self.password.replace_text(password.expose());
                    self.password_touched = true;
                    if pasted {
                        self.strip_url();
                    }
                }
                self.edited();
            }
            Err(err) => self.url_error = Some(err.message),
        }
    }

    fn strip_url(&mut self) {
        let stripped = self.draft.url();
        let end = stripped.len();
        self.url_len = end;
        self.url.replace_text(stripped);
        self.url.set_caret(end);
    }

    /// Takes a typed password out of the URL field once the fields hold what it says.
    pub fn settle_url(&mut self) {
        let holds_password =
            quary_core::connection::parse_connection_url(&self.url.text).is_ok_and(|parsed| parsed.password.is_some());
        if holds_password {
            self.strip_url();
        }
    }

    /// Puts `text` in a field, as a file chosen in a dialog does.
    pub fn set_field(&mut self, field: TextField, text: String) {
        self.fields.insert(field, TextEdit::new(text.clone()));
        self.draft.set_text(field, text);
        self.changed();
    }

    pub fn set_driver(&mut self, driver: DriverKind) {
        self.draft.set_driver(driver);
        for field in [TextField::Host, TextField::Port] {
            let text = self.draft.text(field).to_owned();
            self.fields.insert(field, TextEdit::new(text));
        }
        if !self.panes().contains(&self.pane) {
            self.pane = Pane::Connection;
        }
        self.changed();
    }

    fn secret_change(&self) -> SecretChange {
        match (self.password_touched, self.password.text.is_empty()) {
            (false, _) if self.editing && self.never_save != self.opened_never_save => {
                SecretChange::Move(self.persistence())
            }
            (false, _) => SecretChange::Keep,
            (true, false) => SecretChange::Replace,
            (true, true) if self.editing => SecretChange::Remove,
            (true, true) => SecretChange::Keep,
        }
    }

    fn persistence(&self) -> Persistence {
        match self.never_save {
            true => Persistence::NeverSave,
            false => Persistence::Save,
        }
    }

    pub fn testing(&self) -> bool {
        matches!(self.test, Test::Testing { .. })
    }
}

pub fn form(s: &AppState) -> Option<&ConnectionForm> {
    s.welcome.form.as_ref()
}

fn form_mut(s: &mut AppState) -> Option<&mut ConnectionForm> {
    s.welcome.form.as_mut()
}

/// The text `edit` of the open form, or a spare one that nothing shows once the form closed.
pub fn text_mut(s: &mut AppState, edit: Edit) -> &mut TextEdit {
    let welcome = &mut s.welcome;
    match welcome.form.as_mut().and_then(|form| form.edit_mut(edit)) {
        Some(text) => text,
        None => &mut welcome.form_spare.text,
    }
}

/// The pop-up menus of the open form, or spare ones once it closed.
pub fn pickers_mut(s: &mut AppState) -> &mut Pickers {
    let welcome = &mut s.welcome;
    match welcome.form.as_mut() {
        Some(form) => &mut form.pickers,
        None => &mut welcome.form_spare.pickers,
    }
}

/// Runs `f` on the open form, if there still is one.
pub fn with_form(s: &mut AppState, f: impl FnOnce(&mut ConnectionForm)) {
    if let Some(form) = form_mut(s) {
        f(form);
    }
}

/// Opens the form on a new connection (`None`) or on the saved connection `editing`.
pub fn open(s: &mut AppState, editing: Option<&ConnectionId>) {
    let draft = match editing {
        Some(id) => match s.welcome.store().and_then(|store| store.connection(id)) {
            Some(config) => ConnectionDraft::from_config(config),
            None => return,
        },
        None => ConnectionDraft::new(DriverKind::Postgres),
    };
    let never_save = editing.is_some_and(|id| s.welcome.vault.in_session(id, SecretKind::DatabasePassword));
    show(s, draft, editing.is_some(), never_save);
}

fn show(s: &mut AppState, draft: ConnectionDraft, editing: bool, never_save: bool) {
    s.welcome.search.focused = false;
    s.welcome.forms_opened += 1;
    let form = ConnectionForm::new(draft, editing, s.welcome.forms_opened);
    s.welcome.form = Some(form.kept_for_session(never_save));
}

/// Opens the form on a new connection filled from `url`, as if it was pasted there; without one,
/// or when it does not parse, the URL field has focus.
pub fn open_on_url(s: &mut AppState, url: Option<String>) {
    open(s, None);
    with_form(s, |form| {
        if let Some(url) = url {
            form.url.replace_text(url);
            form.typed(Edit::Url);
            form.settle_url();
        }
        let filled = form.is_dirty();
        form.url.focused = !filled;
        if let Some(name) = form.fields.get_mut(&TextField::Name) {
            name.focused = filled;
        }
    });
}

/// Opens the form on the temporary connection of `workspace`, with its password in the password
/// field. Saving it makes that window's connection a saved one.
pub fn open_unsaved(s: &mut AppState, unsaved: &Unsaved, workspace: WorkspaceId) {
    show(s, unsaved.draft.clone(), false, false);
    with_form(s, |form| {
        form.window = Some(Window::Saves(workspace));
        if let Some(password) = &unsaved.password {
            form.password.replace_text(password.expose());
            form.password_touched = true;
        }
    });
}

/// Opens the form on the connection `editing` for the window of `workspace`, which connects again
/// once it is saved.
pub fn open_for(s: &mut AppState, editing: &ConnectionId, workspace: WorkspaceId) {
    open(s, Some(editing));
    if let Some(form) = form_mut(s) {
        form.window = Some(Window::Reconnects(workspace));
    }
}

/// Closes the form and drops its edits.
pub fn discard(s: &mut AppState) {
    s.welcome.form = None;
    s.welcome.search.focused = true;
}

/// Closes the form, asking first when it has edits.
pub fn request_close(s: &mut AppState) {
    match form_mut(s) {
        Some(form) if form.is_dirty() => form.confirm_discard = true,
        Some(_) => discard(s),
        None => {}
    }
}

/// Asks about the edits of the open form before the app quits; `false` when there are none.
pub fn ask_to_quit(s: &mut AppState) -> bool {
    let Some(form) = form_mut(s).filter(|form| form.is_dirty()) else {
        return false;
    };
    form.confirm_discard = true;
    form.quits = true;
    true
}

/// The question about the edits goes, as when the user keeps editing or its window closes: the form
/// keeps them, and the app does not quit.
pub fn keep_editing(s: &mut AppState, tx: &mut Tx) {
    with_form(s, |form| {
        form.confirm_discard = false;
        if std::mem::take(&mut form.quits) {
            tx.cancel_quit();
        }
    });
}

/// The user lets the edits go. When the app quits they go with it, so the form is still there if a
/// window with something to lose keeps the app running.
fn give_up(s: &mut AppState, tx: &mut Tx) {
    let Some(form) = form_mut(s).filter(|form| form.quits) else {
        return discard(s);
    };
    form.confirm_discard = false;
    form.quits = false;
    windows::quit(s, tx);
}

/// Where the password for a test comes from: the field, or the Keychain when it is untouched.
enum TestPassword {
    Typed(Option<Password>),
    Saved(Arc<Vault>, ConnectionId),
}

impl TestPassword {
    fn read(self) -> Result<Option<Password>, String> {
        match self {
            TestPassword::Typed(password) => Ok(password),
            TestPassword::Saved(vault, id) => vault
                .get(&id, SecretKind::DatabasePassword)
                .map_err(|err| err.to_string()),
        }
    }
}

/// Starts a test of the form as it stands, when it has no problems.
pub fn test(s: &mut AppState) {
    let vault = Arc::clone(&s.welcome.vault);
    let Some(form) = form_mut(s) else { return };
    if !form.check() {
        return;
    }
    let Ok(config) = form.draft.to_config() else { return };
    let password = match form.secret_change() {
        SecretChange::Keep | SecretChange::Move(_) if form.editing => TestPassword::Saved(vault, config.id.clone()),
        SecretChange::Keep | SecretChange::Move(_) | SecretChange::Remove => TestPassword::Typed(None),
        SecretChange::Replace => TestPassword::Typed(Some(Password::new(form.password.text.clone()))),
    };
    let (probe, generation) = (form.probe, form.generation);
    let effects = probe::step(&mut form.seq, &mut form.test, probe::Event::Start);
    let Some(probe::Effect::Run { attempt }) = effects.into_iter().next() else {
        return;
    };
    welcome::off_ui(
        s,
        "quary.form.test",
        move || password.read().and_then(|password| probe(&config, password.as_ref())),
        move |s, result| {
            if let Some(form) = form_mut(s).filter(|form| form.generation == generation) {
                let answered = probe::Event::Answered { attempt, result };
                let _ = probe::step(&mut form.seq, &mut form.test, answered);
            }
        },
    );
}

/// Stops waiting for the test in flight; its answer, when it comes, is dropped.
pub fn stop_test(s: &mut AppState) {
    if let Some(form) = form_mut(s) {
        let _ = probe::step(&mut form.seq, &mut form.test, probe::Event::Stop);
    }
}

/// Saves the form to the store and its password to the Keychain, then closes it; with
/// `connect`, opens a window on the connection once its password is stored. A form opened to edit a
/// window's connection connects that window either way. A password that only moves between the
/// Keychain and the session moves first, and a refused move keeps the form open with nothing
/// changed. So does a window whose edits were made somewhere else than the form says now.
pub fn save(s: &mut AppState, connect: bool) {
    let Some(form) = form_mut(s) else { return };
    if !form.check() {
        return;
    }
    if let Some(why) = edits_elsewhere(s) {
        return with_form(s, |form| form.notice = Some(why));
    }
    let Some(form) = form_mut(s) else { return };
    let SecretChange::Move(to) = form.secret_change() else {
        return store(s, connect);
    };
    let (id, generation) = (form.draft.id().clone(), form.generation);
    let vault = Arc::clone(&s.welcome.vault);
    welcome::off_ui(
        s,
        "quary.form.move-secret",
        move || {
            let kind = SecretKind::DatabasePassword;
            if to == Persistence::Save && !vault.in_session(&id, kind) {
                return Err(MoveRefused::NoPassword);
            }
            vault
                .move_to(&id, kind, to)
                .map_err(|err| MoveRefused::Store(err.to_string()))
        },
        move |s, moved| {
            let Some(form) = form_mut(s).filter(|form| form.generation == generation) else {
                return;
            };
            match moved {
                Ok(()) => {
                    form.opened_never_save = form.never_save;
                    store(s, connect);
                }
                Err(MoveRefused::NoPassword) => {
                    form.notice = Some(NEEDS_PASSWORD.into());
                    form.pane = Pane::Connection;
                    form.password.focused = true;
                }
                Err(MoveRefused::Store(err)) => form.notice = Some(err),
            }
        },
    );
}

/// Why the window that saving connects again cannot go where the form says.
fn edits_elsewhere(s: &AppState) -> Option<String> {
    let form = form(s)?;
    let Some(Window::Reconnects(window)) = form.window else {
        return None;
    };
    s.workspace(window)?.edits_elsewhere(&form.draft.to_config().ok()?)
}

fn store(s: &mut AppState, connect: bool) {
    let Some(form) = form_mut(s) else { return };
    let Ok(mut config) = form.draft.to_config() else { return };
    let (editing, change, persistence) = (form.editing, form.secret_change(), form.persistence());
    let password = Password::new(form.password.text.clone());
    let (window, saved) = (form.window, form.draft.clone());
    let is_unrecorded = match window {
        Some(Window::Saves(at)) => s.workspace(at).is_some_and(|w| !w.history.journal.is_recording()),
        _ => false,
    };
    let Some(store) = s.welcome.store_mut() else { return };
    let id = config.id.clone();
    let before = store.connection(&id).cloned();
    config.no_history = match &before {
        Some(saved) => saved.no_history,
        None => is_unrecorded,
    };
    let after = config.clone();
    let stored = match editing {
        true => store.update(config),
        false => store.create(config),
    };
    if let Err(err) = stored {
        if let Some(form) = form_mut(s) {
            form.notice = Some(err.to_string());
        }
        return;
    }
    discard(s);
    if let Some(before) = before {
        s.connection_edited(&before, &after);
    }
    if let Some(Window::Saves(at)) = window
        && let Some(w) = s.workspace_mut(at)
    {
        unsaved::saved_as(&mut w.source, &saved, &after);
    }
    s.welcome.select(&id);
    s.welcome.reselect();
    welcome::persist(s);
    let vault = Arc::clone(&s.welcome.vault);
    let key = id.clone();
    welcome::off_ui(
        s,
        "quary.form.secret",
        move || match change {
            SecretChange::Keep | SecretChange::Move(_) => Ok(()),
            SecretChange::Replace => vault.remember(&key, SecretKind::DatabasePassword, &password, persistence),
            SecretChange::Remove => vault.forget(&key, SecretKind::DatabasePassword),
        },
        move |s, stored| {
            if let Err(err) = stored {
                s.welcome.notice = Some(format!("The connection was saved, but not its password: {err}"));
            }
            match window {
                Some(Window::Reconnects(at)) => welcome::reconnect(s, &id, at, connect),
                _ if connect => welcome::connect(s, &id),
                _ => {}
            }
        },
    );
}

#[cfg(test)]
mod tests;
