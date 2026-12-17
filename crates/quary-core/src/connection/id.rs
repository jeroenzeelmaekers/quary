use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

static GENERATED: AtomicU64 = AtomicU64::new(0);

fn random_u64() -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(GENERATED.fetch_add(1, Ordering::Relaxed));
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos()),
    );
    hasher.finish()
}

fn uuid_v4() -> String {
    let high = (random_u64() & 0xffff_ffff_ffff_0fff) | 0x4000;
    let low = (random_u64() & 0x3fff_ffff_ffff_ffff) | 0x8000_0000_0000_0000;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0xffff,
        low >> 48,
        low & 0xffff_ffff_ffff
    )
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// An id that is not a UUID in its 8-4-4-4-12 hexadecimal form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidId(String);

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "'{}' is not a UUID", self.0)
    }
}

impl std::error::Error for InvalidId {}

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// A new random (version 4) id.
            pub fn generate() -> Self {
                Self(uuid_v4())
            }

            /// Accepts a UUID in its 8-4-4-4-12 hexadecimal form, in either case.
            pub fn parse(text: &str) -> Result<Self, InvalidId> {
                if is_uuid(text) {
                    Ok(Self(text.to_ascii_lowercase()))
                } else {
                    Err(InvalidId(text.chars().take(64).collect()))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;

            fn try_from(text: String) -> Result<Self, InvalidId> {
                Self::parse(&text)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

uuid_id!(
    /// Identifies a saved connection; also the key its secrets are stored under.
    ConnectionId
);
uuid_id!(
    /// Identifies a group of saved connections.
    GroupId
);

/// Milliseconds since the Unix epoch, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(u64);

impl Timestamp {
    pub fn now() -> Self {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        Self(u64::try_from(millis).unwrap_or(u64::MAX))
    }

    pub fn from_unix_millis(millis: u64) -> Self {
        Self(millis)
    }

    pub fn unix_millis(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn generated_ids_are_version_4_uuids_and_distinct() {
        let ids: HashSet<String> = (0..2000).map(|_| ConnectionId::generate().to_string()).collect();
        assert_eq!(ids.len(), 2000);
        for id in &ids {
            assert!(is_uuid(id), "{id}");
            assert_eq!(id.as_bytes()[14], b'4', "{id}");
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "{id}");
        }
    }

    #[test]
    fn parse_accepts_uuids_and_rejects_everything_else() {
        let cases = [
            ("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f", true),
            ("7F3C1A52-9B1E-4C7A-8D2F-0A1B2C3D4E5F", true),
            ("", false),
            ("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5", false),
            ("7f3c1a529b1e4c7a8d2f0a1b2c3d4e5f0000", false),
            ("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5g", false),
            ("../../etc/passwd", false),
        ];
        for (text, valid) in cases {
            assert_eq!(GroupId::parse(text).is_ok(), valid, "{text}");
        }
        assert_eq!(
            ConnectionId::parse("7F3C1A52-9B1E-4C7A-8D2F-0A1B2C3D4E5F")
                .map(|id| id.to_string())
                .ok()
                .as_deref(),
            Some("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f")
        );
        assert_eq!(
            ConnectionId::parse("nope").map_err(|error| error.to_string()),
            Err("'nope' is not a UUID".to_string())
        );
    }

    #[test]
    fn ids_deserialise_only_from_uuids() {
        let good: Result<ConnectionId, _> = serde_json::from_str("\"7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f\"");
        assert!(good.is_ok());
        let bad: Result<ConnectionId, _> = serde_json::from_str("\"not-an-id\"");
        assert!(bad.is_err());
    }

    #[test]
    fn timestamps_are_plain_millisecond_numbers() {
        let stamp = Timestamp::from_unix_millis(1_700_000_000_123);
        assert_eq!(serde_json::to_string(&stamp).ok().as_deref(), Some("1700000000123"));
        assert!(Timestamp::now() > stamp);
    }
}
