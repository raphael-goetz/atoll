//! Build Java pushes from published metadata and a trusted public address.

use std::str::FromStr;

use atoll_store::BlobId;
use atoll_types::ReleaseId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use url::Url;
use uuid::Uuid;

use super::{HostError, HostedRelease};
use crate::compiler::Target;

/// HTTP(S) origin with an optional reverse-proxy prefix, preceding `/packs/`.
/// Only host configuration may supply this value. Never derive it from request headers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicBaseUrl(String);

impl FromStr for PublicBaseUrl {
    type Err = HostError;

    fn from_str(value: &str) -> Result<Self, HostError> {
        let url = Url::parse(value).map_err(|_| HostError::InvalidBase)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || value.contains(['\\', '\r', '\n', '\t'])
            || url.as_str().len() > 2_048
        {
            return Err(HostError::InvalidBase);
        }
        Ok(Self(url.as_str().trim_end_matches('/').to_owned()))
    }
}

impl Default for PublicBaseUrl {
    fn default() -> Self {
        Self("http://localhost:8080".into())
    }
}

impl PublicBaseUrl {
    /// Immutable URL for the full ZIP, independent of release and session.
    pub fn pack_url(&self, digest: BlobId) -> String {
        format!("{}/packs/{digest}.zip", self.0)
    }
}

/// One ordered offer for a single connection. Request a fresh one for a retry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Delivery {
    /// Immutable release to register with the session.
    pub release: ReleaseId,
    /// Compiler profile for the whole stack.
    pub target: Target,
    /// BLAKE3 address of the matching server-side manifest.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// Base first, overlays in increasing precedence.
    pub packs: Vec<DeliveryPack>,
}

/// Delivery data for one layer. The URL and hashes are cache keys across pushes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveryPack {
    /// Protocol identifier of the first push on a connection. The same layer
    /// always gets the same one, because clients cache downloads under it.
    pub uuid: Uuid,
    /// Layer name unique within this release.
    pub name: String,
    /// Zero-based load position.
    pub order: u32,
    /// Block the content gate until this layer is applied.
    pub required: bool,
    /// Names of preceding layers this one requires.
    pub dependencies: Vec<String>,
    /// Absolute, publicly reachable URL.
    pub url: String,
    /// Lowercase Java SHA-1 of the complete ZIP.
    pub sha1: String,
    /// BLAKE3 of the complete ZIP.
    #[schemars(with = "String")]
    pub digest: BlobId,
    /// Exact ZIP length in bytes.
    pub size: u64,
}

/// Stable identifier of a layer for its `repeat`th push after the first on one
/// connection. A client keeps each download under this ID and the SHA-1, so
/// every join must offer the same one. Its replies carry nothing but the ID, so
/// a second push on the same connection needs another.
pub(crate) fn push_id(name: &str, digest: BlobId, repeat: u32) -> Uuid {
    let hash = Sha1::new()
        .chain_update(b"atoll/pack-push/v1/")
        .chain_update(digest.to_string())
        .chain_update(repeat.to_be_bytes())
        .chain_update(name)
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

impl HostedRelease {
    /// Resolve the ordered stack with the IDs of a first push. A connection
    /// that has used one already gets another, see `PackSession::renew`.
    pub fn delivery(&self, base: &PublicBaseUrl) -> Delivery {
        Delivery {
            release: self.release,
            target: self.target,
            manifest: self.manifest,
            packs: self
                .packs
                .iter()
                .map(|layer| DeliveryPack {
                    uuid: push_id(&layer.name, layer.pack.blake3, 0),
                    name: layer.name.clone(),
                    order: layer.order,
                    required: layer.required,
                    dependencies: layer.dependencies.clone(),
                    url: base.pack_url(layer.pack.blake3),
                    sha1: layer.sha1.clone(),
                    digest: layer.pack.blake3,
                    size: layer.pack.size,
                })
                .collect(),
        }
    }
}
