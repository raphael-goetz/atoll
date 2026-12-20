use std::{fmt, str::FromStr};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An editable `namespace:path/to/resource` name. Every segment is nonempty,
/// uses lowercase ASCII letters, digits, dot, underscore or hyphen, and must
/// contain a non-dot character. No implicit namespace or path normalization.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String")]
#[schemars(with = "String", extend("pattern" = "^[.]*[a-z0-9_-][a-z0-9._-]*:[.]*[a-z0-9_-][a-z0-9._-]*(/[.]*[a-z0-9_-][a-z0-9._-]*)*$"))]
pub struct Key(String);

/// Invalid logical resource name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected namespace:path with safe, nonempty lowercase resource segments")]
pub struct ParseKeyError;

impl TryFrom<String> for Key {
    type Error = ParseKeyError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        fn segment(s: &str) -> bool {
            s.bytes().any(|b| b != b'.')
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        }

        let (namespace, path) = value.split_once(':').ok_or(ParseKeyError)?;
        if !segment(namespace) || !path.split('/').all(segment) {
            return Err(ParseKeyError);
        }
        Ok(Self(value))
    }
}

impl Key {
    /// Default world for builds that predate explicitly scoped block pools.
    pub fn overworld() -> Self {
        Self("minecraft:overworld".into())
    }

    /// The full namespaced key.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The namespace before the colon.
    pub fn namespace(&self) -> &str {
        self.0.split_once(':').map_or("", |(ns, _)| ns)
    }

    /// The logical resource path, including any nested folders.
    pub fn path(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, path)| path)
    }
}

impl FromStr for Key {
    type Err = ParseKeyError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.to_owned().try_into()
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A BLAKE3 address in the blob store's canonical lowercase hexadecimal format.
/// Asset import verifies the bytes. This crate only checks the wire address.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String")]
#[schemars(with = "String", extend("pattern" = "^[0-9a-f]{64}$"))]
pub struct AssetHash(String);

/// Invalid wire representation of an asset digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("expected a BLAKE3 hash of exactly 64 lowercase hexadecimal digits")]
pub struct ParseAssetHashError;

impl TryFrom<String> for AssetHash {
    type Error = ParseAssetHashError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(ParseAssetHashError);
        }
        Ok(Self(value))
    }
}

impl FromStr for AssetHash {
    type Err = ParseAssetHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.to_owned().try_into()
    }
}

impl fmt::Display for AssetHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Frozen asset binding. Identical bytes can legitimately have multiple paths.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    /// Fully qualified logical name, including any file extension.
    pub path: Key,
    /// Expected digest at this path.
    pub hash: AssetHash,
}
