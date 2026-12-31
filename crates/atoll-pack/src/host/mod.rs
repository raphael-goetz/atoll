//! Durable pack publication and bounded reads for the embedded HTTP host.
//!
//! The trusted build worker calls [PackHost::stage]. It pins a verified build
//! under one authenticated scope, release and compiler target. Only a committed
//! publication makes ZIPs public. Manifest and registry blobs stay private.
//! Run these synchronous methods on a blocking worker, outside simulation ticks.

mod bedrock;
mod delivery;
use bedrock::BedrockPin;
pub use bedrock::{BedrockChunk, BedrockOffer, BedrockTransfer};
mod observations;
pub use observations::{Application, PackObservations};

use std::collections::{BTreeSet, HashSet};

use atoll_content::{BlockRegistry, HudRegistry, ItemRegistry};
use atoll_store::{
    BlobError, BlobId, BlobStore, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
};
use atoll_types::{ApiError, ErrorCode, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compiler::{CompiledPack, Diagnostic, PackLayer, PackManifest, Target};

pub(crate) use delivery::push_id;
pub use delivery::{Delivery, DeliveryPack, PublicBaseUrl};

/// Maximum ZIP bytes read from disk at once. A one-chunk pack has the ZIP's own blob ID.
pub const CHUNK_SIZE: usize = 256 * 1024;

/// Failures at the build, storage and delivery boundaries.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// An invalid address, unsupported scheme or embedded credential.
    #[error("invalid public pack base URL")]
    InvalidBase,
    /// No matching release within this scope.
    #[error("no pack for this content release")]
    NotFound,
    /// A release/target pin is immutable.
    #[error("this content release already has another pack build")]
    Conflict,
    /// A compiler artifact failed verification.
    #[error("invalid pack build")]
    InvalidBuild(#[from] Diagnostic),
    /// Durable metadata could not be read or written.
    #[error("pack catalog unavailable")]
    Catalog(#[from] atoll_store::Error),
    /// A retained artifact is missing or damaged.
    #[error("pack artifact unavailable")]
    Artifact(#[from] BlobError),
    /// The compiler manifest could not be serialized.
    #[error("cannot encode pack manifest")]
    Manifest(#[from] serde_json::Error),
}

impl From<HostError> for ApiError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::NotFound => ApiError::new(
                ErrorCode::NotFound,
                "This content release has no published pack. Build it with pack.build and publish it with pack.publish",
            ),
            HostError::Conflict => ApiError::new(
                ErrorCode::Conflict,
                "This content release already has another pack build",
            ),
            HostError::InvalidBase | HostError::InvalidBuild(_) => ApiError::new(
                ErrorCode::InvalidInput,
                "Invalid pack configuration or build",
            ),
            HostError::Catalog(error) => error.into(),
            HostError::Artifact(_) | HostError::Manifest(_) => {
                ApiError::new(ErrorCode::Unavailable, "Pack artifact unavailable")
            }
        }
    }
}

/// Public delivery metadata. The private manifest also retains allocations,
/// fallback representations, source revisions and rig data.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostedRelease {
    /// Immutable release identity assigned by the content owner.
    pub release: ReleaseId,
    /// One release may be compiled for multiple profiles.
    pub target: Target,
    /// BLAKE3 of the canonical build manifest.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// BLAKE3 of the verified, server-only registry.
    #[schemars(with = "String")]
    pub registry: BlobId,
    /// Ordered, separately cacheable ZIPs.
    pub packs: Vec<PackLayer>,
}

#[derive(Serialize, Deserialize)]
struct Build {
    info: HostedRelease,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bedrock: Option<BedrockPin>,
    published: bool,
    /// The files were built for this earlier release with the same content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<ReleaseId>,
}

impl Build {
    fn downloads(&self) -> impl Iterator<Item = BlobId> + '_ {
        self.info
            .packs
            .iter()
            .map(|layer| layer.pack.blake3)
            .chain(self.bedrock.iter().map(|pin| pin.digest))
    }
}

// A reader needs only the public ZIP index, never a build or a user-supplied path.
#[derive(Serialize, Deserialize)]
struct Archive {
    size: u64,
    chunks: Vec<BlobId>,
    public: bool,
}

type BuildKey = (String, ReleaseId, Target);
const BUILDS: Table<BuildKey, Build> = Table::new("packs.builds", 1);
const ARCHIVES: Table<BlobId, Archive> = Table::new("packs.archives", 1);
const INDEX: Table<str, Vec<(ReleaseId, Target)>> = Table::new("packs.index", 1);
const SCOPES: Table<(), BTreeSet<String>> = Table::new("packs.scopes", 1);

/// Private proof of verification. Only the trusted host constructs this.
pub struct PreparedBuild {
    scope: String,
    info: HostedRelease,
    bedrock: Option<BedrockPin>,
    archives: Vec<(BlobId, Archive)>,
    source: Option<ReleaseId>,
}

impl PreparedBuild {
    /// Commit using the original host store. A conflicting pin returns None
    /// and never replaces an existing release or exposes an archive.
    pub fn commit(&self, tx: &mut WriteTx) -> atoll_store::Result<Option<HostedRelease>> {
        let scope = self.scope.as_str();
        let (release, target) = (self.info.release, self.info.target);
        let key = (self.scope.clone(), release, target);
        if let Some(record) = tx.get(BUILDS, &key)? {
            return Ok((record.value.info == self.info).then(|| self.info.clone()));
        }
        for (id, archive) in &self.archives {
            if tx.get(ARCHIVES, id)?.is_none() {
                tx.put(ARCHIVES, id, archive, Some(0))?;
            }
        }
        tx.put(
            BUILDS,
            &key,
            &Build {
                info: self.info.clone(),
                bedrock: self.bedrock,
                published: false,
                source: self.source,
            },
            Some(0),
        )?;
        let mut index = tx
            .get(INDEX, scope)?
            .map(|row| row.value)
            .unwrap_or_default();
        if index.is_empty() {
            let mut scopes = tx
                .get(SCOPES, &())?
                .map(|row| row.value)
                .unwrap_or_default();
            scopes.insert(scope.to_owned());
            tx.put(SCOPES, &(), &scopes, None)?;
        }
        index.push((release, target));
        tx.put(INDEX, scope, &index, None)?;
        Ok(Some(self.info.clone()))
    }
}

/// One installation's catalog. Clones share the store and publication state.
#[derive(Clone)]
pub struct PackHost {
    store: Store,
}

impl PackHost {
    /// Use the same embedded store as the operation registry.
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    /// Verify and durably retain the build before a publisher can select it.
    /// Repeating the same build is safe. Changing a pin requires a new release.
    pub fn stage(
        &self,
        scope: &str,
        release: ReleaseId,
        pack: &CompiledPack,
    ) -> Result<BlobId, HostError> {
        let staged = self.prepare_stage(scope, release, pack)?;
        let result = self
            .store
            .write(|tx| staged.commit(tx))?
            .ok_or(HostError::Conflict)?;
        Ok(result.manifest)
    }

    /// Verify and write the immutable objects without changing the catalog.
    /// The caller commits the returned handle together with its audit receipt.
    pub fn prepare_stage(
        &self,
        scope: &str,
        release: ReleaseId,
        pack: &CompiledPack,
    ) -> Result<PreparedBuild, HostError> {
        pack.verify()?;
        let target = pack.manifest.target.target;
        let blobs = self.store.blobs();
        let mut value = serde_json::to_value(&pack.manifest)?;
        value.sort_all_objects();
        let manifest = blobs.put(&serde_json::to_vec(&value)?)?;
        let info = HostedRelease {
            release,
            target,
            manifest,
            registry: blobs.put(&pack.registry)?,
            packs: pack.manifest.packs().collect(),
        };
        let bedrock = match (&pack.bedrock, &pack.manifest.bedrock) {
            (Some(resources), Some(meta)) => {
                let index = blobs.put(&resources.index_bytes()?)?;
                Some(BedrockPin {
                    digest: meta.pack.blake3,
                    index,
                    uuid: meta.uuid,
                    sha256: meta.sha256,
                    size: meta.pack.size,
                })
            }
            _ => None,
        };
        let mut archives = Vec::new();
        let downloads = info
            .packs
            .iter()
            .map(|layer| &layer.pack)
            .chain(pack.manifest.bedrock.iter().map(|meta| &meta.pack));
        let zips = pack
            .zips()
            .chain(pack.bedrock.iter().map(|pack| pack.zip.as_slice()));
        for (artifact, bytes) in downloads.zip(zips) {
            let chunks = bytes
                .chunks(CHUNK_SIZE)
                .map(|part| blobs.put(part))
                .collect::<Result<_, _>>()?;
            archives.push((
                artifact.blake3,
                Archive {
                    size: artifact.size,
                    chunks,
                    public: false,
                },
            ));
        }
        Ok(PreparedBuild {
            scope: scope.to_owned(),
            info,
            bedrock,
            archives,
            source: None,
        })
    }

    /// Give a release the files that were built for `source`, a release of
    /// the same scope with identical content. Nothing is compiled, so the
    /// pack stays byte for byte the one players already have.
    pub fn prepare_reuse(
        &self,
        scope: &str,
        source: ReleaseId,
        release: ReleaseId,
        target: Target,
    ) -> Result<PreparedBuild, HostError> {
        let Build {
            mut info, bedrock, ..
        } = self.build(scope, source, target)?;
        info.release = release;
        Ok(PreparedBuild {
            scope: scope.to_owned(),
            info,
            bedrock,
            archives: Vec::new(),
            source: Some(source),
        })
    }

    /// Whether a build took its files from an earlier release. Its carrier
    /// table then lacks what the releases in between reserved.
    pub fn reused(
        tx: &impl ReadTransaction,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<bool, HostError> {
        let build = tx
            .get(BUILDS, &(scope.to_owned(), release, target))?
            .ok_or(HostError::NotFound)?
            .value;
        Ok(build.source.is_some())
    }

    /// The releases whose builds these releases took over.
    pub fn sources(
        tx: &impl ReadTransaction,
        scope: &str,
        releases: &BTreeSet<ReleaseId>,
    ) -> Result<BTreeSet<ReleaseId>, HostError> {
        let index = tx.get(INDEX, scope)?.map(|row| row.value);
        let mut sources = BTreeSet::new();
        // Builds are listed after the one they took over, so a chain of them
        // is complete in one pass from the end.
        for (release, target) in index.unwrap_or_default().into_iter().rev() {
            if releases.contains(&release) || sources.contains(&release) {
                let build = tx
                    .get(BUILDS, &(scope.to_owned(), release, target))?
                    .ok_or(HostError::NotFound)?
                    .value;
                sources.extend(build.source);
            }
        }
        Ok(sources)
    }

    /// Releases of a scope with a build for this target, oldest first.
    pub fn built(
        tx: &impl ReadTransaction,
        scope: &str,
        target: Target,
    ) -> Result<Vec<ReleaseId>, HostError> {
        let index = tx.get(INDEX, scope)?.map(|row| row.value);
        Ok(index
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, built)| *built == target)
            .map(|(release, _)| release)
            .collect())
    }

    /// Inspect a scoped candidate and its current visibility in the plan's snapshot.
    pub fn inspect(
        tx: &impl ReadTransaction,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<(HostedRelease, bool), HostError> {
        let build = tx
            .get(BUILDS, &(scope.to_owned(), release, target))?
            .ok_or(HostError::NotFound)?
            .value;
        Ok((build.info, build.published))
    }

    fn build(&self, scope: &str, release: ReleaseId, target: Target) -> Result<Build, HostError> {
        Ok(self
            .store
            .read(|tx| tx.get(BUILDS, &(scope.to_owned(), release, target)))?
            .ok_or(HostError::NotFound)?
            .value)
    }

    /// Recheck all retained objects outside the exclusive metadata transaction.
    /// Staging verified the full ZIP and fixed its immutable ordered chunk list.
    pub fn prepare(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<Publication, HostError> {
        let build = self.build(scope, release, target)?;
        let blobs = self.store.blobs();
        blobs.verify(build.info.manifest)?;
        blobs.verify(build.info.registry)?;
        if let Some(pin) = build.bedrock {
            blobs.verify(pin.index)?;
        }
        for digest in build.downloads() {
            let archive = self
                .store
                .read(|tx| tx.get(ARCHIVES, &digest))?
                .ok_or(BlobError::Corrupt)?
                .value;
            for chunk in archive.chunks {
                blobs.verify(chunk)?;
            }
        }
        Ok(Publication {
            scope: scope.to_owned(),
            info: build.info,
        })
    }

    /// Publish from a trusted local worker. Management operations use
    /// [Self::prepare] and [Publication::commit] in their own audit transaction.
    pub fn publish(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<HostedRelease, HostError> {
        let publication = self.prepare(scope, release, target)?;
        Ok(self.store.write(|tx| publication.commit(tx))?)
    }

    /// Get one published stack, with the same absence result for all other scopes.
    pub fn get(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<HostedRelease, HostError> {
        let (info, published) = self
            .store
            .read(|tx| Ok(Self::inspect(tx, scope, release, target)))??;
        published.then_some(info).ok_or(HostError::NotFound)
    }

    /// Resolve only a published release in the authorized scope. The build
    /// record supplies both private blob addresses. Neither comes from a client.
    pub fn item_registry(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<ItemRegistry, HostError> {
        let (manifest, registry) = self.registry(scope, release, target)?;
        Ok(manifest.item_registry(&registry)?)
    }

    /// Load world-scoped block assignments only from a published, verified build.
    pub fn block_registry(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<BlockRegistry, HostError> {
        let (manifest, registry) = self.registry(scope, release, target)?;
        Ok(manifest.block_registry(&registry)?)
    }

    /// Resolve fonts and HUDs only from a published, verified build in this scope.
    pub fn hud_registry(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<HudRegistry, HostError> {
        let (manifest, registry) = self.registry(scope, release, target)?;
        Ok(manifest.hud_registry(&registry)?)
    }

    fn registry(
        &self,
        scope: &str,
        release: ReleaseId,
        target: Target,
    ) -> Result<(PackManifest, Vec<u8>), HostError> {
        let info = self.get(scope, release, target)?;
        let blobs = self.store.blobs().clone().with_verify_on_read(true);
        let manifest: PackManifest = serde_json::from_slice(&blobs.get(info.manifest)?)?;
        if manifest.target.target != target
            || manifest.registry.blake3 != info.registry
            || manifest.packs().ne(info.packs)
        {
            return Err(BlobError::Corrupt.into());
        }
        Ok((manifest, blobs.get(info.registry)?))
    }

    /// List hosted stacks in stable staging order within the authenticated scope.
    pub fn list(&self, scope: &str) -> Result<Vec<HostedRelease>, HostError> {
        Ok(self.store.read(|tx| {
            let mut result = Vec::new();
            if let Some(index) = tx.get(INDEX, scope)? {
                for (id, target) in index.value {
                    let build = tx
                        .get(BUILDS, &(scope.to_owned(), id, target))?
                        .ok_or(BlobError::Corrupt)?
                        .value;
                    if build.published {
                        result.push(build.info);
                    }
                }
            }
            Ok(result)
        })?)
    }

    /// Only complete, published ZIP digests can resolve. A manifest, registry,
    /// unrelated blob, individual chunk or unpublished ZIP never grants access.
    pub fn open(&self, digest: BlobId) -> Result<Option<PackReader>, HostError> {
        let record = self.store.read(|tx| tx.get(ARCHIVES, &digest))?;
        Ok(record.filter(|row| row.value.public).map(|row| PackReader {
            archive: row.value,
            blobs: self.store.blobs().clone().with_max_bytes(CHUNK_SIZE as u64),
        }))
    }
}

/// A verified immutable pin ready for a short transactional publication.
pub struct Publication {
    scope: String,
    info: HostedRelease,
}

impl Publication {
    /// Publish the complete stack atomically. Propagate any error to abort the
    /// transaction together with the caller's receipt, audit and outbox writes.
    pub fn commit(&self, tx: &mut WriteTx) -> atoll_store::Result<HostedRelease> {
        let key = (self.scope.clone(), self.info.release, self.info.target);
        let mut row = tx.get(BUILDS, &key)?.ok_or(BlobError::Corrupt)?;
        if row.value.info != self.info {
            return Err(ApiError::from(HostError::Conflict).into());
        }
        if !row.value.published {
            for id in row.value.downloads() {
                let mut zip = tx.get(ARCHIVES, &id)?.ok_or(BlobError::Corrupt)?;
                if !zip.value.public {
                    zip.value.public = true;
                    tx.put(ARCHIVES, &id, &zip.value, Some(zip.version))?;
                }
            }
            row.value.published = true;
            tx.put(BUILDS, &key, &row.value, Some(row.version))?;
        }
        Ok(row.value.info)
    }
}

/// Include these staged and published roots alongside other domains and
/// in-flight builds when coordinating collection with the store owner.
pub fn retained_blobs(tx: &impl ReadTransaction) -> atoll_store::Result<HashSet<BlobId>> {
    let mut roots = HashSet::new();
    tx.visit(crate::parts::PART_FILES, |_, row| {
        roots.extend(row.value.into_values());
        Ok(())
    })?;
    if let Some(scopes) = tx.get(SCOPES, &())? {
        for scope in scopes.value {
            let index = tx.get(INDEX, &scope)?.ok_or(BlobError::Corrupt)?;
            for (id, target) in index.value {
                let build = tx
                    .get(BUILDS, &(scope.clone(), id, target))?
                    .ok_or(BlobError::Corrupt)?
                    .value;
                roots.extend([build.info.manifest, build.info.registry]);
                if let Some(pin) = build.bedrock {
                    roots.insert(pin.index);
                }
                for digest in build.downloads() {
                    let zip = tx.get(ARCHIVES, &digest)?.ok_or(BlobError::Corrupt)?;
                    roots.extend(zip.value.chunks);
                }
            }
        }
    }
    Ok(roots)
}

/// A snapshot of one immutable public ZIP's chunk map.
pub struct PackReader {
    archive: Archive,
    blobs: BlobStore,
}

impl PackReader {
    /// Length of the complete ZIP, without HTTP framing.
    pub fn len(&self) -> u64 {
        self.archive.size
    }

    /// Whether there are any bytes to serve.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read at most `count` bytes, stopping at a chunk boundary or EOF.
    /// Integrity checks cover the entire underlying chunk, including for ranges.
    pub fn read_chunk(&self, offset: u64, count: usize) -> Result<Vec<u8>, HostError> {
        if offset >= self.len() || count == 0 {
            return Ok(Vec::new());
        }
        let index = (offset / CHUNK_SIZE as u64) as usize;
        let start = (offset % CHUNK_SIZE as u64) as usize;
        let id = self.archive.chunks.get(index).ok_or(BlobError::Corrupt)?;
        let mut bytes = self.blobs.get(*id)?;
        let remaining = self.len() - (offset - start as u64);
        if bytes.len() as u64 != remaining.min(CHUNK_SIZE as u64) {
            return Err(BlobError::Corrupt.into());
        }
        bytes.truncate(start.saturating_add(count));
        bytes.drain(..start);
        Ok(bytes)
    }
}
