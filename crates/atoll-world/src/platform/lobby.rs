//! A lobby can only read saved light. Derive a private delivery from the
//! reviewed terrain without editing its branch, release or source objects.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
};

use atoll_store::{BlobId, Storage};
use atoll_types::play::LitMap;

use super::{DIMENSION, daylight};
use crate::{
    ARENA_MAP_BYTES, MapStore, Result, WorldError,
    blocks::Light,
    chunk::{Chunk, ChunkData, ChunkKind},
    invalid, region,
};

type Objects = HashMap<BlobId, Vec<u8>>;
type Position = [i32; 2];

#[derive(Default)]
struct Changes {
    objects: Objects,
    bytes: usize,
}

impl Changes {
    fn add(&mut self, bytes: Vec<u8>) -> Result<BlobId> {
        self.bytes += bytes.len();
        if self.bytes > ARENA_MAP_BYTES {
            return Err(invalid(
                "map",
                "the lit lobby exceeds the 8 MiB delivery limit",
            ));
        }
        let id = BlobId::digest(&bytes);
        self.objects.insert(id, bytes);
        Ok(id)
    }
}

#[derive(Clone)]
struct Bake {
    revision: BlobId,
    changes: Arc<Changes>,
}

type Proof = std::result::Result<BlobId, &'static str>;

// Immutable inputs make the result independent of the store and network.
// Every delivery must recheck the authorized source graph, even on a hit.
#[derive(Default)]
struct Cache {
    // Keep selection proofs even when a batch of lobbies needs more than
    // the payload budget. The node can request the actual bytes later.
    proofs: HashMap<BlobId, Proof>,
    by_source: HashMap<BlobId, Bake>,
    pending: HashMap<BlobId, Weak<Mutex<Option<Bake>>>>,
    bytes: usize,
}

impl Cache {
    fn remember(&mut self, source: BlobId, proof: Proof) {
        if self.proofs.len() >= 4096 {
            self.proofs.clear();
        }
        self.proofs.insert(source, proof);
    }

    fn proof(&self, source: BlobId) -> Option<Result<BlobId>> {
        self.proofs
            .get(&source)
            .copied()
            .or_else(|| self.by_source.get(&source).map(|bake| Ok(bake.revision)))
            .map(|proof| proof.map_err(|reason| invalid("map", reason)))
    }

    fn get_or_bake(
        cache: &Mutex<Self>,
        source: BlobId,
        compute: impl FnOnce() -> Result<Bake>,
    ) -> Result<Bake> {
        let pending = {
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(bake) = cache.by_source.get(&source) {
                return Ok(bake.clone());
            }
            // Never wait or bake under the shared lock. Keep a completed
            // bake alive for its waiters even if another source evicts it.
            cache.pending.retain(|_, entry| entry.strong_count() > 0);
            let entry = cache.pending.entry(source).or_default();
            let pending = entry.upgrade().unwrap_or_default();
            *entry = Arc::downgrade(&pending);
            pending
        };
        let mut result = pending.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bake) = result.as_ref() {
            return Ok(bake.clone());
        }
        if let Some(Err(error)) = cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .proof(source)
        {
            return Err(error);
        }
        let bake = compute()?;
        cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(source, bake.clone());
        *result = Some(bake.clone());
        Ok(bake)
    }

    fn put(&mut self, source: BlobId, result: Bake) {
        self.remember(source, Ok(result.revision));
        if let Some(previous) = self.by_source.remove(&source) {
            self.bytes -= previous.changes.bytes;
        }
        if self.by_source.len() >= 256 || self.bytes + result.changes.bytes > 2 * ARENA_MAP_BYTES {
            self.by_source.clear();
            self.bytes = 0;
        }
        self.bytes += result.changes.bytes;
        self.by_source.insert(source, result);
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

/// A generated world is already lit. Editing its metadata or dependencies
/// leaves every region and its light intact.
pub(crate) fn remember_lit(revision: BlobId, same_terrain_as: Option<BlobId>) {
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(parent) = same_terrain_as
        && !matches!(cache.proof(parent), Some(Ok(id)) if id == parent)
    {
        return;
    }
    cache.put(
        revision,
        Bake {
            revision,
            changes: Arc::default(),
        },
    );
}

fn read(objects: &Objects, id: BlobId, [x, z]: Position) -> Result<ChunkData> {
    let path = format!("overworld[{x},{z}]");
    let frame = objects.get(&id).ok_or(WorldError::Conflict)?;
    let bytes = region::expand(&path, 0, frame)?;
    if bytes.starts_with(b"PCHK") {
        return Err(invalid(
            path,
            "lobby baking needs Java terrain in the native region",
        ));
    }
    let error = |source| WorldError::Nbt {
        path: path.clone(),
        source,
    };
    let chunk = Chunk::decode(bytes, x, z, crate::DATA_VERSION, ChunkKind::Terrain)
        .into_data()
        .map_err(error)?;
    if !chunk.terrain_complete().map_err(error)? {
        return Err(invalid(
            path,
            "finish generating the lobby terrain before publication",
        ));
    }
    Ok(chunk)
}

// Only the inner tile is written. One neighbouring chunk contains every
// possible source of incoming light, including across negative coordinates.
const SIDE: i32 = 6;

fn tile([x, z]: Position) -> Position {
    [x.div_euclid(SIDE), z.div_euclid(SIDE)]
}

fn bake_tile(
    here: Position,
    terrain: &BTreeMap<Position, BlobId>,
    objects: &Objects,
    changes: &mut Changes,
    replacements: &mut BTreeMap<Position, BlobId>,
) -> Result<()> {
    let [x, z] = here.map(|v| v * SIDE);
    let mut kinds = vec![Light::default()];
    let mut chunks = BTreeMap::new();
    for (&pos, &id) in terrain {
        let [cx, cz] = pos;
        if (x - 1..=x + SIDE).contains(&cx) && (z - 1..=z + SIDE).contains(&cz) {
            let data = read(objects, id, pos)?;
            let sections = data
                .light_sections(&mut kinds)
                .map_err(|source| WorldError::Nbt {
                    path: format!("overworld[{cx},{cz}]"),
                    source,
                })?;
            chunks.insert(pos, sections);
        }
    }
    let light = daylight::bake(&chunks, |&id| kinds[usize::from(id)]);
    for (&pos, &id) in terrain {
        if tile(pos) == here {
            let chunk = read(objects, id, pos)?;
            let baked = light.get(&pos).ok_or(WorldError::Conflict)?;
            let nbt = chunk.relit(baked).map_err(|source| WorldError::Nbt {
                path: format!("overworld[{},{}]", pos[0], pos[1]),
                source,
            })?;
            if let Some(nbt) = nbt {
                replacements.insert(pos, changes.add(region::native_frame(&nbt)?)?);
            }
        }
    }
    Ok(())
}

impl MapStore {
    fn bake_lobby(&self, source: BlobId) -> Result<Bake> {
        Cache::get_or_bake(&CACHE, source, || {
            let objects = self.arena_tree(source)?;
            // Only a verified immutable input can prove a variant unsuitable
            // in a later writer. Never remember storage or I/O failures.
            self.compute_lobby(source, &objects).inspect_err(|error| {
                let reason = match error {
                    WorldError::Invalid { reason, .. } => *reason,
                    WorldError::Nbt { .. } => "the saved terrain cannot be lit for a lobby",
                    _ => return,
                };
                CACHE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remember(source, Err(reason));
            })
        })
    }

    fn compute_lobby(&self, source: BlobId, objects: &Objects) -> Result<Bake> {
        let mut manifest = self.manifest(source)?;
        let mut terrain = BTreeMap::new();
        let mut bounds = LitMap::default();
        for &id in manifest.regions.values() {
            let index = self.index(id)?;
            if index.kind != ChunkKind::Terrain || index.dimension != DIMENSION {
                continue;
            }
            for (&slot, object) in &index.slots {
                let pos = bounds
                    .include(index.region, usize::from(slot))
                    .map_err(|_| {
                        invalid("map", "lobby lighting requires at most 24 by 24 chunks")
                    })?;
                terrain.insert(pos, object.blob);
            }
        }
        let mut changes = Changes::default();
        let mut replacements = BTreeMap::new();
        for here in terrain.keys().copied().map(tile).collect::<BTreeSet<_>>() {
            bake_tile(here, &terrain, objects, &mut changes, &mut replacements)?;
        }
        let revision = if replacements.is_empty() {
            source
        } else {
            for id in manifest.regions.values_mut() {
                let mut index = self.index(*id)?;
                if index.kind != ChunkKind::Terrain || index.dimension != DIMENSION {
                    continue;
                }
                let mut changed = false;
                for (&slot, object) in &mut index.slots {
                    let [rx, rz] = index.region;
                    let pos = [
                        rx * 32 + i32::from(slot % 32),
                        rz * 32 + i32::from(slot / 32),
                    ];
                    if let Some(&replacement) = replacements.get(&pos) {
                        object.blob = replacement;
                        changed = true;
                    }
                }
                if changed {
                    *id = changes.add(serde_json::to_vec(&index)?)?;
                }
            }
            manifest.parents = vec![source];
            let id = changes.add(serde_json::to_vec(&manifest)?)?;
            // Count all retained files too before accepting the new pin.
            self.arena_graph(id, false, Some(&changes.objects))?;
            id
        };
        Ok(Bake {
            revision,
            changes: Arc::new(changes),
        })
    }

    pub(crate) fn lobby_revision(&self, source: BlobId, cached_only: bool) -> Result<BlobId> {
        let proof = CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .proof(source);
        match proof {
            Some(result) => result,
            None if cached_only => Err(WorldError::LightingRequired),
            None => Ok(self.bake_lobby(source)?.revision),
        }
    }

    /// Rebuild a missed cache entry from the same authorized source. A new
    /// version of the baker cannot silently change an existing generation.
    pub(crate) fn lobby_tree(&self, source: BlobId, revision: BlobId) -> Result<Objects> {
        let bake = self.bake_lobby(source)?;
        if bake.revision != revision {
            return Err(WorldError::Conflict);
        }
        self.arena_graph(revision, false, Some(&bake.changes.objects))
    }

    pub(crate) fn with_lobby_copy(
        &self,
        source: BlobId,
        revision: BlobId,
        restore: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let bake = self.bake_lobby(source)?;
        if bake.revision != revision {
            return Err(WorldError::Conflict);
        }
        let blobs = self.store.blobs();
        let changes = &bake.changes.objects;
        // The lifetime already pins the source. Protect every replacement
        // from the first put through the adapter's last spawn load.
        blobs.with_held(changes.keys().copied(), || {
            for bytes in changes.values() {
                blobs.put(bytes)?;
            }
            restore()
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cuboid, Manifest, Platform, RegionIndex};

    #[test]
    fn a_bake_only_blocks_other_readers_of_the_same_source() {
        use std::{
            sync::mpsc,
            thread,
            time::{Duration, Instant},
        };

        let cold = BlobId::digest(b"cold");
        let warm = BlobId::digest(b"warm");
        let baked = |revision| Bake {
            revision,
            changes: Arc::default(),
        };
        let cache = &Mutex::new(Cache::default());
        cache.lock().unwrap().put(warm, baked(warm));
        let (started, wait) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let timeout = Duration::from_secs(30);
        thread::scope(|scope| {
            let first = scope.spawn(move || {
                Cache::get_or_bake(cache, cold, || {
                    started.send(()).unwrap();
                    blocked.recv_timeout(timeout).unwrap();
                    Ok(baked(cold))
                })
                .unwrap()
            });
            wait.recv_timeout(timeout).unwrap();
            let hit = Cache::get_or_bake(cache, warm, || panic!("rebaked a hit")).unwrap();
            assert_eq!(hit.revision, warm);
            assert!(cache.lock().unwrap().proof(cold).is_none());
            let second = scope
                .spawn(|| Cache::get_or_bake(cache, cold, || panic!("duplicate bake")).unwrap());
            let start = Instant::now();
            while cache.lock().unwrap().pending[&cold].strong_count() < 2 {
                assert!(
                    start.elapsed() < timeout,
                    "second reader did not join the bake"
                );
                thread::yield_now();
            }
            release.send(()).unwrap();
            let first = first.join().unwrap();
            let second = second.join().unwrap();
            assert!(Arc::ptr_eq(&first.changes, &second.changes));
        });
    }

    #[test]
    fn selection_proofs_outlive_evicted_delivery_payloads() {
        let mut cache = Cache::default();
        let rejected = BlobId::digest(b"unfinished");
        cache.remember(rejected, Err("unfinished terrain"));
        let source = |i: u32| BlobId::digest(&i.to_be_bytes());
        for i in 0..=256 {
            cache.put(
                source(i),
                Bake {
                    revision: source(i + 1),
                    changes: Arc::default(),
                },
            );
        }
        assert!(!cache.by_source.contains_key(&source(0)));
        assert_eq!(cache.proof(source(0)).unwrap().unwrap(), source(1));
        assert!(matches!(
            cache.proof(rejected),
            Some(Err(WorldError::Invalid { .. }))
        ));
    }

    #[test]
    fn lobby_light_respects_the_imported_generation_target() -> Result<()> {
        use crate::platform::{int, named, string};

        let decode = |bytes| {
            Chunk::decode(bytes, 0, 0, crate::DATA_VERSION, ChunkKind::Terrain)
                .into_data()
                .unwrap()
        };
        for target in ["features", "spawn", "full"] {
            let mut bytes = b"\x0a\0\0".to_vec();
            int(&mut bytes, "DataVersion", crate::DATA_VERSION);
            int(&mut bytes, "xPos", 0);
            int(&mut bytes, "zPos", 0);
            int(&mut bytes, "yPos", daylight::BOTTOM);
            string(&mut bytes, "status", "noise_biomes");
            named(&mut bytes, 10, "retrogen");
            string(&mut bytes, "target_status", target);
            bytes.extend([0, 0]);
            // Intake qualifies bare status names. Saving in Build then wraps
            // the same Java document in a native frame.
            let imported = decode(bytes).import_nbt(crate::chunk::UPLOAD_TAGS).unwrap();
            assert!(decode(imported.clone()).spawn_terrain_finished().unwrap());
            let frame = region::native_frame(&imported)?;
            let id = BlobId::digest(&frame);
            let result = read(&Objects::from([(id, frame)]), id, [0, 0]);
            if target != "full" {
                assert!(matches!(result, Err(WorldError::Invalid { .. })));
                continue;
            }
            let chunk = result?;
            assert_eq!(chunk.nbt, imported);
            let lit = decode(chunk.relit(&daylight::ChunkLight::open()).unwrap().unwrap());
            assert_eq!(lit.status.as_deref(), Some("minecraft:noise_biomes"));
            assert!(lit.terrain_complete().unwrap());
        }
        Ok(())
    }

    // One uncompressed Anvil sector with a torch, a sideways log and a chest.
    fn populated_retrogen_region() -> Vec<u8> {
        use crate::platform::{int, named, parse_state, section, string, text};

        let mut bytes = b"\x0a\0\0".to_vec();
        int(&mut bytes, "DataVersion", crate::DATA_VERSION);
        int(&mut bytes, "xPos", 0);
        int(&mut bytes, "zPos", 0);
        string(&mut bytes, "status", "noise_biomes");
        named(&mut bytes, 10, "retrogen");
        string(&mut bytes, "target_status", "full");
        bytes.push(0);
        named(&mut bytes, 9, "block_entities");
        bytes.extend([10, 0, 0, 0, 1]);
        string(&mut bytes, "id", "minecraft:chest");
        int(&mut bytes, "x", 4);
        int(&mut bytes, "y", 64);
        int(&mut bytes, "z", 0);
        string(&mut bytes, "unknown", "keep this");
        bytes.push(0);
        named(&mut bytes, 9, "sections");
        bytes.extend([10, 0, 0, 0, 1]);
        let states = [
            "minecraft:air",
            "minecraft:torch",
            "minecraft:oak_log[axis=x]",
            "minecraft:chest[facing=west,type=single,waterlogged=false]",
        ]
        .map(|state| parse_state(state).unwrap());
        let mut blocks = [0; 4096];
        blocks[0] = 1;
        blocks[2] = 2;
        blocks[4] = 3;
        section(
            &mut bytes,
            4,
            &blocks,
            &states,
            &daylight::ChunkLight::default(),
        );
        assert_eq!(bytes.pop(), Some(0));
        for key in ["biomes", "noise_biomes"] {
            named(&mut bytes, 10, key);
            named(&mut bytes, 9, "palette");
            bytes.extend([8, 0, 0, 0, 1]);
            text(&mut bytes, "minecraft:forest");
            bytes.push(0);
        }
        bytes.extend([0, 0]);

        assert!(bytes.len() + 5 <= 4096);
        let mut region = vec![0; 8192];
        region[..4].copy_from_slice(&[0, 0, 2, 1]);
        region.extend((bytes.len() as u32 + 1).to_be_bytes());
        region.push(3);
        region.extend(bytes);
        region.resize(12288, 0);
        region
    }

    #[test]
    fn populated_retrogen_survives_import_build_lighting_and_restore() -> Result<()> {
        use std::fs;

        let root = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(root.path().join("store"))?);
        let upload = root.path().join("upload");
        fs::create_dir_all(upload.join("region"))?;
        fs::write(
            upload.join("level.dat"),
            crate::platform::level([0, 64, 0])?,
        )?;
        fs::write(upload.join("region/r.0.0.mca"), populated_retrogen_region())?;
        let imported = maps.stage_directory(&upload)?.id();
        let terrain = |revision| -> Result<ChunkData> {
            Ok(maps
                .chunk(revision, DIMENSION, ChunkKind::Terrain, 0, 0)?
                .into_data()
                .unwrap())
        };
        let before = terrain(imported)?;
        assert_eq!(before.status.as_deref(), Some("minecraft:noise_biomes"));
        assert!(before.terrain_complete().unwrap());
        assert_eq!(before.records().count(), 1);
        let blocks = before.sections[&4].blocks.as_ref().unwrap();
        assert_eq!(blocks.get(2, 0, 0).unwrap().properties["axis"], "x");
        // Build wraps the qualified Java document in a native frame.
        let build = root.path().join("build");
        maps.export(imported, &build)?;
        let reviewed = maps.stage_tree(&build, Some(imported), None, None)?.id();
        assert_eq!(terrain(reviewed)?, before);
        let delivery = maps.lobby_revision(reviewed, false)?;
        assert_ne!(delivery, reviewed);
        maps.with_lobby_copy(reviewed, delivery, || {
            let restored = root.path().join("restored");
            maps.export(delivery, &restored)?;
            let saved = maps.stage_tree(&restored, Some(delivery), None, None)?.id();
            let after = terrain(saved)?;
            assert_eq!(after.status, before.status);
            assert!(after.terrain_complete().unwrap());
            assert!(after.records().eq(before.records()));
            let lit = &after.sections[&4];
            assert_eq!(lit.blocks, before.sections[&4].blocks);
            assert_eq!(lit.biomes, before.sections[&4].biomes);
            assert_eq!(lit.noise_biomes, before.sections[&4].noise_biomes);
            // The first two nibbles hold the torch and its neighbouring air.
            assert_eq!(lit.block_light.as_ref().unwrap()[0], 0xde);
            assert_eq!(maps.lobby_revision(saved, false)?, saved);
            Ok(())
        })
    }

    #[test]
    fn sky_below_the_overworld_cannot_light_a_void_chunk() {
        use crate::platform::{int, light_arrays, named, string};
        use daylight::{BOTTOM, ChunkLight, TOP};

        let open = ChunkLight::open();
        let mut bytes = b"\x0a\0\0".to_vec();
        int(&mut bytes, "DataVersion", crate::DATA_VERSION);
        int(&mut bytes, "xPos", 0);
        int(&mut bytes, "zPos", 0);
        int(&mut bytes, "yPos", BOTTOM);
        string(&mut bytes, "Status", "minecraft:full");
        named(&mut bytes, 1, "isLightOn");
        bytes.push(1);
        named(&mut bytes, 9, "sections");
        bytes.extend([10, 0, 0, 0, 2]);
        named(&mut bytes, 1, "Y");
        bytes.push((BOTTOM - 1) as u8);
        // The only saved array is in padding that the server skips.
        light_arrays(&mut bytes, BOTTOM, &open);
        bytes.push(0);
        named(&mut bytes, 1, "Y");
        bytes.extend([TOP as u8, 0, 0]);

        let decode = |bytes| {
            Chunk::decode(bytes, 0, 0, crate::DATA_VERSION, ChunkKind::Terrain)
                .into_data()
                .unwrap()
        };
        let fixed = decode(bytes).relit(&open).unwrap().unwrap();
        let chunk = decode(fixed);
        assert_eq!(
            chunk.sections[&BOTTOM].sky_light.as_deref(),
            Some([0xffu8; 2048].as_slice())
        );
        assert!(chunk.relit(&open).unwrap().is_none());
    }

    #[test]
    fn a_stale_full_height_chunk_receives_light_from_the_next_tile() -> Result<()> {
        let root = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(root.path())?);
        let platform = Platform {
            blocks: vec![
                Cuboid {
                    min: [-1, 63, 0],
                    max: [15, 63, 15],
                    block: "minecraft:stone",
                },
                Cuboid {
                    min: [-1, 64, 4],
                    max: [-1, 64, 4],
                    block: "minecraft:torch",
                },
            ],
            metadata: Default::default(),
            spawn: [0, 64, 4],
        };
        let built = maps.stage_lobby(&platform)?;
        // A freshly imported revision has no generation cache entry. Its
        // effective levels still match exactly, so the digest stays the same.
        let mut imported = maps.manifest(built.id())?;
        imported.parents = vec![built.id()];
        let reviewed = maps.finish(imported)?.id();
        assert_eq!(maps.lobby_revision(reviewed, false)?, reviewed);
        let mut world = maps.manifest(reviewed)?;
        let path = "dimensions/minecraft/overworld/region/r.0.0.pump";
        let mut east = maps.index(world.regions[path])?;
        let chunk = maps
            .chunk(reviewed, DIMENSION, ChunkKind::Terrain, 0, 0)?
            .into_data()
            .unwrap();
        // Simulate a writer which flags a chunk as lit while omitting spill
        // from the negative X neighbour. This is also a region boundary.
        let stale = chunk.relit(&daylight::ChunkLight::open()).unwrap().unwrap();
        east.slots.get_mut(&0).unwrap().blob =
            maps.store.blobs().put(&region::native_frame(&stale)?)?;
        world.regions.insert(path.into(), maps.put(&east)?);
        let source = maps.finish(world)?.id();
        let delivery = maps.lobby_revision(source, false)?;
        assert_ne!(delivery, source);
        let tree = maps.lobby_tree(source, delivery)?;
        let lit: Manifest = serde_json::from_slice(&tree[&delivery])?;
        let index: RegionIndex = serde_json::from_slice(&tree[&lit.regions[path]])?;
        let fixed = read(&tree, index.slots[&0].blob, [0, 0])?;
        assert_eq!(fixed.sections[&4].block_light.as_ref().unwrap()[32], 0xcd);
        assert_eq!(fixed.sections[&3].sky_light, chunk.sections[&3].sky_light);
        assert!(maps.lobby_tree(source, reviewed).is_err());
        Ok(())
    }
}
