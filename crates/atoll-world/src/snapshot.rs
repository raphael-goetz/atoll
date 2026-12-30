//! Revisions form a graph of immutable, canonical (ordered JSON) objects.
//! Only branches, leases and retention roots live in mutable tables.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use atoll_store::{BlobId, BlobStore, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{ContentId, OperationId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    MapMetadata, MapStore, RegionIndex, Result, Skipped, WorldError, catalog,
    chunk::{self, Chunk, ChunkError, ChunkKind},
    invalid, region,
};

/// Pinned Java world data version for new worlds.
pub const DATA_VERSION: i32 = 5141;
/// Pinned Java game version for new worlds.
pub const GAME_VERSION: &str = "26.4.1";

/// Initial terrain policy, materialized by the engine on first writable open.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Generator {
    /// Air at all heights.
    Void,
    /// The standard flat plains preset.
    Flat,
}

/// Exact binary dependencies. None explicitly selects the vanilla baseline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dependencies {
    /// Compiled pack object.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub pack: Option<BlobId>,
    /// Immutable content registry object.
    #[schemars(with = "Option<String>", regex(pattern = "^[0-9a-f]{64}$"))]
    pub registry: Option<BlobId>,
    /// Exact capabilities the target runtime must advertise.
    pub capabilities: BTreeSet<String>,
}

// Traverse the compiled registry's complete asset inventory, including
// textures and item models that aren't directly named by a placement.
#[derive(Deserialize)]
struct Registry {
    schema_version: u32,
    content: Inventory,
}

#[derive(Deserialize)]
struct Inventory {
    assets: BTreeMap<String, BlobId>,
}

/// The BLAKE3 ID of this object is the immutable revision ID. File paths are
/// relative to a single world root. Region values point to [RegionIndex]es.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Storage schema, independent of the Java and gameplay versions.
    pub version: u32,
    /// Direct ancestors, retained transitively.
    pub parents: Vec<BlobId>,
    /// Exact game name if recorded, otherwise an explicit data-version label.
    pub game_version: String,
    /// Java format version from level.dat.
    pub data_version: i32,
    /// Initial generator for a newly authored world.
    pub generator: Option<Generator>,
    /// Namespaced dimension identifiers to original relative directory names.
    pub dimensions: BTreeMap<String, String>,
    /// Terrain, entity and POI indexes by relative file name.
    pub regions: BTreeMap<String, BlobId>,
    /// Original level and auxiliary world data, separate from player files.
    pub files: BTreeMap<String, BlobId>,
    /// The versioned [MapMetadata] object.
    pub metadata: BlobId,
    /// Runtime and content pins.
    pub dependencies: Dependencies,
}

impl Manifest {
    fn check_metadata(&self, metadata: &MapMetadata) -> Result<()> {
        metadata.validate()?;
        if metadata.dimensions.keys().ne(self.dimensions.keys()) {
            return Err(invalid(
                "metadata.dimensions",
                "dimensions differ from world",
            ));
        }
        Ok(())
    }
}

/// Verified object graph, valid until the next collection in this store.
/// Values can only be obtained from the staging and verification APIs.
#[derive(Clone, Debug)]
pub struct Prepared {
    id: BlobId,
    epoch: OperationId,
    blobs: BlobStore,
    skipped: Vec<Skipped>,
}

// A successful collection invalidates every unpublished proof, including
// proofs built concurrently with the mark phase. Also binds proofs to one DB.
pub(crate) const EPOCH: Table<(), OperationId> = Table::new("world.collection_epoch", 1);

impl Prepared {
    /// Immutable manifest address.
    pub fn id(&self) -> BlobId {
        self.id
    }

    /// Content that an import left out, such as system files in a ZIP.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    pub(crate) fn with_skipped(mut self, skipped: Vec<Skipped>) -> Self {
        self.skipped.extend(skipped);
        self
    }

    /// Check the publication fence inside the caller's write transaction.
    pub fn check(&self, tx: &impl ReadTransaction) -> Result<()> {
        if tx.get(EPOCH, &())?.map(|row| row.value) != Some(self.epoch) {
            return Err(WorldError::Conflict);
        }
        self.blobs.verify(self.id)?;
        Ok(())
    }
}

/// Every object of a world, away from the store that staged it.
#[derive(Clone, Debug)]
pub struct PortableWorld {
    id: BlobId,
    objects: Vec<Vec<u8>>,
}

impl PortableWorld {
    /// Immutable manifest address.
    pub fn id(&self) -> BlobId {
        self.id
    }
}

/// Additional GC roots. Branches and pending upload pins are automatic.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    /// A named backup or checkpoint.
    Checkpoint,
    /// Candidate still under review.
    Review,
    /// Immutable release kept for deployment or rollback.
    Release,
    /// Runtime instance still consuming a revision.
    Instance,
}

type Pins = BTreeMap<Retention, BTreeMap<String, BlobId>>;
const PINS: Table<(), Pins> = Table::new("world.retained", 1);

/// Resolved target inventory, produced by the release validator for the selected
/// registry and runtime. A model must match both its revision and represented item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Advertised Java game name.
    pub game_version: String,
    /// Advertised world data version.
    pub data_version: i32,
    /// Pack, registry and available capabilities.
    pub dependencies: Dependencies,
    /// Resolved asset ID to (asset revision, represented item ID).
    #[schemars(with = "BTreeMap<ContentId, (String, ContentId)>")]
    pub placements: BTreeMap<ContentId, (BlobId, ContentId)>,
    /// Terrain that must be present in addition to spawn chunks.
    pub required: BTreeSet<(String, i32, i32)>,
}

impl MapStore {
    pub(crate) fn put(&self, value: &impl Serialize) -> Result<BlobId> {
        Ok(self.store.blobs().put(&serde_json::to_vec(value)?)?)
    }

    fn load<T: DeserializeOwned>(&self, id: BlobId, path: &str) -> Result<T> {
        let bytes = self
            .store
            .blobs()
            .get(id)
            .map_err(|source| WorldError::Object {
                path: path.into(),
                source,
            })?;
        serde_json::from_slice(&bytes).map_err(|_| invalid(path, "invalid stored document"))
    }

    /// Load the manifest by its immutable address.
    pub fn manifest(&self, id: BlobId) -> Result<Manifest> {
        let manifest: Manifest = self.load(id, "manifest")?;
        if manifest.version != 1 {
            return Err(invalid("manifest.version", "unsupported manifest"));
        }
        Ok(manifest)
    }

    /// Resolve the exact metadata document in a revision.
    pub fn metadata(&self, revision: BlobId) -> Result<MapMetadata> {
        self.load(self.manifest(revision)?.metadata, "metadata")
    }

    /// Read one region index by digest, without touching any chunk payloads.
    pub fn index(&self, id: BlobId) -> Result<RegionIndex> {
        self.load(id, "region index")
    }

    /// Stage a new generator manifest without constructing or starting an engine.
    pub fn stage_new(&self, generator: Generator) -> Result<Prepared> {
        self.finish(Manifest {
            version: 1,
            parents: vec![],
            game_version: GAME_VERSION.into(),
            data_version: DATA_VERSION,
            generator: Some(generator),
            dimensions: BTreeMap::from([(
                "minecraft:overworld".into(),
                "dimensions/minecraft/overworld".into(),
            )]),
            regions: BTreeMap::new(),
            files: BTreeMap::new(),
            metadata: self.put(&MapMetadata::default())?,
            dependencies: Dependencies::default(),
        })
    }

    /// Replace only the authored document. All terrain indexes keep their IDs.
    pub fn stage_metadata(&self, parent: BlobId, metadata: &MapMetadata) -> Result<Prepared> {
        let mut next = self.manifest(parent)?;
        metadata.validate()?;
        next.parents = vec![parent];
        next.metadata = self.put(metadata)?;
        let world = self.finish(next)?;
        crate::platform::lobby::remember_lit(world.id(), Some(parent));
        Ok(world)
    }

    /// Stage a child with updated pack, registry and runtime requirements.
    pub fn stage_dependencies(
        &self,
        parent: BlobId,
        dependencies: Dependencies,
    ) -> Result<Prepared> {
        let mut next = self.manifest(parent)?;
        next.parents = vec![parent];
        next.dependencies = dependencies;
        let world = self.finish(next)?;
        crate::platform::lobby::remember_lit(world.id(), Some(parent));
        Ok(world)
    }

    pub(crate) fn finish(&self, manifest: Manifest) -> Result<Prepared> {
        self.verify(self.put(&manifest)?)
    }

    pub(crate) fn epoch(&self) -> Result<OperationId> {
        if let Some(row) = self.store.read(|tx| tx.get(EPOCH, &()))? {
            return Ok(row.value);
        }
        Ok(self.store.write(|tx| {
            if let Some(row) = tx.get(EPOCH, &())? {
                return Ok(row.value);
            }
            let id = OperationId::generate();
            tx.put(EPOCH, &(), &id, Some(0))?;
            Ok(id)
        })?)
    }

    /// Read a world that this store staged, to keep it in another store later.
    /// For small worlds: every object is held in memory.
    pub fn portable(&self, world: &Prepared) -> Result<PortableWorld> {
        let mut objects = Vec::new();
        for id in self.upload_objects(world.id())? {
            objects.push(self.store.blobs().get(id)?);
        }
        Ok(PortableWorld {
            id: world.id(),
            objects,
        })
    }

    /// Store a world that was staged elsewhere, inside the write transaction
    /// that names it.
    pub fn keep(&self, tx: &mut WriteTx, world: &PortableWorld) -> Result<Prepared> {
        let epoch = match tx.get(EPOCH, &())? {
            Some(row) => row.value,
            None => {
                let id = OperationId::generate();
                tx.put(EPOCH, &(), &id, Some(0))?;
                id
            }
        };
        for bytes in &world.objects {
            self.store.blobs().put(bytes)?;
        }
        self.verify_objects(world.id)?;
        Ok(self.prepared(world.id, epoch))
    }

    /// Recheck the manifest, all indexes, file and chunk digests, gameplay
    /// references and pinned dependencies outside the exclusive transaction.
    pub fn verify(&self, revision: BlobId) -> Result<Prepared> {
        let epoch = self.epoch()?;
        self.verify_objects(revision)?;
        Ok(self.prepared(revision, epoch))
    }

    pub(crate) fn verify_objects(&self, revision: BlobId) -> Result<()> {
        self.verify_remaining(revision, HashSet::new())
    }

    pub(crate) fn verify_remaining(
        &self,
        revision: BlobId,
        checked: HashSet<BlobId>,
    ) -> Result<()> {
        self.traverse(vec![revision], self.verifier(checked))
    }

    /// A published world and its pinned assets, without editor history.
    pub(crate) fn verify_snapshot(&self, revision: BlobId, manifest: &Manifest) -> Result<()> {
        let mut verify = self.verifier(HashSet::new());
        verify(revision, "manifest")?;
        self.visit(manifest, &mut HashSet::new(), verify)
    }

    fn verifier(
        &self,
        mut checked: HashSet<BlobId>,
    ) -> impl FnMut(BlobId, &str) -> Result<()> + '_ {
        move |id, path| {
            if checked.insert(id) {
                self.store
                    .blobs()
                    .verify(id)
                    .map_err(|source| WorldError::Object {
                        path: path.into(),
                        source,
                    })?;
            }
            Ok(())
        }
    }

    // Called after checking every object, either in one pass or across the
    // private batches of a pinned upload. Publication still checks the epoch.
    pub(crate) fn prepared(&self, revision: BlobId, epoch: OperationId) -> Prepared {
        Prepared {
            id: revision,
            epoch,
            blobs: self.store.blobs().clone(),
            skipped: Vec::new(),
        }
    }

    pub(crate) fn upload_objects(&self, revision: BlobId) -> Result<Vec<BlobId>> {
        let mut objects = HashSet::new();
        self.traverse(vec![revision], |id, _| {
            objects.insert(id);
            Ok(())
        })?;
        Ok(objects.into_iter().collect())
    }

    /// Bytes in one deployable snapshot, including its manifest, metadata,
    /// compressed payloads and pinned assets. Count shared objects only once
    /// and exclude history, which a private restore does not materialize.
    pub fn release_size(&self, revision: BlobId) -> Result<u64> {
        let manifest = self.manifest(revision)?;
        let mut counted = HashSet::new();
        let mut size = 0u64;
        let mut count = |id, path: &str| {
            if counted.insert(id) {
                let bytes = self
                    .store
                    .blobs()
                    .get(id)
                    .map_err(|source| WorldError::Object {
                        path: path.into(),
                        source,
                    })?;
                size = size
                    .checked_add(bytes.len() as u64)
                    .ok_or_else(|| invalid("size", "release size exceeds the supported range"))?;
            }
            Ok(())
        };
        count(revision, "manifest")?;
        self.visit(&manifest, &mut HashSet::new(), &mut count)?;
        Ok(size)
    }

    // History is a DAG. Visit each manifest and expand each shared index once,
    // even for a long series of metadata-only edits.
    fn traverse(
        &self,
        mut pending: Vec<BlobId>,
        mut object: impl FnMut(BlobId, &str) -> Result<()>,
    ) -> Result<()> {
        let mut visited = HashSet::new();
        let mut indexes = HashSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            object(id, "manifest")?;
            let m = self.manifest(id)?;
            self.visit(&m, &mut indexes, &mut object)?;
            pending.extend(m.parents);
        }
        Ok(())
    }

    fn visit(
        &self,
        m: &Manifest,
        indexes: &mut HashSet<BlobId>,
        mut object: impl FnMut(BlobId, &str) -> Result<()>,
    ) -> Result<()> {
        chunk::check_version(m.data_version).map_err(|source| WorldError::Nbt {
            path: "level.dat".into(),
            source,
        })?;
        if m.game_version.is_empty()
            || (m.generator.is_none() && !m.files.contains_key("level.dat"))
        {
            return Err(invalid("level.dat", "missing world metadata"));
        }
        let metadata: MapMetadata = self.load(m.metadata, "metadata")?;
        m.check_metadata(&metadata)?;
        object(m.metadata, "metadata")?;
        for (path, &id) in &m.files {
            object(id, path)?;
        }
        for (path, &id) in &m.regions {
            if !indexes.insert(id) {
                continue;
            }
            object(id, path)?;
            let index = self.index(id)?;
            crate::tree::check_index(m, path, &index)?;
            for (slot, entry) in index.slots {
                object(entry.blob, &format!("{path}[{slot}]"))?;
            }
        }
        if let Some(pack) = m.dependencies.pack {
            object(pack, "dependencies.pack")?;
        }
        if let Some(registry) = m.dependencies.registry {
            object(registry, "dependencies.registry")?;
            for (name, id) in self.registry_assets(registry)? {
                object(id, &format!("dependencies.registry/assets/{name}"))?;
            }
        }
        for (name, p) in metadata.placements {
            object(p.revision, &format!("placements/{name}/revision"))?;
        }
        Ok(())
    }

    pub(crate) fn registry_assets(&self, id: BlobId) -> Result<BTreeMap<String, BlobId>> {
        let registry: Registry = self.load(id, "dependencies.registry")?;
        if registry.schema_version != 1 {
            return Err(invalid(
                "dependencies.registry",
                "unsupported registry schema",
            ));
        }
        Ok(registry.content.assets)
    }

    /// Resolve a single chunk, preserving the distinction between absent data,
    /// stored air, unreadable content and unsupported formats.
    pub fn chunk(
        &self,
        revision: BlobId,
        dimension: &str,
        kind: ChunkKind,
        x: i32,
        z: i32,
    ) -> Result<Chunk> {
        self.lookup(&self.manifest(revision)?, dimension, kind, x, z)
    }

    pub(crate) fn lookup(
        &self,
        m: &Manifest,
        dimension: &str,
        kind: ChunkKind,
        x: i32,
        z: i32,
    ) -> Result<Chunk> {
        let prefix = m
            .dimensions
            .get(dimension)
            .ok_or_else(|| invalid("dimension", "unknown dimension"))?;
        let dir = match kind {
            ChunkKind::Terrain => "region",
            ChunkKind::Entities => "entities",
            ChunkKind::Poi => "poi",
        };
        let stem = format!("{dir}/r.{}.{}", x.div_euclid(32), z.div_euclid(32));
        let stem = if prefix.is_empty() {
            stem
        } else {
            format!("{prefix}/{stem}")
        };
        let Some(id) = m
            .regions
            .get(&format!("{stem}.mca"))
            .or_else(|| m.regions.get(&format!("{stem}.pump")))
        else {
            return Ok(Chunk::Absent);
        };
        let index = self.index(*id)?;
        Ok(self.indexed_chunk(m, &index, &stem, x, z))
    }

    // Comparison already has the index. Decode through the same bounded
    // path without loading the complete slot table again for each change.
    pub(crate) fn indexed_chunk(
        &self,
        m: &Manifest,
        index: &RegionIndex,
        stem: &str,
        x: i32,
        z: i32,
    ) -> Chunk {
        let slot = (x.rem_euclid(32) + 32 * z.rem_euclid(32)) as u16;
        let Some(entry) = index.slots.get(&slot) else {
            return Chunk::Absent;
        };
        let corrupt = || {
            Chunk::Corrupt(ChunkError::Invalid {
                path: format!("{stem}[{slot}]"),
                reason: "unreadable chunk object",
            })
        };
        let Ok(payload) = self.store.blobs().get(entry.blob) else {
            return corrupt();
        };
        let Ok(bytes) = region::expand(stem, entry.compression, &payload) else {
            return corrupt();
        };
        if index.native && bytes.starts_with(b"PCHK") {
            return Chunk::Unsupported(ChunkError::Native);
        }
        Chunk::decode(bytes, x, z, m.data_version, index.kind)
    }

    // Both callers also verify the full graph. The release checker decodes
    // required terrain first to report world coordinates for damaged payloads.
    pub(crate) fn check_inventory<'a>(
        &self,
        id: BlobId,
        target: &Target,
        draft: Option<&'a MapMetadata>,
    ) -> Result<(Manifest, Cow<'a, MapMetadata>)> {
        let m = self.manifest(id)?;
        if m.game_version != target.game_version {
            return Err(invalid("game_version", "incompatible game version"));
        }
        if m.data_version != target.data_version {
            return Err(invalid("data_version", "incompatible data version"));
        }
        if m.dependencies.pack != target.dependencies.pack {
            return Err(invalid("dependencies.pack", "pack mismatch"));
        }
        if m.dependencies.registry != target.dependencies.registry {
            return Err(invalid(
                "dependencies.registry",
                "content registry mismatch",
            ));
        }
        if let Some(cap) = m
            .dependencies
            .capabilities
            .difference(&target.dependencies.capabilities)
            .next()
        {
            return Err(invalid(
                format!("dependencies.capabilities/{cap}"),
                "missing runtime capability",
            ));
        }
        let metadata = if let Some(draft) = draft {
            Cow::Borrowed(draft)
        } else {
            Cow::Owned(self.load(m.metadata, "metadata")?)
        };
        m.check_metadata(&metadata)?;
        for (name, placement) in &metadata.placements {
            self.store
                .blobs()
                .verify(placement.revision)
                .map_err(|source| WorldError::Object {
                    path: format!("placements/{name}/revision"),
                    source,
                })?;
        }
        if !metadata.placements.is_empty() {
            let registry = m
                .dependencies
                .registry
                .ok_or_else(|| invalid("dependencies.registry", "placements require a registry"))?;
            let bytes = self
                .store
                .blobs()
                .get(registry)
                .map_err(|source| WorldError::Object {
                    path: "dependencies.registry".into(),
                    source,
                })?;
            metadata.resolve_placements(&bytes)?;
            for (name, p) in &metadata.placements {
                if target.placements.get(&p.asset) != Some(&(p.revision, p.item)) {
                    return Err(invalid(
                        format!("placements/{name}"),
                        "unresolved placement",
                    ));
                }
            }
        }
        Ok((m, metadata))
    }

    /// Refuse to release a map with a placed model that a match cannot show.
    /// Only a release asks this. A map that is published already starts
    /// without such a model, and its server names it in the log.
    pub(crate) fn check_pieces(&self, manifest: &Manifest, metadata: &MapMetadata) -> Result<()> {
        if metadata.placements.is_empty() {
            return Ok(());
        }
        let registry = manifest
            .dependencies
            .registry
            .ok_or_else(|| invalid("dependencies.registry", "placements require a registry"))?;
        let models = atoll_pack::compiler::release_furniture(&self.store.blobs().get(registry)?);
        let mut ids = BTreeSet::new();
        for (name, p) in &metadata.placements {
            let refused = |reason| invalid(format!("placements/{name}"), reason);
            if !ids.insert(crate::placement_id(name)) {
                return Err(refused("another placed model has the same identity"));
            }
            let models = models
                .as_ref()
                .map_err(|_| refused("the pinned pack has no readable furniture"))?;
            let model = models.get(&p.asset).ok_or_else(|| {
                refused("it is no furniture of the pinned pack, and a match shows only furniture")
            })?;
            if p.position.dimension != "minecraft:overworld" {
                return Err(refused("a match shows furniture only in the overworld"));
            }
            if model.shape.item.is_none() {
                return Err(refused(
                    "the pinned pack is too old for furniture in a match. Build the pack again and select it for this map",
                ));
            }
            if p.pose(model).is_none() {
                return Err(refused(
                    "it is tilted, off its place or not the model and item of the pinned pack. Place it again in Build",
                ));
            }
        }
        Ok(())
    }

    /// Validate release inputs against the actual target inventory. Unknown or
    /// unsupported required terrain fails closed, even on generator-backed maps.
    pub fn validate_target(&self, id: BlobId, target: &Target) -> Result<()> {
        self.verify_objects(id)?;
        let (m, metadata) = self.check_inventory(id, target, None)?;
        self.check_pieces(&m, &metadata)?;
        let spawns = metadata.spawns.values().map(|spawn| {
            let [x, _, z] = spawn.position.xyz;
            (
                spawn.position.dimension.clone(),
                (x.floor() as i32).div_euclid(16),
                (z.floor() as i32).div_euclid(16),
            )
        });
        for (dim, x, z) in target.required.iter().cloned().chain(spawns) {
            self.lookup(&m, &dim, ChunkKind::Terrain, x, z)?
                .into_data()
                .map_err(|source| WorldError::Nbt {
                    path: format!("{dim}/region[{x},{z}]"),
                    source,
                })?;
        }
        Ok(())
    }

    /// Atomically create, replace, or release a named retention root. Consumers
    /// should stage this alongside their release or instance state change.
    pub fn retain(
        &self,
        tx: &mut WriteTx,
        kind: Retention,
        key: &str,
        revision: Option<&Prepared>,
    ) -> Result<()> {
        if key.is_empty() {
            return Err(invalid("retention", "empty retention key"));
        }
        let mut pins = tx.get(PINS, &())?.map(|r| r.value).unwrap_or_default();
        let entries = pins.entry(kind).or_default();
        if let Some(proof) = revision {
            proof.check(tx)?;
            entries.insert(key.to_owned(), proof.id());
        } else {
            entries.remove(key);
        }
        tx.put(PINS, &(), &pins, None)?;
        Ok(())
    }

    /// Revisions that a branch, an upload, a release, a retention entry or a
    /// running instance names. Earlier states of a map are not among them.
    pub fn named_revisions(&self, tx: &impl ReadTransaction) -> Result<HashSet<BlobId>> {
        let mut named: HashSet<_> = catalog::roots(self, tx, &mut HashSet::new())?
            .into_iter()
            .collect();
        named.extend(crate::allocation::roots(tx)?);
        if let Some(pins) = tx.get(PINS, &())? {
            named.extend(pins.value.into_values().flat_map(BTreeMap::into_values));
        }
        Ok(named)
    }

    /// Mark every world object, including history, for a coordinated store GC.
    /// Fails closed if a retained manifest or index cannot be traversed.
    fn mark(&self, tx: &impl ReadTransaction, live: &mut HashSet<BlobId>) -> Result<()> {
        let mut pending = catalog::roots(self, tx, live)?;
        pending.extend(crate::allocation::roots(tx)?);
        if let Some(pins) = tx.get(PINS, &())? {
            pending.extend(pins.value.into_values().flat_map(BTreeMap::into_values));
        }
        self.traverse(pending, |id, _| {
            live.insert(id);
            Ok(())
        })
    }

    /// Sweep the **shared** blob pool under the single writer barrier. The
    /// owner must supply all non-map roots and in-flight work in `other_roots`
    /// and choose a grace period covering non-map publication. Never sweep the
    /// shared pool separately, as that would bypass the publication fence.
    pub fn collect(
        &self,
        grace: Duration,
        other_roots: impl FnOnce(&WriteTx, &mut HashSet<BlobId>) -> atoll_store::Result<()>,
    ) -> Result<usize> {
        let swept = self.store.write(|tx| {
            let mut live = HashSet::new();
            other_roots(tx, &mut live)?;
            self.mark(tx, &mut live)?;
            tx.put(EPOCH, &(), &OperationId::generate(), None)?;
            // Commit the fence even when a filesystem failure interrupts sweep.
            Ok(self.store.blobs().gc(&live, grace))
        })?;
        Ok(swept?)
    }
}
