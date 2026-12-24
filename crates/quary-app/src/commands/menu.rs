//! The menu bar: every command under its category, with its title, its first keys and whether it
//! can run now.

use rune::{AppHandle, MenuItem, Shortcut, Tx};

use crate::state::AppState;

use super::Keymap;

/// The key equivalent a menu shows for `id`: its first keys, when the menu bar can show them.
fn key_equivalent(keymap: &Keymap, id: &str) -> Option<Shortcut> {
    keymap.keys(id)?.chords().first()?.to_string().parse().ok()
}

/// One menu item per command. The window sees an item's keys before the menu does, so a focused
/// editor keeps them and the keymap runs the command; picking the item runs it too.
pub fn items(s: &AppState) -> Vec<MenuItem<AppState>> {
    super::all()
        .map(|command| {
            let id = command.id;
            let item = MenuItem::with_action(command.title, move |s: &mut AppState, tx: &mut Tx| {
                super::invoke(s, id, tx);
            })
            .id(id)
            .menu(command.category)
            .enabled((command.enabled)(s))
            .keys_first();
            let item = match super::checked(s, id) {
                Some(on) => item.checked(on),
                None => item,
            };
            match key_equivalent(&s.keymap, id) {
                Some(shortcut) => item.key_equivalent(shortcut),
                None => item,
            }
        })
        .collect()
}

/// Keeps the menu bar's enabled and ticked items in step with the state, setting the menu again
/// only when one of them changed.
#[derive(Default)]
pub struct MenuSync {
    shown: Option<Vec<(bool, Option<bool>)>>,
}

impl MenuSync {
    pub fn sync(&mut self, s: &AppState, handle: &AppHandle<AppState>) {
        let items_now: Vec<_> = super::all()
            .map(|c| ((c.enabled)(s), super::checked(s, c.id)))
            .collect();
        if self.shown.as_ref() == Some(&items_now) {
            return;
        }
        self.shown = Some(items_now);
        if let Err(err) = handle.set_menu(items(s)) {
            eprintln!("quary: the menu bar could not be set: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;
    use crate::{query_tab, sidebar};

    #[test]
    fn every_command_has_a_menu_item_under_its_category() {
        let mut s = AppState::new(None);
        crate::windows::open_workspace(&mut s, Source::demo());
        let items = items(&s);
        assert_eq!(items.len(), super::super::all().count());
        let run = items
            .iter()
            .find(|i| i.item_id() == query_tab::RUN)
            .expect("run is listed");
        assert_eq!(run.title(), "Run");
        assert_eq!(run.location(), &rune::MenuLocation::Named("Query".into()));
        assert!(run.is_enabled() && run.is_keys_first());
        let stop = items
            .iter()
            .find(|i| i.item_id() == query_tab::STOP)
            .expect("stop is listed");
        assert!(!stop.is_enabled());
    }

    #[test]
    fn every_default_first_key_fits_a_menu() {
        let keymap = Keymap::default();
        for command in super::super::all().filter(|c| !c.default_keys.is_empty()) {
            assert!(
                key_equivalent(&keymap, command.id).is_some(),
                "{} has no key equivalent",
                command.id
            );
        }
    }

    #[test]
    fn picking_a_disabled_item_does_nothing() {
        let mut s = AppState::new(None);
        let items = items(&s);
        let toggle = items
            .iter()
            .find(|i| i.item_id() == sidebar::TOGGLE)
            .expect("toggle is listed");
        assert!(!toggle.invoke(&mut s, &mut Tx::default()));
    }
}
