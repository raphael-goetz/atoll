//! A work plan contains spatial addresses and frozen inputs. Each replayable
//! batch stages only small cache records. Large products live in the blob pool.
mod photographs;
use photographs::{Extent, Photographs};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
    time::{Duration, Instant},
};

use atoll_store::{BlobId, BlobStore, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_world::{Manifest, MapStore, Placement, chunk::ChunkKind};
use serde::{Deserialize, Serialize};

use crate::{
    ChangedChunk, Coverage, Diagnostic, Error, RENDERER_VERSION, RenderConfig, RenderReport,
    Result, TileId, TileRef, VanillaSource, mesh, resources::Resources, surface, wire,
};

const MAX_TILES: usize = 32_768;
const MAX_CHUNKS: usize = 100_000;
const MAX_PLAN: u64 = 24 << 20;
const MAX_MESSAGES: usize = 2048;
const BATCH: usize = 32;
const CACHE: Table<BlobId, Built> = Table::new("mapgen.cache", 1);
const OBSERVED: Table<BlobId, Observed> = Table::new("mapgen.observed", 1);
const PAGE: usize = 256;

#[derive(Serialize, Deserialize)]
struct Observed {
    lookup: BlobId,
    files: Vec<(String, Option<BlobId>)>,
}

// Reuse the expanded pack across steps. This is only an optimization. A
// replacement worker can reconstruct everything from the private checkpoint.
static RESOURCES: Mutex<Option<(BlobId, Resources)>> = Mutex::new(None);

pub(super) fn digest(value: &impl Serialize) -> Result<BlobId> {
    Ok(BlobId::digest(&serde_json::to_vec(&(
        RENDERER_VERSION,
        atoll_world::GAME_VERSION,
        value,
    ))?))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Built {
    pub reference: TileRef,
    pub core: BlobId,
    pub samples: BlobId,
    pub messages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<Extent>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stamp {
    blob: BlobId,
    codec: u8,
    native: bool,
}

type Inventory = BTreeMap<ChangedChunk, Stamp>;

pub(super) fn inventory(maps: &MapStore, manifest: &Manifest) -> Result<Inventory> {
    let mut chunks = BTreeMap::new();
    for &id in manifest.regions.values() {
        let region = maps.index(id)?;
        if region.kind != ChunkKind::Terrain {
            continue;
        }
        if region.dimension.len() > 256 {
            return Err(Error::Budget);
        }
        let [rx, rz] = region.region;
        for (slot, entry) in region.slots {
            // Reserve enough integer headroom for the neighbor apron and
            // conversion from chunk to absolute block coordinates.
            let coord = |region: i32, index: u16| {
                region
                    .checked_mul(32)
                    .and_then(|r| r.checked_add(i32::from(index)))
                    .filter(|c| c.unsigned_abs() < (1 << 26))
                    .ok_or(Error::Budget)
            };
            let pos = ChangedChunk {
                dimension: region.dimension.clone(),
                x: coord(rx, slot % 32)?,
                z: coord(rz, slot / 32)?,
            };
            chunks.insert(
                pos,
                Stamp {
                    blob: entry.blob,
                    codec: entry.compression,
                    native: region.native,
                },
            );
            if chunks.len() > MAX_CHUNKS {
                return Err(Error::Budget);
            }
        }
    }
    Ok(chunks)
}

pub(super) fn anchor(p: &Placement) -> TileId {
    let [x, _, z] = p.position.xyz;
    TileId {
        level: 0,
        dimension: p.position.dimension.clone(),
        x: (x / 32.).floor() as i32,
        z: (z / 32.).floor() as i32,
    }
}

#[derive(Serialize, Deserialize)]
struct Plan {
    revision: BlobId,
    config: BlobId,
    client: Option<BlobId>,
    tasks: Vec<TileId>,
    chunks: Vec<(ChangedChunk, Stamp)>,
    changed: Vec<ChangedChunk>,
}

impl Plan {
    fn new(
        store: &Store,
        revision: BlobId,
        config: &RenderConfig,
        manifest: &Manifest,
    ) -> Result<Self> {
        let maps = MapStore::new(store.clone());
        let client = config
            .vanilla
            .load(store)?
            .map(|bytes| store.blobs().put(&bytes))
            .transpose()?;
        let chunks = inventory(&maps, manifest)?;
        let mut previous = if let Some(&parent) = manifest.parents.first() {
            inventory(&maps, &maps.manifest(parent)?)?
        } else {
            Inventory::new()
        };
        let mut changed = Vec::new();
        let mut detail = BTreeSet::new();
        for (pos, stamp) in &chunks {
            if previous.remove(pos).as_ref() != Some(stamp) {
                changed.push(pos.clone());
            }
            detail.insert(TileId {
                level: 0,
                dimension: pos.dimension.clone(),
                x: pos.x.div_euclid(2),
                z: pos.z.div_euclid(2),
            });
        }
        changed.extend(previous.into_keys());
        changed.sort_unstable();
        for p in maps.metadata(revision)?.placements.values() {
            if p.position
                .xyz
                .into_iter()
                .any(|n| !n.is_finite() || n.abs() > 1_000_000_000.)
            {
                return Err(Error::Budget);
            }
            detail.insert(anchor(p));
        }
        let mut tasks = BTreeSet::new();
        for mut tile in detail {
            for _ in 0..=config.levels {
                if !tasks.insert(tile.clone()) {
                    break;
                }
                if tasks.len() > MAX_TILES {
                    return Err(Error::Budget);
                }
                tile = tile.parent();
            }
        }
        Ok(Self {
            revision,
            config: digest(config)?,
            client,
            tasks: tasks.into_iter().collect(),
            chunks: chunks.into_iter().collect(),
            changed,
        })
    }

    fn stamp(&self, dimension: &str, x: i32, z: i32) -> Option<Stamp> {
        let i = self
            .chunks
            .binary_search_by(|(p, _)| (p.dimension.as_str(), p.x, p.z).cmp(&(dimension, x, z)))
            .ok()?;
        Some(self.chunks[i].1)
    }
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    plan: BlobId,
    done: usize,
    pages: Vec<BlobId>,
    thumbnail_parts: Vec<BlobId>,
    #[serde(default)]
    pictures: Photographs,
}

// Immutable pages make progress replayable without retaining a permanent
// database row per (job, tile). The collector can discard abandoned cursors.
impl Cursor {
    fn append(&mut self, blobs: &BlobStore, completed: &[(BlobId, Built)]) -> Result<()> {
        let mut page: Vec<BlobId> = if self.done.is_multiple_of(PAGE) {
            Vec::new()
        } else {
            let last = self.pages.pop().ok_or(Error::Format)?;
            serde_json::from_slice(&blobs.get(last)?)?
        };
        page.extend(completed.iter().map(|(key, _)| *key));
        for entries in page.chunks(PAGE) {
            self.pages.push(blobs.put(&serde_json::to_vec(entries)?)?);
        }
        self.done += completed.len();
        Ok(())
    }

    fn keys(&self, blobs: &BlobStore) -> Result<Vec<BlobId>> {
        let mut keys = Vec::with_capacity(self.done);
        for &id in &self.pages {
            keys.extend(serde_json::from_slice::<Vec<BlobId>>(&blobs.get(id)?)?);
        }
        if keys.len() != self.done {
            return Err(Error::Format);
        }
        Ok(keys)
    }
}

pub(super) fn budget(config: &RenderConfig, manifest: &Manifest) -> Result<()> {
    if !(3..=16).contains(&config.levels) || !(6..=wire::MAX_QUADS).contains(&config.max_quads) {
        return Err(Error::Budget);
    }
    // Reserve fixed pools before expanding any archive. Geometry includes Vec
    // growth, the encoded copy, atlas storage and the per-tile sample scratch.
    let assets = !matches!(config.vanilla, VanillaSource::Disabled)
        || manifest.dependencies.pack.is_some()
        || manifest.dependencies.registry.is_some();
    let fixed = if assets { 416 } else { 224 };
    if config.memory_bytes < (fixed << 20) + config.max_quads * 320 {
        return Err(Error::Budget);
    }
    Ok(())
}

fn read_pack(store: &Store, manifest: &Manifest, client: Option<BlobId>) -> Result<Resources> {
    let read = |id: Option<BlobId>, mib: u64| {
        id.map(|id| store.blobs().clone().with_max_bytes(mib << 20).get(id))
            .transpose()
    };
    let vanilla = read(client, 96)?;
    let pack = read(manifest.dependencies.pack, 96)?;
    let registry = read(manifest.dependencies.registry, 8)?;
    Resources::new(vanilla.as_deref(), pack.as_deref(), registry.as_deref())
}

fn cached(store: &Store, lookup: BlobId) -> Result<Option<Built>> {
    let Some(row) = store.read(|tx| tx.get(CACHE, &lookup))? else {
        return Ok(None);
    };
    let b = row.value;
    let valid = store.blobs().verify(b.reference.blob).is_ok()
        && (b.samples == b.reference.blob || store.blobs().verify(b.samples).is_ok());
    Ok(valid.then_some(b))
}

struct Batch<'a> {
    store: &'a Store,
    config: &'a RenderConfig,
    plan: &'a Plan,
    manifest: &'a Manifest,
}

impl Batch<'_> {
    fn detail(
        &self,
        tile: &TileId,
        resources: &mut Resources,
        placements: BTreeMap<String, Placement>,
        binding: BlobId,
        observed: &mut Vec<(BlobId, Observed)>,
    ) -> Result<(BlobId, Built)> {
        let mut own = Vec::new();
        let mut apron = Vec::new();
        for dz in -1..=2 {
            for dx in -1..=2 {
                let x = (0..2).contains(&dx);
                let z = (0..2).contains(&dz);
                let stamp = self
                    .plan
                    .stamp(&tile.dimension, 2 * tile.x + dx, 2 * tile.z + dz);
                if x && z {
                    own.push(stamp);
                } else {
                    apron.push(stamp);
                }
            }
        }
        let inputs = digest(&(
            tile,
            self.config.max_quads,
            self.manifest.data_version,
            &own,
            &placements,
        ))?;
        // Broad lookup avoids decompression when every candidate is unchanged.
        // On a miss, the immutable *public* key uses only sampled dependencies.
        // A missing object can be restored at the same address. Avoid
        // reusing a previous corrupt marker after such a repair, or showing
        // stale geometry when the source has been lost.
        let unreadable: Vec<_> = own
            .iter()
            .chain(&apron)
            .flatten()
            .filter(|s| self.store.blobs().verify(s.blob).is_err())
            .map(|s| s.blob)
            .collect();
        let candidate = digest(&(
            inputs,
            apron,
            unreadable,
            self.plan.client.is_some(),
            (!placements.is_empty()).then_some(self.manifest.dependencies.registry),
        ))?;
        let lookup = digest(&(candidate, binding))?;
        if let Some(hit) = cached(self.store, lookup)? {
            return Ok((lookup, hit));
        }
        // A newly compiled pack usually changes very few sprites. Check
        // positive *and negative* file dependencies before decoding terrain.
        if let Some(old) = self.store.read(|tx| tx.get(OBSERVED, &candidate))?
            && resources.unchanged(&old.value.files)
            && let Some(hit) = cached(self.store, old.value.lookup)?
        {
            return Ok((old.value.lookup, hit));
        }
        let product = mesh::build(
            &MapStore::new(self.store.clone()),
            self.plan.revision,
            tile,
            resources,
            placements,
            self.config.max_quads,
        )?;
        if let Some(files) = resources.dependencies() {
            observed.push((candidate, Observed { lookup, files }));
        }
        let blobs = self.store.blobs();
        let data = product.detail.encode()?;
        let blob = blobs.put(&data)?;
        let mut columns = Vec::with_capacity(32 * 32 * 10);
        let mut coverage = Coverage::default();
        for sample in product.columns {
            coverage.count(sample);
            sample.encode(&mut columns);
        }
        let samples = blobs.put(&columns)?;
        let key = digest(&(inputs, product.dependencies, product.border, blob, samples))?;
        let built = Built {
            reference: TileRef {
                tile: tile.clone(),
                key,
                blob,
                coverage,
                bytes: data.len() as u64,
            },
            core: key,
            samples,
            messages: product.messages.into_iter().collect(),
            extent: self.plan.client.and_then(|_| Extent::of(&product.detail)),
        };
        Ok((lookup, built))
    }

    fn surface(&self, tile: &TileId, keys: &[BlobId]) -> Result<(BlobId, Built)> {
        let inputs = self
            .store
            .read(|tx| {
                let mut list = Vec::new();
                for (dx, dz, child) in surface::children(tile) {
                    let Ok(index) = self.plan.tasks.binary_search(&child) else {
                        continue;
                    };
                    let Some(key) = keys.get(index) else {
                        return Ok(None);
                    };
                    let Some(record) = tx.get(CACHE, key)? else {
                        return Ok(None);
                    };
                    list.push((dx, dz, record.value));
                }
                Ok(Some(list))
            })?
            .ok_or(Error::Format)?;
        let stamps: Vec<_> = inputs.iter().map(|(x, z, b)| (x, z, b.core)).collect();
        let lookup = digest(&(tile, stamps))?;
        if let Some(hit) = cached(self.store, lookup)? {
            return Ok((lookup, hit));
        }
        Ok((lookup, surface::build(self.store.blobs(), tile, &inputs)?))
    }

    fn resources<'a>(
        &self,
        pool: &'a mut Option<(BlobId, Resources)>,
        binding: BlobId,
    ) -> Result<&'a mut Resources> {
        if pool.as_ref().map(|(id, _)| *id) != Some(binding) {
            *pool = None;
            *pool = Some((
                binding,
                read_pack(self.store, self.manifest, self.plan.client)?,
            ));
        }
        Ok(&mut pool.as_mut().ok_or(Error::Format)?.1)
    }

    fn run(&self, cursor: &mut Cursor, pool: &mut Option<(BlobId, Resources)>) -> Result<()> {
        let start = Instant::now();
        let level = self.plan.tasks[cursor.done].level;
        let binding = digest(&(
            self.plan.client,
            self.manifest.dependencies.pack,
            self.manifest.dependencies.registry,
        ))?;
        let mut placements: BTreeMap<TileId, BTreeMap<String, Placement>> = BTreeMap::new();
        if level == 0 {
            self.resources(pool, binding)?;
            for (id, p) in MapStore::new(self.store.clone())
                .metadata(self.plan.revision)?
                .placements
            {
                let group = placements.entry(anchor(&p)).or_default();
                if group.len() >= 2048 {
                    return Err(Error::Budget);
                }
                group.insert(id, p);
            }
        } else {
            *pool = None;
        }
        let mut completed = Vec::new();
        let mut observed = Vec::new();
        let keys = if level > 0 {
            cursor.keys(self.store.blobs())?
        } else {
            Vec::new()
        };
        for tile in self.plan.tasks[cursor.done..].iter().take(BATCH) {
            if tile.level != level {
                break;
            }
            let result = if level == 0 {
                let resources = &mut pool.as_mut().ok_or(Error::Format)?.1;
                self.detail(
                    tile,
                    resources,
                    placements.remove(tile).unwrap_or_default(),
                    binding,
                    &mut observed,
                )?
            } else {
                self.surface(tile, &keys)?
            };
            completed.push(result);
            if start.elapsed() >= Duration::from_secs(1) {
                break;
            }
        }
        self.store.write(|tx| {
            for (key, built) in &completed {
                tx.put(CACHE, key, built, None)?;
            }
            for (key, deps) in &observed {
                tx.put(OBSERVED, key, deps, None)?;
            }
            Ok(())
        })?;
        if level == 0
            && self.plan.client.is_some()
            && let Some(dim) = self.plan.picture_dimension()
        {
            for (_, tile) in &completed {
                cursor.pictures.include(tile, dim);
            }
        }
        if level > 0
            && self.plan.client.is_none()
            && let Some(part) =
                surface::project_batch(self.store.blobs(), &self.plan.tasks, &completed)?
        {
            cursor.thumbnail_parts.push(part);
        }
        cursor.append(self.store.blobs(), &completed)
    }

    fn finish(&self, cursor: &Cursor) -> Result<BlobId> {
        let mut diagnostics = Vec::new();
        if cursor.pictures.omitted {
            diagnostics.push(Diagnostic {
                tile: None,
                message: "Some textures did not fit in the 3D view. These blocks use their average color.".into(),
            });
        }
        if self.plan.client.is_none() {
            diagnostics.push(Diagnostic {
                tile: None,
                message: "Vanilla client disabled. Using the built-in flat-color palette for unbound vanilla blocks.".into(),
            });
        }
        let mut tiles = Vec::with_capacity(self.plan.tasks.len());
        let keys = cursor.keys(self.store.blobs())?;
        self.store.read(|tx| {
            for (tile, key) in self.plan.tasks.iter().zip(&keys) {
                let Some(cached) = tx.get(CACHE, key)? else {
                    break;
                };
                let built = cached.value;
                for message in built.messages {
                    if diagnostics.len() >= MAX_MESSAGES {
                        break;
                    }
                    diagnostics.push(Diagnostic {
                        tile: Some(tile.clone()),
                        message,
                    });
                }
                tiles.push(built.reference);
            }
            Ok(())
        })?;
        if tiles.len() != self.plan.tasks.len() {
            return Err(Error::Format);
        }
        if diagnostics.len() == MAX_MESSAGES {
            diagnostics.push(Diagnostic {
                tile: None,
                message: "Diagnostic limit reached".into(),
            });
        }
        let [thumbnail, isometric] = match cursor.pictures.images() {
            Some(images) => images,
            None => surface::thumbnails(self.store.blobs(), &cursor.thumbnail_parts)?,
        };
        let report = RenderReport {
            revision: self.plan.revision,
            renderer: RENDERER_VERSION,
            tiles,
            diagnostics,
            thumbnail,
            isometric: Some(isometric),
            atlas: cursor.pictures.atlas(),
            changed_chunks: self.plan.changed.clone(),
        };
        Ok(self.store.blobs().put(&serde_json::to_vec(&report)?)?)
    }
}

/// Perform one bounded batch on a blocking worker. Start with `None`, then
/// commit the returned digest as private staging before continuing. At 100
/// percent it names the final [RenderReport] JSON, ready for fenced publication.
/// Callers keep the source and staged objects live until commit or cancellation.
pub fn render_step(
    store: &Store,
    revision: BlobId,
    config: &RenderConfig,
    checkpoint: Option<BlobId>,
) -> Result<(BlobId, u8)> {
    let mut pool = RESOURCES
        .lock()
        .map_err(|_| Error::Resource("worker unavailable"))?;
    if config.memory_bytes < 1 << 20 {
        return Err(Error::Budget);
    }
    let manifest = MapStore::new(store.clone()).manifest(revision)?;
    budget(config, &manifest)?;
    let blobs = store.blobs().clone().with_max_bytes(MAX_PLAN);
    let Some(previous) = checkpoint else {
        *pool = None;
        let plan = Plan::new(store, revision, config, &manifest)?;
        let data = serde_json::to_vec(&plan)?;
        if data.len() as u64 > MAX_PLAN {
            return Err(Error::Budget);
        }
        let cursor = Cursor {
            plan: blobs.put(&data)?,
            done: 0,
            pages: Vec::new(),
            thumbnail_parts: Vec::new(),
            pictures: Photographs::default(),
        };
        return Ok((blobs.put(&serde_json::to_vec(&cursor)?)?, 1));
    };
    let mut cursor: Cursor = serde_json::from_slice(&blobs.get(previous)?)?;
    let plan: Plan = serde_json::from_slice(&blobs.get(cursor.plan)?)?;
    if plan.revision != revision || plan.config != digest(config)? || cursor.done > plan.tasks.len()
    {
        return Err(Error::Format);
    }
    let batch = Batch {
        store,
        config,
        plan: &plan,
        manifest: &manifest,
    };
    if cursor.done == plan.tasks.len() {
        if batch.photograph(&mut cursor, &mut pool)? {
            return Ok((blobs.put(&serde_json::to_vec(&cursor)?)?, 99));
        }
        *pool = None;
        return Ok((batch.finish(&cursor)?, 100));
    }
    batch.run(&mut cursor, &mut pool)?;
    let percent = 1 + (cursor.done * 98 / plan.tasks.len()) as u8;
    Ok((blobs.put(&serde_json::to_vec(&cursor)?)?, percent))
}

/// Render a local revision synchronously. Hosts should use [render_step] for
/// pressure, cancellation and authorization checks between batches.
pub fn render(store: &Store, revision: BlobId, config: &RenderConfig) -> Result<RenderReport> {
    let mut checkpoint = None;
    loop {
        let (id, progress) = render_step(store, revision, config, checkpoint)?;
        if progress == 100 {
            return Ok(serde_json::from_slice(&store.blobs().get(id)?)?);
        }
        checkpoint = Some(id);
    }
}
