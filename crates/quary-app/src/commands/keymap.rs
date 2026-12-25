//! Which keys start which command: each command's default keys, or the keys the user chose for it.

use std::collections::BTreeMap;

use rune::{Chord, KeyPlatform, Keybind};

use crate::query_tab::definition;
use crate::table_tab::{commit, edit, structure};
use crate::{query_tab, table_tab, welcome};

/// Keys the standard menus and the system already answer: Undo, Redo, the clipboard, Select
/// All, Minimize, Hide and Quit. ⌘W is not among them: Close Tab takes it from the standard
/// Close item, as Safari's does.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the shortcuts setting is the first to list conflicts")
)]
pub const RESERVED: &[&str] = &[
    "mod+z",
    "mod+shift+z",
    "mod+x",
    "mod+c",
    "mod+v",
    "mod+a",
    "mod+m",
    "mod+h",
    "mod+alt+h",
    "mod+q",
];

/// Commands that may answer the same keys because they act on different kinds of tab, on different
/// sides of one or on different windows, so no more than one of them is enabled at a time: the keys
/// run the one that is.
pub const SHARED: &[[&str; 2]] = &[
    [query_tab::RUN, table_tab::REFRESH],
    [query_tab::RUN, table_tab::APPLY_ALL],
    [query_tab::STOP, table_tab::STOP],
    [welcome::FIND, table_tab::FILTER],
    [query_tab::RUN, structure::REFRESH],
    [table_tab::REFRESH, structure::REFRESH],
    [edit::DUPLICATE, welcome::DUPLICATE],
    [definition::SAVE, commit::COMMIT],
];

fn shared(first: &str, second: &str) -> bool {
    SHARED
        .iter()
        .any(|pair| *pair == [first, second] || *pair == [second, first])
}

struct Binding {
    id: &'static str,
    keys: Keybind,
}

/// The keys of every registered command, in registry order.
pub struct Keymap {
    bindings: Vec<Binding>,
}

/// Two commands that answer the same keys, or a command that takes keys the system already uses.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the shortcuts setting is the first to list conflicts")
)]
pub enum Conflict {
    Shared {
        keys: String,
        first: &'static str,
        second: &'static str,
    },
    Reserved {
        keys: String,
        command: &'static str,
    },
}

impl Default for Keymap {
    fn default() -> Keymap {
        Keymap::with_overrides(&BTreeMap::new())
    }
}

impl Keymap {
    /// The default keys, with `overrides` (command id to keybind spec, as the settings file keeps
    /// them) in their place. An override that does not parse leaves the default; `"none"` unbinds.
    pub fn with_overrides(overrides: &BTreeMap<String, String>) -> Keymap {
        let bindings = super::all()
            .map(|command| {
                let chosen = overrides.get(command.id).and_then(|spec| spec.parse().ok());
                let keys = chosen.unwrap_or_else(|| command.default_keys.parse().unwrap_or_default());
                Binding { id: command.id, keys }
            })
            .collect();
        Keymap { bindings }
    }

    pub fn keys(&self, id: &str) -> Option<&Keybind> {
        self.bindings.iter().find(|b| b.id == id).map(|b| &b.keys)
    }

    /// How the first keys of `id` read here: `"⌘↩"`, or `""` when it has none.
    pub fn label(&self, id: &str) -> String {
        self.keys(id).map(Keybind::label).unwrap_or_default()
    }

    /// The command whose keys `hit` accepts, the first registered when more than one does.
    pub fn command_for(&self, hit: impl Fn(&Chord) -> bool) -> Option<&'static str> {
        self.commands_for(hit).next()
    }

    /// Every command whose keys `hit` accepts, in registry order: more than one only for the
    /// commands of [`SHARED`].
    pub fn commands_for(&self, hit: impl Fn(&Chord) -> bool) -> impl Iterator<Item = &'static str> {
        self.bindings
            .iter()
            .filter(move |b| b.keys.chords().iter().any(&hit))
            .map(|b| b.id)
    }

    /// Every pair of commands that share keys on `platform`, and every command that takes
    /// [`RESERVED`] keys.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the shortcuts setting is the first to list conflicts")
    )]
    pub fn conflicts_on(&self, platform: KeyPlatform) -> Vec<Conflict> {
        let reserved: Vec<Chord> = RESERVED.iter().filter_map(|spec| Chord::parse(spec).ok()).collect();
        let mut found = Vec::new();
        for (at, binding) in self.bindings.iter().enumerate() {
            for chord in binding.keys.chords_on(platform) {
                let keys = || chord.label_on(platform);
                if reserved.iter().any(|r| r.same_keys(chord, platform)) {
                    found.push(Conflict::Reserved {
                        keys: keys(),
                        command: binding.id,
                    });
                }
                for later in &self.bindings[at + 1..] {
                    if !shared(binding.id, later.id)
                        && later
                            .keys
                            .chords_on(platform)
                            .iter()
                            .any(|c| c.same_keys(chord, platform))
                    {
                        found.push(Conflict::Shared {
                            keys: keys(),
                            first: binding.id,
                            second: later.id,
                        });
                    }
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{query_tab, sidebar};
    use rune::{Key, KeyEvent, Mods};

    const PLATFORMS: [KeyPlatform; 3] = [KeyPlatform::Mac, KeyPlatform::Windows, KeyPlatform::Linux];

    fn overrides(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(id, keys)| ((*id).to_owned(), (*keys).to_owned()))
            .collect()
    }

    #[test]
    fn commands_of_a_query_and_a_table_tab_share_keys_and_only_with_each_other() {
        let keymap = Keymap::default();
        let r = cmd(Key::Command('r'));
        let bound: Vec<&str> = keymap
            .commands_for(|chord| chord.matches_on(&r, KeyPlatform::Mac))
            .collect();
        assert_eq!(bound, [query_tab::RUN, table_tab::REFRESH, structure::REFRESH]);
        for (key, first, second) in [
            (Key::Enter, query_tab::RUN, table_tab::APPLY_ALL),
            (Key::Command('.'), query_tab::STOP, table_tab::STOP),
            (Key::Command('f'), welcome::FIND, table_tab::FILTER),
        ] {
            let pressed = cmd(key);
            let bound: Vec<&str> = keymap
                .commands_for(|chord| chord.matches_on(&pressed, KeyPlatform::Mac))
                .collect();
            assert_eq!(bound, [first, second]);
        }
        let keymap = Keymap::with_overrides(&overrides(&[(sidebar::TOGGLE, "mod+r")]));
        assert_eq!(keymap.conflicts_on(KeyPlatform::Mac).len(), 3);
    }

    fn command_on(keymap: &Keymap, ev: &KeyEvent) -> Option<&'static str> {
        keymap.command_for(|chord| chord.matches_on(ev, KeyPlatform::Mac))
    }

    fn cmd(key: Key) -> KeyEvent {
        KeyEvent { key, mods: Mods::CMD }
    }

    #[test]
    fn every_default_keybind_parses() {
        for command in super::super::all() {
            assert!(
                command.default_keys.parse::<Keybind>().is_ok(),
                "{} has default keys that do not parse: {:?}",
                command.id,
                command.default_keys
            );
        }
    }

    #[test]
    fn no_two_commands_share_default_keys_or_take_reserved_ones() {
        for platform in PLATFORMS {
            assert_eq!(Keymap::default().conflicts_on(platform), Vec::new(), "on {platform:?}");
        }
    }

    #[test]
    fn a_duplicate_shortcut_is_a_conflict() {
        let keymap = Keymap::with_overrides(&overrides(&[(sidebar::TOGGLE, "mod+t")]));
        assert_eq!(
            keymap.conflicts_on(KeyPlatform::Mac),
            vec![Conflict::Shared {
                keys: "⌘T".into(),
                first: "tab.new",
                second: sidebar::TOGGLE,
            }]
        );
    }

    #[test]
    fn a_reserved_shortcut_is_a_conflict() {
        let keymap = Keymap::with_overrides(&overrides(&[(query_tab::STOP, "mod+q")]));
        assert_eq!(
            keymap.conflicts_on(KeyPlatform::Mac),
            vec![Conflict::Reserved {
                keys: "⌘Q".into(),
                command: query_tab::STOP,
            }]
        );
    }

    #[test]
    fn keys_resolve_to_their_command() {
        let keymap = Keymap::default();
        assert_eq!(command_on(&keymap, &cmd(Key::Enter)), Some(query_tab::RUN));
        assert_eq!(command_on(&keymap, &cmd(Key::Command('r'))), Some(query_tab::RUN));
        assert_eq!(command_on(&keymap, &cmd(Key::Command('.'))), Some(query_tab::STOP));
        let shift_b = KeyEvent {
            key: Key::Command('b'),
            mods: Mods::CMD.union(Mods::SHIFT),
        };
        assert_eq!(command_on(&keymap, &shift_b), Some(sidebar::TOGGLE));
        let ctrl_s = KeyEvent {
            key: Key::Command('s'),
            mods: Mods::CMD.union(Mods::CTRL),
        };
        assert_eq!(command_on(&keymap, &ctrl_s), Some(sidebar::TOGGLE));
        assert_eq!(command_on(&keymap, &cmd(Key::Command('s'))), Some(definition::SAVE));
        assert_eq!(command_on(&keymap, &cmd(Key::Command('b'))), None);
        assert_eq!(
            command_on(
                &keymap,
                &KeyEvent {
                    key: Key::Enter,
                    mods: Mods::NONE
                }
            ),
            None
        );
    }

    #[test]
    fn an_override_replaces_the_default_keys() {
        let keymap = Keymap::with_overrides(&overrides(&[(query_tab::RUN, "mod+shift+k")]));
        let shift_k = KeyEvent {
            key: Key::Command('k'),
            mods: Mods::CMD.union(Mods::SHIFT),
        };
        assert_eq!(command_on(&keymap, &shift_k), Some(query_tab::RUN));
        assert_eq!(command_on(&keymap, &cmd(Key::Enter)), Some(table_tab::APPLY_ALL));
        let label = keymap.keys(query_tab::RUN).map(|k| k.label_on(KeyPlatform::Mac));
        assert_eq!(label.as_deref(), Some("⇧⌘K"));
    }

    #[test]
    fn an_override_that_does_not_parse_keeps_the_default_and_none_unbinds() {
        let keymap = Keymap::with_overrides(&overrides(&[
            (query_tab::RUN, "mod+nonsense+"),
            (query_tab::STOP, "none"),
            ("query.nothing", "mod+k"),
        ]));
        assert_eq!(command_on(&keymap, &cmd(Key::Enter)), Some(query_tab::RUN));
        assert_eq!(command_on(&keymap, &cmd(Key::Command('.'))), Some(table_tab::STOP));
        assert_eq!(keymap.label(query_tab::STOP), "");
        assert!(keymap.keys("query.nothing").is_none());
    }

    #[test]
    fn labels_read_as_the_platform_writes_them() {
        let keymap = Keymap::default();
        let label = |id, platform| keymap.keys(id).map(|k| k.label_on(platform));
        assert_eq!(label(query_tab::RUN, KeyPlatform::Mac).as_deref(), Some("⌘↩"));
        assert_eq!(label(sidebar::TOGGLE, KeyPlatform::Mac).as_deref(), Some("⌃⌘S"));
        assert_eq!(label(structure::SHOW, KeyPlatform::Mac).as_deref(), Some("⌃⌘]"));
        assert_eq!(label(structure::SHOW_DATA, KeyPlatform::Mac).as_deref(), Some("⌃⌘["));
        assert_eq!(
            label(query_tab::RUN, KeyPlatform::Windows).as_deref(),
            Some("Ctrl+Enter")
        );
    }
}
