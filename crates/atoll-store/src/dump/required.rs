//! External files needed to use the rows of one backup snapshot. Read only
//! the pins in the on-disk schemas. The domains that write the tables depend
//! on this crate, so the store cannot depend on their runtime types.

mod maps;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, de::IgnoredAny};

use crate::{BlobId, Error, Result, backup::BackupError};

#[derive(Default)]
pub(crate) struct Required {
    blobs: HashSet<BlobId>,
    maps: maps::Maps,
    // Outbox filenames are hashes of the keys accepted by control.
    results: BTreeMap<String, HashSet<String>>,
    keys: BTreeSet<&'static str>,
    /// The catalog keeps this high water mark even after deleting a row.
    pub(crate) erasure_revision: u64,
    /// Receipts for world handoffs still outstanding at the snapshot boundary.
    pub(crate) pending_world: BTreeMap<String, crate::backup::Erasure>,
}

// Keep in step with atoll-control's Manifest::retained_blobs, including old
// template revisions. A release ID is a database key, not a file digest.
#[derive(Deserialize)]
struct Desired {
    templates: BTreeMap<String, Template>,
}

#[derive(Deserialize)]
struct Template {
    revisions: BTreeMap<String, Manifest>,
}

#[derive(Deserialize)]
struct Manifest {
    runtime_digest: BlobId,
    configuration: BlobId,
    game: Option<BlobId>,
    game_manifest: Option<BlobId>,
    map: Option<BlobId>,
    pack: Option<BlobId>,
}

#[derive(Deserialize)]
struct Revision {
    digest: BlobId,
}

#[derive(Deserialize)]
struct Release {
    content: BTreeMap<String, Revision>,
    artifacts: BTreeMap<String, BlobId>,
    compatibility: Compatibility,
}

#[derive(Deserialize)]
struct Compatibility {
    allocation: Option<BlobId>,
}

#[derive(Deserialize)]
struct Build {
    info: Pack,
}

#[derive(Deserialize)]
struct Pack {
    manifest: BlobId,
    registry: BlobId,
}

#[derive(Deserialize)]
struct Archive {
    chunks: Vec<BlobId>,
}

#[derive(Deserialize)]
struct Asset {
    hash: BlobId,
    #[serde(default)]
    textures: Vec<Texture>,
}

#[derive(Deserialize)]
struct Texture {
    hash: BlobId,
}

#[derive(Deserialize)]
struct Destination {
    sealed_url: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Settings {
    key: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct StoredResult {
    instance_id: String,
    record: Round,
}

#[derive(Deserialize)]
struct Round {
    key: String,
}

impl Required {
    pub(crate) fn accepted(&self, instance: &str, file: &str) -> bool {
        self.results
            .get(instance)
            .is_some_and(|files| files.contains(file))
    }

    pub(super) fn row(&mut self, table: &str, schema: u32, bytes: &[u8]) -> Result<()> {
        match table {
            "parts.files" => self
                .blobs
                .extend(serde_json::from_slice::<BTreeMap<String, BlobId>>(bytes)?.into_values()),
            "control.game_results" => {
                let result: StoredResult = serde_json::from_slice(bytes)?;
                let digest = blake3::hash(result.record.key.as_bytes());
                self.results
                    .entry(result.instance_id)
                    .or_default()
                    .insert(format!("{digest}.json"));
            }
            "control.desired" => {
                let desired: Desired = serde_json::from_slice(bytes)?;
                for template in desired.templates.into_values() {
                    for m in template.revisions.into_values() {
                        self.blobs.extend([m.runtime_digest, m.configuration]);
                        self.blobs.extend(m.game);
                        self.blobs.extend(m.game_manifest);
                        self.blobs.extend(m.map);
                        self.blobs.extend(m.pack);
                    }
                }
            }
            // Kraken's index is a linked list per network. Every retained pin
            // occurs as a value, including the first one in the head row.
            "kraken.blobs" => self
                .blobs
                .extend(serde_json::from_slice::<Option<BlobId>>(bytes)?),
            // Check the release and revision records even if an index row is
            // missing. A release's own digest is a checksum of the manifest.
            "kraken.revisions" => {
                self.blobs
                    .insert(serde_json::from_slice::<Revision>(bytes)?.digest);
            }
            "kraken.releases" => {
                let release: Release = serde_json::from_slice(bytes)?;
                self.blobs.extend(release.artifacts.into_values());
                self.blobs.extend(release.compatibility.allocation);
                self.blobs
                    .extend(release.content.into_values().map(|r| r.digest));
            }
            // The pack host stores ZIP chunks, not the assembled ZIP.
            "packs.builds" => {
                let pack = serde_json::from_slice::<Build>(bytes)?.info;
                self.blobs.extend([pack.manifest, pack.registry]);
            }
            "packs.archives" => self
                .blobs
                .extend(serde_json::from_slice::<Archive>(bytes)?.chunks),
            "assets.entries" => {
                let asset: Asset = serde_json::from_slice(bytes)?;
                self.blobs.insert(asset.hash);
                self.blobs
                    .extend(asset.textures.into_iter().map(|t| t.hash));
            }
            "secrets.values" => {
                self.keys.insert("secrets.key");
            }
            "assistant.settings" => {
                if serde_json::from_slice::<Settings>(bytes)?.key.is_some() {
                    self.keys.insert("assistant.key");
                }
            }
            "webhooks.destinations" => {
                self.keys.insert("webhooks.key");
                if serde_json::from_slice::<Destination>(bytes)?
                    .sealed_url
                    .is_some()
                {
                    self.keys.insert("webhook-urls.key");
                }
            }
            "up.followed_lobbies" => {
                self.keys.insert("node/identity.key");
            }
            _ => {
                if !self.maps.row(table, bytes, &mut self.blobs)? {
                    return Ok(());
                }
            }
        }
        if schema != 1 {
            return Err(Error::SchemaMismatch {
                expected: 1,
                actual: schema,
            });
        }
        Ok(())
    }

    pub(super) fn expand(
        &mut self,
        data: &std::path::Path,
    ) -> std::result::Result<(), BackupError> {
        self.maps.expand(data, &mut self.blobs)
    }

    /// A similarly named file or an identical chunk elsewhere is no substitute
    /// for the exact path that a restored installation will open.
    pub(crate) fn copied(
        &mut self,
        path: &str,
        digest: &str,
        size: u64,
    ) -> std::result::Result<(), BackupError> {
        // A local node can predate the followed-lobby table. Its forwarding
        // secret is derived from the identity key and sorts before it.
        if path == "node/forwarding.secret" {
            self.keys.insert("node/identity.key");
        }
        if self.keys.remove(path) && size != 32 {
            return Err(BackupError::DamagedSource(format!(
                "invalid key file {path}"
            )));
        }
        if let Some((shard, name)) = path.strip_prefix("blobs/").and_then(|s| s.split_once('/'))
            && shard.len() == 2
            && name.len() == 62
            && !name.contains('/')
            && digest.starts_with(shard)
            && digest.ends_with(name)
        {
            self.blobs.remove(&digest.parse::<BlobId>()?);
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> std::result::Result<(), BackupError> {
        if let Some(file) = self.keys.first() {
            return Err(BackupError::DamagedSource(format!(
                "missing key file {file}"
            )));
        }
        if let Some(blob) = self.blobs.iter().next() {
            return Err(BackupError::DamagedSource(format!(
                "missing referenced blob {blob}"
            )));
        }
        Ok(())
    }
}
