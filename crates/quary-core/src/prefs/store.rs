use super::document::{Document, Stored, decode, encode_onto};
use crate::storage::{Storage, StorageError, without_byte_order_mark};

/// Where a loaded document's value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Nothing was stored yet: the defaults.
    Fresh,
    /// The stored document, in the current version or a newer one.
    Stored,
    /// The stored document, upgraded from an older version.
    Migrated { from: u64 },
    /// The stored bytes were not a document. They were moved to `to` and the defaults are used.
    SetAside { to: String },
    /// The stored bytes could not be read or moved. The defaults are used and must not be
    /// saved over what is there.
    Unreadable { why: String },
}

impl Origin {
    /// Whether saving would not destroy anything that could not be read.
    pub fn may_save(&self) -> bool {
        !matches!(self, Origin::Unreadable { .. })
    }
}

/// A document and where its value came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded<T> {
    pub value: T,
    pub origin: Origin,
    /// What the value was read from, to write changes onto; empty for the defaults.
    pub stored: Stored,
}

/// Reads a document from its storage. This never fails: whatever cannot be read becomes the
/// defaults, and [`Origin`] says what happened.
pub fn load<T: Document>(storage: &dyn Storage) -> Loaded<T> {
    let defaults = |origin| Loaded {
        value: T::default(),
        origin,
        stored: Stored::fresh::<T>(),
    };
    let bytes = match storage.read() {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return defaults(Origin::Fresh),
        Err(error) => return defaults(Origin::Unreadable { why: error.to_string() }),
    };
    if is_blank(&bytes) {
        return defaults(Origin::Fresh);
    }
    match decode::<T>(&bytes) {
        Ok(decoded) => Loaded {
            value: decoded.value,
            origin: decoded
                .migrated_from
                .map_or(Origin::Stored, |from| Origin::Migrated { from }),
            stored: decoded.stored,
        },
        Err(_) => match storage.set_aside() {
            Ok(to) => defaults(Origin::SetAside { to }),
            Err(error) => defaults(Origin::Unreadable { why: error.to_string() }),
        },
    }
}

fn is_blank(bytes: &[u8]) -> bool {
    without_byte_order_mark(bytes).iter().all(u8::is_ascii_whitespace)
}

/// Writes what changed in a document since it was `stored`, over what its storage holds now, so
/// a change another program made in the meantime stays unless the same value changed here.
/// Returns what is stored then. Bytes that stopped being a JSON object are left alone and
/// reported under `name`.
pub fn save<T: Document>(
    storage: &dyn Storage,
    name: &str,
    value: &T,
    stored: &Stored,
) -> Result<Stored, StorageError> {
    let under = match storage.read()? {
        Some(bytes) if !is_blank(&bytes) => {
            let now = decode::<T>(&bytes).map_err(|_| {
                StorageError::new("save", name, "the file is no longer valid JSON and was left as it is")
            })?;
            stored.reread(now.stored)
        }
        _ => stored.clone(),
    };
    let (bytes, stored) = encode_onto(value, &under);
    storage.write(&bytes)?;
    Ok(stored)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::super::document::test_support::Dummy;
    use super::super::settings::{Appearance, Settings};
    use super::super::ui_state::UiState;
    use super::*;
    use crate::storage::test_support::TempDir;
    use crate::storage::{FileStorage, MemoryStorage};

    struct Locked;

    impl Storage for Locked {
        fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
            Err(StorageError::new("read", "settings.json", "permission denied"))
        }

        fn write(&self, _: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::new("write", "settings.json", "permission denied"))
        }

        fn set_aside(&self) -> Result<String, StorageError> {
            Err(StorageError::new("set aside", "settings.json", "permission denied"))
        }
    }

    struct Stuck(&'static [u8]);

    impl Storage for Stuck {
        fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(Some(self.0.to_vec()))
        }

        fn write(&self, _: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }

        fn set_aside(&self) -> Result<String, StorageError> {
            Err(StorageError::new("set aside", "settings.json", "read-only folder"))
        }
    }

    #[test]
    fn nothing_stored_loads_the_defaults() {
        let loaded = load::<Settings>(&MemoryStorage::new());
        assert_eq!(loaded.value, Settings::default());
        assert_eq!(loaded.origin, Origin::Fresh);
        assert!(loaded.origin.may_save());
    }

    #[test]
    fn an_empty_file_loads_the_defaults_without_being_set_aside() {
        for bytes in [&b""[..], b" \n\t"] {
            let storage = MemoryStorage::holding(bytes);
            assert_eq!(load::<Settings>(&storage).origin, Origin::Fresh);
            assert!(storage.aside().is_empty());
        }
    }

    #[test]
    fn what_was_saved_loads_back() {
        let storage = MemoryStorage::new();
        let mut settings = Settings::default();
        settings.appearance = Appearance::Dark;
        settings.table_page_size = 200;
        assert!(save(&storage, "settings.json", &settings, &Stored::fresh::<Settings>()).is_ok());
        let loaded = load::<Settings>(&storage);
        assert_eq!(loaded.value, settings);
        assert_eq!(loaded.origin, Origin::Stored);
    }

    #[test]
    fn an_older_version_is_migrated_on_load_and_saved_as_the_current_one() {
        let storage = MemoryStorage::holding(br#"{"version": 1, "colour": "red", "kept": true}"#);
        let loaded = load::<Dummy>(&storage);
        assert_eq!(loaded.origin, Origin::Migrated { from: 1 });
        assert_eq!(loaded.value.color, "red");
        assert_eq!(storage.writes(), 0);

        assert!(save(&storage, "dummy.json", &loaded.value, &loaded.stored).is_ok());
        let stored: Value = serde_json::from_slice(&storage.read().unwrap().unwrap()).unwrap();
        assert_eq!(stored, json!({"version": 2, "color": "red", "kept": true}));
        assert_eq!(load::<Dummy>(&storage).origin, Origin::Stored);
    }

    #[test]
    fn bytes_that_are_not_json_are_set_aside_and_the_defaults_are_used() {
        let storage = MemoryStorage::holding(b"{ \"appearance\": \"dark\", <<<<<<< HEAD");
        let loaded = load::<Settings>(&storage);
        assert_eq!(loaded.value, Settings::default());
        assert!(matches!(loaded.origin, Origin::SetAside { .. }));
        assert!(loaded.origin.may_save());
        assert_eq!(storage.aside(), [b"{ \"appearance\": \"dark\", <<<<<<< HEAD".to_vec()]);
        assert_eq!(storage.read(), Ok(None));
        assert_eq!(storage.writes(), 0);
    }

    #[test]
    fn a_file_that_is_not_json_is_renamed_next_to_itself() {
        let dir = TempDir::new("not-json");
        let path = dir.0.join("ui-state.json");
        fs::write(&path, b"\x00\x01 definitely not json").unwrap();
        let storage = FileStorage::new(&path);

        let loaded = load::<UiState>(&storage);

        assert_eq!(loaded.value, UiState::default());
        let Origin::SetAside { to } = loaded.origin else {
            panic!("{:?}", loaded.origin);
        };
        assert_eq!(fs::read(&to).unwrap(), b"\x00\x01 definitely not json");
        assert!(!path.exists());
        let names = dir.names();
        assert_eq!(names.len(), 1);
        assert!(names[0].starts_with("ui-state.json.corrupt-"), "{names:?}");

        assert!(save(&storage, "ui-state.json", &loaded.value, &loaded.stored).is_ok());
        assert_eq!(load::<UiState>(&storage).origin, Origin::Stored);
        assert_eq!(dir.names().len(), 2);
    }

    #[test]
    fn a_file_with_wrong_values_is_read_in_place_and_not_set_aside() {
        let dir = TempDir::new("wrong-values");
        let path = dir.0.join("settings.json");
        fs::write(
            &path,
            br#"{"version": 1, "table_page_size": "lots", "appearance": "dark"}"#,
        )
        .unwrap();

        let loaded = load::<Settings>(&FileStorage::new(&path));

        assert_eq!(loaded.origin, Origin::Stored);
        assert_eq!(loaded.value.appearance, Appearance::Dark);
        assert_eq!(loaded.value.table_page_size, Settings::TABLE_PAGE_SIZE);
        assert_eq!(dir.names(), ["settings.json"]);
    }

    #[test]
    fn a_save_keeps_what_another_program_changed_since_the_file_was_read() {
        let storage = MemoryStorage::new();
        let loaded = load::<Settings>(&storage);
        let by_hand = br#"{"version": 1, "table_page_size": 250, "appearance": "dark", "note": "mine"}"#;
        storage.write(by_hand).unwrap();
        let mut settings = loaded.value;
        settings.query_row_cap = 5_000;

        let stored = save(&storage, "settings.json", &settings, &loaded.stored).unwrap();
        let saved = load::<Settings>(&storage).value;
        assert_eq!((saved.table_page_size, saved.query_row_cap), (250, 5_000));
        assert_eq!(saved.appearance, Appearance::Dark);

        settings.appearance = Appearance::Light;
        assert!(save(&storage, "settings.json", &settings, &stored).is_ok());
        let saved = load::<Settings>(&storage).value;
        assert_eq!(saved.table_page_size, 250);
        assert_eq!(saved.appearance, Appearance::Light);
    }

    #[test]
    fn a_key_removed_by_hand_during_a_run_stays_removed() {
        let storage =
            MemoryStorage::holding(br#"{"version": 1, "table_page_size": 250, "note": 1, "keymap": {"a": "b"}}"#);
        let loaded = load::<Settings>(&storage);
        let mut settings = loaded.value;
        storage.write(br#"{"version": 1}"#).unwrap();

        settings.query_row_cap = 5_000;
        let stored = save(&storage, "settings.json", &settings, &loaded.stored).unwrap();
        settings.keymap.insert("query.run".to_owned(), "cmd+r".to_owned());
        assert!(save(&storage, "settings.json", &settings, &stored).is_ok());

        let written: Value = serde_json::from_slice(&storage.read().unwrap().unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"version": 1, "query_row_cap": 5000, "keymap": {"query.run": "cmd+r"}})
        );
    }

    #[test]
    fn a_file_that_stopped_being_json_is_not_written_over() {
        let storage = MemoryStorage::holding(b"{ half an edit");
        let error = save(
            &storage,
            "settings.json",
            &Settings::default(),
            &Stored::fresh::<Settings>(),
        );
        let message = error.unwrap_err().to_string();
        assert!(message.contains("settings.json"), "{message}");
        assert_eq!(storage.writes(), 0);
        assert_eq!(storage.read(), Ok(Some(b"{ half an edit".to_vec())));
    }

    #[test]
    fn a_file_that_starts_with_a_byte_order_mark_is_read_and_not_set_aside() {
        let storage = MemoryStorage::holding(b"\xef\xbb\xbf{\"version\": 1, \"appearance\": \"dark\"}");
        let loaded = load::<Settings>(&storage);
        assert_eq!(loaded.origin, Origin::Stored);
        assert_eq!(loaded.value.appearance, Appearance::Dark);
        assert!(storage.aside().is_empty());

        let blank = MemoryStorage::holding(b"\xef\xbb\xbf\n");
        assert_eq!(load::<Settings>(&blank).origin, Origin::Fresh);
        assert!(blank.aside().is_empty());
    }

    #[test]
    fn a_storage_that_cannot_be_read_gives_the_defaults_and_forbids_saving() {
        let loaded = load::<Settings>(&Locked);
        assert_eq!(loaded.value, Settings::default());
        assert_eq!(
            loaded.origin,
            Origin::Unreadable {
                why: "could not read settings.json: permission denied".to_owned()
            }
        );
        assert!(!loaded.origin.may_save());
    }

    #[test]
    fn bytes_that_cannot_be_set_aside_are_not_saved_over() {
        let loaded = load::<Settings>(&Stuck(b"not json"));
        assert_eq!(loaded.value, Settings::default());
        assert!(matches!(loaded.origin, Origin::Unreadable { .. }));
        assert!(!loaded.origin.may_save());
    }
}
