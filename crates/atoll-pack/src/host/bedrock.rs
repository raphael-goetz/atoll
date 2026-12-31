//! Both transports serve one immutable ZIP. The private index is resolved by
//! scope and release on a trusted connection, never by a player-supplied path.

use atoll_store::{BlobError, BlobId, Storage};
use atoll_types::ReleaseId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{CHUNK_SIZE, HostError, PackHost, PackReader, PublicBaseUrl, Target};
use crate::bedrock::{BedrockIndex, VERSION};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct BedrockPin {
    pub digest: BlobId,
    pub index: BlobId,
    pub uuid: Uuid,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// Resource data to offer at join. Keep this with the connection through a
/// server change. The index address identifies the server tables separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BedrockOffer {
    /// Frozen content release.
    pub release: ReleaseId,
    /// Pack ID, also in manifest.json.
    pub uuid: Uuid,
    /// Pack version in the stack.
    pub version: &'static str,
    /// Whether declining the pack prevents play.
    pub required: bool,
    /// Omit the CDN address to use only game-port requests.
    pub url: Option<String>,
    /// Storage address of the public ZIP.
    pub digest: BlobId,
    /// Storage address of the private server table, never sent to players.
    pub index: BlobId,
    /// Raw SHA-256 of the entire ZIP.
    pub sha256: [u8; 32],
    /// ZIP length in bytes.
    pub size: u64,
    /// Maximum bytes per response.
    pub chunk_size: u32,
    /// Number of requests needed to fetch the complete ZIP.
    pub chunk_count: u32,
}

/// Read-only access to the exact pack offered to one connection.
pub struct BedrockTransfer {
    offer: BedrockOffer,
    reader: PackReader,
}

/// One validated response to a resource pack chunk request.
#[derive(Debug, PartialEq, Eq)]
pub struct BedrockChunk {
    /// Zero-based request number.
    pub index: u32,
    /// Start of the bytes within the ZIP.
    pub offset: u64,
    /// Verified bytes. Only the last piece can be short.
    pub data: Vec<u8>,
}

impl PackHost {
    fn bedrock_pin(
        &self,
        scope: &str,
        release: ReleaseId,
    ) -> Result<(BedrockPin, bool), HostError> {
        let build = self.build(scope, release, Target::Java26_4_1)?;
        if !build.published {
            return Err(HostError::NotFound);
        }
        let pin = build.bedrock.ok_or(HostError::NotFound)?;
        let base = build.info.packs.first().ok_or(BlobError::Corrupt)?;
        Ok((pin, base.required))
    }

    /// Load a verified, published Bedrock index for a trusted network scope.
    pub fn bedrock_index(
        &self,
        scope: &str,
        release: ReleaseId,
    ) -> Result<BedrockIndex, HostError> {
        let (pin, _) = self.bedrock_pin(scope, release)?;
        let bytes = self
            .store
            .blobs()
            .clone()
            .with_verify_on_read(true)
            .get(pin.index)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Bind the active desktop selectors to this release's phone resources.
    /// The private document travels with the tables. Retired reservations,
    /// authored content and the full build manifest stay on the host.
    pub fn bedrock_document(&self, scope: &str, release: ReleaseId) -> Result<Vec<u8>, HostError> {
        use std::collections::BTreeMap;
        #[derive(Serialize)]
        struct Document {
            #[serde(flatten)]
            index: BedrockIndex,
            models: BTreeMap<String, String>,
            fonts: BTreeMap<String, BTreeMap<char, char>>,
            sounds: BTreeMap<String, String>,
        }
        let mut index = self.bedrock_index(scope, release)?;
        let info = self.get(scope, release, Target::Java26_4_1)?;
        let blobs = self.store.blobs().clone().with_verify_on_read(true);
        let manifest: super::PackManifest = serde_json::from_slice(&blobs.get(info.manifest)?)?;
        let mut fonts = BTreeMap::new();
        for (id, pictures) in &index.pictures {
            let font = index.entries.get(id).ok_or(BlobError::Corrupt)?;
            let mut chars = BTreeMap::new();
            for (name, picture) in pictures {
                let from = manifest
                    .allocations
                    .glyphs
                    .get(id)
                    .and_then(|values| values.get(name))
                    .ok_or(BlobError::Corrupt)?;
                chars.insert(*from, picture.character);
            }
            fonts.insert(font.key.to_string(), chars.clone());
            fonts.insert(id.to_string().to_ascii_lowercase(), chars);
        }
        let models = manifest
            .allocations
            .item_models
            .iter()
            .filter(|(id, _)| index.items.contains_key(*id))
            .map(|(id, key)| (key.to_string(), id.to_string()))
            .collect();
        let sounds = index
            .entries
            .values()
            .filter(|entry| entry.kind == atoll_content::Kind::Sound)
            .map(|entry| (entry.key.to_string(), entry.name.clone()))
            .collect();
        // The wire registry looks up names and numbers only for items and
        // blocks. Other bindings above and the actor definitions stand alone.
        // Keep server-only entries (such as a lobby scene) out of the table
        // fingerprint so the same pack can cross the gate without a reload.
        index
            .entries
            .retain(|id, _| index.items.contains_key(id) || index.blocks.contains_key(id));
        Ok(serde_json::to_vec(&Document {
            index,
            models,
            fonts,
            sounds,
        })?)
    }

    /// Prepare a published offer and the matching chunk reader. Pass no public
    /// base when the game port is the only service reachable by players.
    pub fn bedrock_transfer(
        &self,
        scope: &str,
        release: ReleaseId,
        base: Option<&PublicBaseUrl>,
    ) -> Result<BedrockTransfer, HostError> {
        let (pin, required) = self.bedrock_pin(scope, release)?;
        let reader = self.open(pin.digest)?.ok_or(BlobError::Corrupt)?;
        if reader.len() != pin.size || reader.is_empty() {
            return Err(BlobError::Corrupt.into());
        }
        let count = pin.size.div_ceil(CHUNK_SIZE as u64);
        let chunk_count = u32::try_from(count).map_err(|_| BlobError::Corrupt)?;
        Ok(BedrockTransfer {
            reader,
            offer: BedrockOffer {
                release,
                required,
                uuid: pin.uuid,
                version: VERSION,
                url: base.map(|origin| origin.pack_url(pin.digest)),
                sha256: pin.sha256,
                digest: pin.digest,
                index: pin.index,
                size: pin.size,
                chunk_size: CHUNK_SIZE as u32,
                chunk_count,
            },
        })
    }
}

impl BedrockTransfer {
    /// Metadata for both the initial offer and the chunk transfer.
    pub fn offer(&self) -> &BedrockOffer {
        &self.offer
    }

    /// Reject unrelated IDs, stale versions and out-of-range requests before
    /// reading any bytes. Repeated and out-of-order requests are idempotent.
    pub fn chunk(&self, pack_id: &str, index: u32) -> Result<BedrockChunk, HostError> {
        let id = self.offer.uuid.to_string();
        if (pack_id != id && pack_id != format!("{id}_{}", self.offer.version))
            || index >= self.offer.chunk_count
        {
            return Err(HostError::NotFound);
        }
        let offset = u64::from(index) * CHUNK_SIZE as u64;
        let data = self.reader.read_chunk(offset, CHUNK_SIZE)?;
        Ok(BedrockChunk {
            index,
            offset,
            data,
        })
    }
}
