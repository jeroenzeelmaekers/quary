use std::fmt;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::storage::without_byte_order_mark;

/// A JSON object, with its keys in sorted order.
pub type Object = Map<String, Value>;

/// Rewrites a document in place from one version to the next.
pub type Migration = fn(&mut Object);

const VERSION: &str = "version";

/// A typed value stored as one versioned JSON object.
pub trait Document: Default {
    /// Step `n` upgrades version `n + 1` to `n + 2`, so the current version is one more than
    /// the number of steps.
    const MIGRATIONS: &'static [Migration];

    /// Reads whatever the object holds, taking the default for anything missing or mistyped
    /// and keeping the keys it does not know.
    fn from_object(object: Object) -> Self;

    /// The value with its unknown keys, without the version. A key set to null asks to remove
    /// everything under it from the file, also what this build could not read.
    fn to_object(&self) -> Object;

    /// The version this build writes.
    fn current_version() -> u64 {
        Self::MIGRATIONS.len() as u64 + 1
    }
}

/// The bytes are not a JSON object, so nothing in them can be read as a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotADocument;

impl fmt::Display for NotADocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a JSON object")
    }
}

impl std::error::Error for NotADocument {}

/// A document read from bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded<T> {
    pub value: T,
    /// The older version the bytes were written in, when they had to be upgraded.
    pub migrated_from: Option<u64>,
    pub stored: Stored,
}

/// A document as it is in its file, beside what this build read in it. The two differ where the
/// file holds something this build cannot read, such as a choice a newer version added.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stored {
    original: Object,
    read_as: Object,
    /// Whether there is no file yet, so the first save writes every key.
    is_new: bool,
}

impl Stored {
    /// Nothing in the file yet, and the defaults in use.
    pub fn fresh<T: Document>() -> Stored {
        Stored {
            original: Object::new(),
            read_as: T::default().to_object(),
            is_new: true,
        }
    }

    /// What this run knew when it read the file before, over what the file holds `now`.
    pub(super) fn reread(&self, now: Stored) -> Stored {
        Stored {
            original: now.original,
            read_as: self.read_as.clone(),
            is_new: false,
        }
    }

    /// Whether the file holds something under `outer`, `inner`, readable or not.
    pub(super) fn holds(&self, outer: &str, inner: &str) -> bool {
        self.original.get(outer).and_then(|value| value.get(inner)).is_some()
    }
}

/// Reads a document. A missing or unusable version counts as version 1. A version newer than
/// this build's is read for what this build understands and kept, so [`encode`] does not
/// relabel a newer document as an older one.
pub fn decode<T: Document>(bytes: &[u8]) -> Result<Decoded<T>, NotADocument> {
    let Ok(Value::Object(mut object)) = serde_json::from_slice::<Value>(without_byte_order_mark(bytes)) else {
        return Err(NotADocument);
    };
    let current = T::current_version();
    let found = object
        .get(VERSION)
        .and_then(Value::as_u64)
        .filter(|version| *version >= 1)
        .unwrap_or(1);
    let done = usize::try_from(found - 1).unwrap_or(usize::MAX);
    for step in T::MIGRATIONS.iter().skip(done) {
        step(&mut object);
    }
    if found <= current {
        object.remove(VERSION);
    }
    let original = object.clone();
    let value = T::from_object(object);
    let read_as = value.to_object();
    Ok(Decoded {
        value,
        migrated_from: (found < current).then_some(found),
        stored: Stored {
            original,
            read_as,
            is_new: false,
        },
    })
}

/// Writes a document as indented JSON with its version.
pub fn encode<T: Document>(value: &T) -> Vec<u8> {
    encode_onto(value, &Stored::fresh::<T>()).0
}

/// Writes a document over what it was read from, changing only what differs from what was read:
/// a value this build could not read keeps its original until it is set to something else or an
/// entry holding it is removed as a whole. A key missing from an existing file stays missing until
/// it changes, as it may have been removed by hand. Also returns what is stored once the bytes are
/// written.
pub fn encode_onto<T: Document>(value: &T, stored: &Stored) -> (Vec<u8>, Stored) {
    let now = value.to_object();
    let mut object = stored.original.clone();
    carry(&stored.read_as, &now, &mut object, Nulls::Remove);
    for (key, value) in &now {
        if stored.is_new && !object.contains_key(key) {
            object.insert(key.clone(), without_nulls(value));
        }
    }
    put_version::<T>(&mut object);
    let bytes = text_of(&object);
    let stored = Stored {
        original: object,
        read_as: now,
        is_new: false,
    };
    (bytes, stored)
}

fn put_version<T: Document>(object: &mut Object) {
    let kept = object.get(VERSION).and_then(Value::as_u64).unwrap_or(0);
    object.insert(VERSION.to_owned(), Value::from(T::current_version().max(kept)));
}

fn text_of(object: &Object) -> Vec<u8> {
    format!("{:#}\n", Value::Object(object.clone())).into_bytes()
}

/// Carries the changes made between `base` and `edited` over to `loaded`, key by key, so that
/// edits made to the defaults before a file finished loading are not lost and do not hide the
/// rest of the file.
pub fn rebase<T: Document>(base: &T, edited: &T, loaded: &T) -> T {
    let mut onto = loaded.to_object();
    carry(&base.to_object(), &edited.to_object(), &mut onto, Nulls::Keep);
    T::from_object(onto)
}

/// What to do with a key set to null, which asks to remove everything under it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nulls {
    Keep,
    Remove,
}

fn carry(base: &Object, edited: &Object, onto: &mut Object, nulls: Nulls) {
    for (key, read) in base.iter().filter(|(key, _)| !edited.contains_key(*key)) {
        remove_read(key, read, onto);
    }
    let nothing = Object::new();
    for (key, now) in edited {
        let was = base.get(key);
        if was == Some(now) {
            continue;
        }
        match (now, onto.get_mut(key)) {
            (Value::Null, _) if nulls == Nulls::Remove => {
                onto.remove(key);
            }
            (Value::Object(now), under) => {
                let was = was.and_then(Value::as_object).unwrap_or(&nothing);
                if let Some(Value::Object(under)) = under {
                    carry(was, now, under, nulls);
                    continue;
                }
                let mut changed = Object::new();
                carry(was, now, &mut changed, nulls);
                if !changed.is_empty() {
                    onto.insert(key.clone(), Value::Object(changed));
                }
            }
            _ => {
                onto.insert(key.clone(), now.clone());
            }
        }
    }
}

/// Removes what was read under `key`, and the key itself once nothing unread is left there.
fn remove_read(key: &str, read: &Value, onto: &mut Object) {
    if let (Value::Object(read), Some(Value::Object(under))) = (read, onto.get_mut(key)) {
        for (key, read) in read {
            remove_read(key, read, under);
        }
        if !under.is_empty() {
            return;
        }
    }
    onto.remove(key);
}

fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.clone(), without_nulls(value)))
            .collect::<Object>()
            .into(),
        _ => value.clone(),
    }
}

/// Takes the keys a document knows out of an object, leaving the unknown ones.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields(Object);

impl Fields {
    pub fn new(object: Object) -> Fields {
        Fields(object)
    }

    /// The value under `key`, or `None` when it is missing or of another type.
    pub fn take<T: DeserializeOwned>(&mut self, key: &str) -> Option<T> {
        self.0.remove(key).and_then(|value| serde_json::from_value(value).ok())
    }

    /// The number under `key` rounded and clamped into `min..=max`, or `None` when it is
    /// missing or not a number.
    pub fn take_whole(&mut self, key: &str, min: u32, max: u32) -> Option<u32> {
        self.take::<f64>(key).map(|number| whole(number, min, max))
    }

    /// The object under `key`, empty when it is missing or of another type.
    pub fn take_object(&mut self, key: &str) -> Object {
        match self.0.remove(key) {
            Some(Value::Object(object)) => object,
            _ => Object::new(),
        }
    }

    /// The items of the array under `key`, none when it is missing or of another type.
    pub fn take_items(&mut self, key: &str) -> Vec<Value> {
        match self.0.remove(key) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    /// The text items of the array under `key`, skipping items that are not text.
    pub fn take_texts(&mut self, key: &str) -> Vec<String> {
        self.take_items(key).into_iter().filter_map(text).collect()
    }

    /// The keys nothing took.
    pub fn rest(self) -> Object {
        self.0
    }
}

pub(super) fn text(value: Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

pub(super) fn whole(number: f64, min: u32, max: u32) -> u32 {
    if number.is_nan() {
        return min;
    }
    number.round().clamp(f64::from(min), f64::from(max)) as u32
}

pub(super) fn texts<'a>(items: impl IntoIterator<Item = &'a String>) -> Value {
    Value::Array(items.into_iter().cloned().map(Value::String).collect())
}

#[cfg(test)]
pub(super) mod test_support {
    use super::*;

    /// A document whose second version renamed `colour` to `color`.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct Dummy {
        pub color: String,
        pub rest: Object,
    }

    fn rename_colour(object: &mut Object) {
        if let Some(colour) = object.remove("colour") {
            object.insert("color".to_owned(), colour);
        }
    }

    impl Document for Dummy {
        const MIGRATIONS: &'static [Migration] = &[rename_colour];

        fn from_object(object: Object) -> Self {
            let mut fields = Fields::new(object);
            Dummy {
                color: fields.take("color").unwrap_or_default(),
                rest: fields.rest(),
            }
        }

        fn to_object(&self) -> Object {
            let mut object = self.rest.clone();
            object.insert("color".to_owned(), Value::from(self.color.clone()));
            object
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::test_support::Dummy;
    use super::*;

    fn object(value: Value) -> Object {
        match value {
            Value::Object(object) => object,
            other => panic!("{other} is not an object"),
        }
    }

    fn parsed(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    #[test]
    fn version_1_is_migrated_to_version_2() {
        let decoded = decode::<Dummy>(br#"{"version": 1, "colour": "red", "size": 3}"#).unwrap();
        assert_eq!(decoded.migrated_from, Some(1));
        assert_eq!(decoded.value.color, "red");
        assert_eq!(
            parsed(&encode(&decoded.value)),
            json!({"version": 2, "color": "red", "size": 3})
        );
    }

    #[test]
    fn a_document_without_a_usable_version_is_read_as_version_1() {
        for bytes in [
            &br#"{"colour": "red"}"#[..],
            br#"{"version": "two", "colour": "red"}"#,
            br#"{"version": 0, "colour": "red"}"#,
            br#"{"version": -4, "colour": "red"}"#,
        ] {
            let decoded = decode::<Dummy>(bytes).unwrap();
            assert_eq!(decoded.migrated_from, Some(1));
            assert_eq!(decoded.value.color, "red");
            assert_eq!(parsed(&encode(&decoded.value))["version"], json!(2));
        }
    }

    #[test]
    fn the_current_version_is_not_migrated() {
        let decoded = decode::<Dummy>(br#"{"version": 2, "colour": "old key", "color": "blue"}"#).unwrap();
        assert_eq!(decoded.migrated_from, None);
        assert_eq!(decoded.value.color, "blue");
        assert_eq!(decoded.value.rest, object(json!({"colour": "old key"})));
    }

    #[test]
    fn a_newer_version_keeps_its_number_and_its_keys() {
        let decoded = decode::<Dummy>(br#"{"version": 7, "color": "blue", "hue": 210}"#).unwrap();
        assert_eq!(decoded.migrated_from, None);
        assert_eq!(decoded.value.color, "blue");
        assert_eq!(
            parsed(&encode(&decoded.value)),
            json!({"version": 7, "color": "blue", "hue": 210})
        );
    }

    #[test]
    fn bytes_that_are_not_a_json_object_are_refused() {
        for bytes in [
            &b"not json"[..],
            b"",
            b"{\"color\": ",
            b"[1, 2]",
            b"42",
            b"null",
            b"\xff\xfe",
        ] {
            assert_eq!(decode::<Dummy>(bytes), Err(NotADocument));
        }
    }

    #[test]
    fn encoding_is_indented_sorted_and_ends_with_a_newline() {
        let dummy = Dummy {
            color: "red".to_owned(),
            rest: object(json!({"a": 1})),
        };
        assert_eq!(
            String::from_utf8(encode(&dummy)).unwrap(),
            "{\n  \"a\": 1,\n  \"color\": \"red\",\n  \"version\": 2\n}\n"
        );
    }

    #[test]
    fn fields_take_known_keys_and_leave_the_rest() {
        let mut fields = Fields::new(object(json!({
            "name": "x",
            "count": "many",
            "size": 12.6,
            "huge": 1e12,
            "negative": -3,
            "list": ["a", 1, "b", null],
            "nested": {"k": true},
            "not_nested": 4,
            "other": [1]
        })));
        assert_eq!(fields.take::<String>("name"), Some("x".to_owned()));
        assert_eq!(fields.take::<u32>("count"), None);
        assert_eq!(fields.take::<u32>("absent"), None);
        assert_eq!(fields.take_whole("size", 1, 100), Some(13));
        assert_eq!(fields.take_whole("huge", 1, 100), Some(100));
        assert_eq!(fields.take_whole("negative", 1, 100), Some(1));
        assert_eq!(fields.take_whole("absent", 1, 100), None);
        assert_eq!(fields.take_texts("list"), ["a", "b"]);
        assert_eq!(fields.take_object("nested"), object(json!({"k": true})));
        assert_eq!(fields.take_object("not_nested"), Object::new());
        assert_eq!(fields.rest(), object(json!({"other": [1]})));
    }

    #[test]
    fn rebase_carries_only_what_was_edited() {
        let base = Dummy::default();
        let mut edited = base.clone();
        edited.rest = object(json!({"widths": {"id": 80}}));
        let loaded = Dummy {
            color: "blue".to_owned(),
            rest: object(json!({"widths": {"id": 60, "name": 120}, "kept": true})),
        };
        let rebased = rebase(&base, &edited, &loaded);
        assert_eq!(rebased.color, "blue");
        assert_eq!(
            rebased.rest,
            object(json!({"widths": {"id": 80, "name": 120}, "kept": true}))
        );
    }

    #[test]
    fn rebase_carries_replaced_and_removed_keys() {
        let base = Dummy {
            color: "red".to_owned(),
            rest: object(json!({"gone": 1, "same": 2})),
        };
        let edited = Dummy {
            color: "green".to_owned(),
            rest: object(json!({"same": 2})),
        };
        let loaded = Dummy {
            color: "blue".to_owned(),
            rest: object(json!({"gone": 5, "same": 9, "version": 7})),
        };
        let rebased = rebase(&base, &edited, &loaded);
        assert_eq!(rebased.color, "green");
        assert_eq!(rebased.rest, object(json!({"same": 9, "version": 7})));
    }

    #[test]
    fn rebase_without_edits_is_the_loaded_document() {
        let loaded = Dummy {
            color: "blue".to_owned(),
            rest: object(json!({"kept": [1, 2]})),
        };
        assert_eq!(rebase(&Dummy::default(), &Dummy::default(), &loaded), loaded);
    }
}
