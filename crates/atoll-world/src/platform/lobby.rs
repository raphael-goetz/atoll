//! A lobby can only read saved light. Derive a private delivery from the
//! reviewed terrain without editing its branch, release or source objects.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, LazyLock, Mutex, PoisonError},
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

// Immutable inputs make the result independent of the store and network.
// Only lighting replacements live here. Every delivery must recheck the
// authorized source graph, even on a hit. Serialize misses to bound RAM.
#[derive(Default)]
struct Cache {
    by_source: HashMap<BlobId, Bake>,
    bytes: usize,
}

impl Cache {
    fn put(&mut self, source: BlobId, result: Bake) {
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
        && cache
            .by_source
            .get(&parent)
            .is_none_or(|bake| bake.revision != parent)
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
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bake) = cache.by_source.get(&source) {
            return Ok(bake.clone());
        }
        let objects = self.arena_tree(source)?;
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
            bake_tile(here, &terrain, &objects, &mut changes, &mut replacements)?;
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
        let bake = Bake {
            revision,
            changes: Arc::new(changes),
        };
        cache.put(source, bake.clone());
        Ok(bake)
    }

    pub(crate) fn lobby_revision(&self, source: BlobId) -> Result<BlobId> {
        Ok(self.bake_lobby(source)?.revision)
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

    pub(crate) fn stage_lobby_copy(&self, source: BlobId, revision: BlobId) -> Result<()> {
        let bake = self.bake_lobby(source)?;
        if bake.revision != revision {
            return Err(WorldError::Conflict);
        }
        for bytes in bake.changes.objects.values() {
            self.store.blobs().put(bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cuboid, Manifest, Platform, RegionIndex};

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
        assert_eq!(maps.lobby_revision(reviewed)?, reviewed);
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
        let delivery = maps.lobby_revision(source)?;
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
