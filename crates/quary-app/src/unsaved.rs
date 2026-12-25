//! A connection opened from a URL is temporary: it is saved nowhere. Its window offers to save
//! it, which opens the connection form filled with what the URL said.

use quary_core::connection::{ConnectionConfig, ConnectionDraft, Password};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::commands::{self, Command};
use crate::source::Source;
use crate::state::AppState;
use crate::ui::{self, Theme};
use crate::workspace::Workspace;
use crate::{connection_form, windows};

/// The connection a URL described, until it is saved. The password stays in memory.
#[derive(Clone)]
pub struct Unsaved {
    pub draft: ConnectionDraft,
    pub password: Option<Password>,
    /// Whether the window's offer to save it was waved away; the command stays.
    pub dismissed: bool,
}

pub const SAVE: &str = "workspace.save_connection";

pub const COMMANDS: &[Command] = &[Command {
    id: SAVE,
    title: "Save This Connection…",
    category: "Connection",
    default_keys: "",
    enabled: |s| {
        s.current()
            .is_some_and(|w| w.source.unsaved.is_some() && w.confirm.is_none())
            && s.welcome.store().is_some()
            && !s.welcome.has_overlay()
    },
    run: save,
}];

/// Shows the welcome window with the form filled from the focused workspace's connection.
fn save(s: &mut AppState, tx: &mut Tx) {
    let current = s.current().map(|w| (w.id, w.source.unsaved.clone()));
    let Some((id, Some(unsaved))) = current else { return };
    windows::show_welcome(s, tx);
    connection_form::open_unsaved(s, &unsaved, id);
}

/// Follows a save of the temporary connection `source`: once saved as it is, it is the
/// saved connection `config` and offers nothing more. Saved with another server or tunnel, what the window is on is
/// still saved nowhere, so it keeps its name and its offer.
pub fn saved_as(source: &mut Source, draft: &ConnectionDraft, config: &ConnectionConfig) {
    match &mut source.unsaved {
        Some(unsaved) if !unsaved.draft.goes_where(draft) => unsaved.draft.renew_id(),
        _ => source.become_saved(config),
    }
}

/// The offer above the active tab, until it is taken up or waved away.
pub fn offer(s: &AppState, w: &Workspace, t: &Theme) -> Option<El> {
    if w.source.unsaved.as_ref()?.dismissed {
        return None;
    }
    let id = w.id;
    let save = Button::new("Save…")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .disabled(!commands::is_enabled(s, SAVE))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, SAVE, tx);
        })
        .build(&t.kit)
        .key("unsaved/save");
    let later = Button::new("Not Now")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            if let Some(unsaved) = s.workspace_mut(id).and_then(|w| w.source.unsaved.as_mut()) {
                unsaved.dismissed = true;
            }
        })
        .build(&t.kit)
        .key("unsaved/dismiss");
    let line = row()
        .w_full()
        .px(t.space.md)
        .py(t.space.xs)
        .gap(t.space.md)
        .center_y()
        .child(
            text("This connection isn't saved.")
                .font(t.ty.secondary)
                .color(t.kit.c.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(later)
        .child(save);
    Some(col().key("unsaved").w_full().child(line).child(ui::rule(t)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use quary_core::connection::{ConnectionStore, Environment, TextField};
    use quary_core::secrets::{MemorySecrets, SecretKind, Secrets};

    use super::*;
    use crate::welcome::{Saved, Welcome};
    use crate::windows::{MAIN, Role};
    use crate::workspace::WorkspaceId;

    const SECRET: &str = "generated-test-secret";

    /// The main window on a URL's server, before the welcome window was ever shown.
    fn opened() -> (AppState, WorkspaceId, Arc<MemorySecrets>) {
        let secrets = Arc::new(MemorySecrets::new());
        let mut s = AppState::new(None);
        s.welcome = Welcome::with_secrets(secrets.clone());
        s.welcome.saved = Saved::Loaded(ConnectionStore::new());
        let url = Password::new(format!("postgres://app:{SECRET}@localhost/orders"));
        let id = s.open(Source::from_url(&url).expect("the URL opens"));
        s.windows.opened(MAIN, Role::Workspace(id));
        (s, id, secrets)
    }

    fn save_offered(s: &AppState, id: WorkspaceId) -> bool {
        s.workspace(id).is_some_and(|w| w.source.unsaved.is_some())
    }

    #[test]
    fn saving_a_temporary_connection_keeps_its_password_only_in_the_keychain() {
        let (mut s, id, secrets) = opened();
        assert!(commands::invoke(&mut s, SAVE, &mut Tx::default()));
        s.windows.focus(MAIN);
        assert!(
            s.current().is_some_and(|w| w.id == id),
            "the connection's window is in front again"
        );
        assert!(!commands::is_enabled(&s, SAVE), "the form is open already");
        connection_form::with_form(&mut s, |form| {
            assert_eq!(form.draft.text(TextField::Database), "orders");
            assert!(!form.url.text.contains(SECRET), "{}", form.url.text);
            form.set_field(TextField::Name, "Orders".into());
        });
        connection_form::save(&mut s, false);
        assert!(!save_offered(&s, id));
        assert_eq!(s.workspace(id).map(|w| w.source.name.as_str()), Some("Orders"));
        let store = s.welcome.store().unwrap();
        let saved = &store.connections()[0];
        let password = secrets.get(&saved.id, SecretKind::DatabasePassword).unwrap();
        assert_eq!(password, Some(Password::new(SECRET)));
        let written = String::from_utf8(store.to_bytes().unwrap()).unwrap();
        assert!(written.contains("Orders") && !written.contains(SECRET), "{written}");
    }

    #[test]
    fn saving_another_server_leaves_the_window_named_and_offered_as_it_was() {
        for (field, value) in [(TextField::Host, "db.example.com"), (TextField::Port, "6543")] {
            let (mut s, id, _) = opened();
            for name in ["Elsewhere", "Elsewhere again"] {
                assert!(commands::invoke(&mut s, SAVE, &mut Tx::default()));
                connection_form::with_form(&mut s, |form| {
                    form.set_field(TextField::Name, name.into());
                    form.set_field(field, value.into());
                });
                connection_form::save(&mut s, false);
                assert!(save_offered(&s, id));
                assert_eq!(s.workspace(id).map(|w| w.source.name.as_str()), Some("orders"));
                s.windows.focus(MAIN);
            }
            assert_eq!(s.welcome.store().unwrap().connections().len(), 2);
        }
    }

    /// Saves the offered connection with `field` set to `value`, then renames what was saved and
    /// makes it production.
    fn saved_then_edited(field: TextField, value: &str) -> (AppState, WorkspaceId) {
        let (mut s, id, _) = opened();
        assert!(commands::invoke(&mut s, SAVE, &mut Tx::default()));
        connection_form::with_form(&mut s, |form| form.set_field(field, value.into()));
        connection_form::save(&mut s, false);
        let before = s.welcome.store().unwrap().connections()[0].clone();
        let mut after = before.clone();
        after.name = "Orders primary".into();
        after.environment = Environment::Production;
        s.connection_edited(&before, &after);
        (s, id)
    }

    #[test]
    fn a_window_saved_as_it_is_follows_later_edits() {
        let (s, id) = saved_then_edited(TextField::Name, "Orders");
        let source = &s.workspace(id).unwrap().source;
        assert_eq!(source.name, "Orders primary");
        assert_eq!(source.environment, Some(Environment::Production));
    }

    #[test]
    fn a_window_saved_as_another_server_follows_no_edit() {
        let (s, id) = saved_then_edited(TextField::Host, "db.example.com");
        let source = &s.workspace(id).unwrap().source;
        assert_eq!((source.name.as_str(), source.environment), ("orders", None));
    }

    #[test]
    fn cancelling_leaves_the_connection_temporary() {
        let (mut s, id, _) = opened();
        assert!(commands::invoke(&mut s, SAVE, &mut Tx::default()));
        connection_form::discard(&mut s);
        assert!(save_offered(&s, id));
        assert!(s.welcome.store().unwrap().connections().is_empty());
    }

    #[test]
    fn nothing_is_offered_for_the_demo() {
        let mut s = AppState::new(None);
        s.welcome.saved = Saved::Loaded(ConnectionStore::new());
        let id = windows::open_workspace(&mut s, Source::demo());
        assert!(!save_offered(&s, id));
        assert!(!commands::is_enabled(&s, SAVE));
    }
}
