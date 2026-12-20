use std::{fmt, str::FromStr};

#[cfg(not(target_arch = "wasm32"))]
use atoll_store::BlobId;
use atoll_types::ContentId;
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;

/// A human-readable lookup key such as `lobby:menu/navigator`.
///
/// The namespace and each slash-separated path component consist of lowercase
/// ASCII letters, digits, dots, underscores or hyphens. Empty components and
/// the special components `.` and `..` are forbidden.
#[derive(
    Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(try_from = "String")]
pub struct ContentKey(String);

/// The input is not a namespaced Kraken key.
#[derive(Debug, thiserror::Error)]
#[error("expected a lowercase namespace:path key with nonempty path components")]
pub struct InvalidKey;

pub(crate) fn valid_component(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && value.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.')
        })
}

impl ContentKey {
    /// The part before the colon.
    pub fn namespace(&self) -> &str {
        self.0.split_once(':').map_or("", |(ns, _)| ns)
    }

    /// The exact key used for lookup.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ContentKey {
    type Error = InvalidKey;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let (ns, path) = value.split_once(':').ok_or(InvalidKey)?;
        if !valid_component(ns) || !path.split('/').all(valid_component) {
            return Err(InvalidKey);
        }
        Ok(Self(value))
    }
}

impl FromStr for ContentKey {
    type Err = InvalidKey;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.to_owned().try_into()
    }
}

impl fmt::Display for ContentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A network-local pin for a draft or immutable release manifest.
#[derive(
    Clone,
    Copy,
    Debug,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
pub struct RevisionRef {
    /// Permanent identity, independent of the current lookup key.
    pub id: ContentId,
    /// Exact, one-based revision of this identity.
    pub revision: u64,
}

/// A typed edge in an authored revision. A release resolves it to a specific pin.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Dependency {
    /// JSON Pointer to this occurrence in the payload, including any array index.
    pub path: String,
    /// Permanent ID of the referenced content in the same network.
    pub id: ContentId,
    /// Required schema family of the target.
    pub schema: String,
}

/// One immutable save. The default type includes the canonical JSON payload.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ContentRevision<P = Value> {
    /// Permanent identity.
    pub id: ContentId,
    /// The key at the time of this save.
    pub key: ContentKey,
    /// One-based per-item sequence.
    pub revision: u64,
    /// Registered schema family.
    pub schema: String,
    /// Exact version used for validation.
    pub schema_version: u32,
    /// Previous revision of this identity, absent only on creation.
    pub parent: Option<u64>,
    /// Normalized payload, or the unit value in metadata queries.
    pub payload: P,
    /// References extracted from declared fields in deterministic order.
    pub dependencies: Vec<Dependency>,
    /// BLAKE3 address of the canonical payload bytes alone.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// True for the terminal retirement revision, which retains the last payload.
    pub tombstone: bool,
}

/// The table row and lightweight result of list and history queries.
/// Use the revision's pin to load its payload.
#[cfg(not(target_arch = "wasm32"))]
pub type RevisionMetadata = ContentRevision<()>;

#[cfg(not(target_arch = "wasm32"))]
impl<P> ContentRevision<P> {
    /// Pin this save independently of later edits, renames or deletion.
    pub fn reference(&self) -> RevisionRef {
        RevisionRef {
            id: self.id,
            revision: self.revision,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl RevisionMetadata {
    pub(crate) fn attach(self, payload: Value) -> ContentRevision {
        ContentRevision {
            id: self.id,
            key: self.key,
            revision: self.revision,
            schema: self.schema,
            schema_version: self.schema_version,
            parent: self.parent,
            payload,
            dependencies: self.dependencies,
            digest: self.digest,
            tombstone: self.tombstone,
        }
    }
}
