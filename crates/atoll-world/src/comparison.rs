//! Review two authenticated revision pins without materializing either world.
//! Historical pins follow catalog ancestry. A blob digest alone grants no access.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Manifest, MapAction, MapId, MapStore, RegionIndex, Result, WorldError, blocks,
    chunk::{BlockState, Chunk, ChunkData, ChunkKind, Palette},
    invalid,
};

/// A branch and an immutable point on its history.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewTarget {
    /// Owning catalog record.
    pub map: MapId,
    /// Branch to resolve under current permissions.
    pub branch: String,
    /// Exact digest, even after the branch advances.
    #[schemars(with = "String")]
    pub revision: BlobId,
}

impl MapStore {
    /// Recheck live authority on the selected revision and its branch. Never
    /// follow user input to an arbitrary object in the shared blob store.
    pub fn authorize_target(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        target: &ReviewTarget,
    ) -> Result<()> {
        let map = target.map;
        let head = self.authorize_branch(tx, scope, map, &target.branch, actor, MapAction::Read)?;
        let mut pending = vec![head];
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if id == target.revision {
                return self.authorize_map(tx, scope, map, actor, MapAction::Read, id);
            }
            if seen.insert(id) {
                if seen.len() > 256 {
                    return Err(invalid("revision", "Select a more recent branch revision"));
                }
                pending.extend(self.manifest(id)?.parents);
            }
        }
        Err(WorldError::NotFound)
    }
}

/// Changed chunks on one page.
const LISTED: usize = 16;
/// Chunks that one page reads. The first save in Build stores every chunk of
/// an import again, and nearly all of those have no change to list.
const COMPARED: usize = 256;

/// A page starts at a region ordinal and local chunk slot in a pinned pair.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffCursor {
    /// Sorted region ordinal.
    region: usize,
    /// Local slot within the region.
    slot: u16,
}

/// A bounded comparison. By default compare the target to its first parent.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Compare {
    /// New revision.
    pub target: ReviewTarget,
    /// Optional older revision on any branch of this map.
    pub base: Option<ReviewTarget>,
    /// Continue with the same base and target.
    pub cursor: Option<DiffCursor>,
}

/// Occupancy and decoder status on one side of the diff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChunkStatus {
    /// No slot on disk.
    Absent,
    /// Valid saved chunk with no blocks or records.
    Empty,
    /// Populated decoded chunk.
    Present,
    /// Unreadable data.
    Corrupt,
    /// Requires a different decoder.
    Unsupported,
}

/// A single normalized change category in a chunk.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct BlockChanges {
    /// Count of changed blocks, including those outside the sample.
    pub count: u64,
    /// Stable navigation and overlay sample, at most 32 per kind per chunk.
    pub positions: Vec<[i32; 3]>,
}

impl BlockChanges {
    fn push(&mut self, pos: [i32; 3]) {
        self.count += 1;
        if self.positions.len() < 32 {
            self.positions.push(pos);
        }
    }
}

/// One decoded region slot. Unreadable sides never contribute invented changes.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ChunkDiff {
    /// Namespaced dimension.
    pub dimension: String,
    /// Chunk X,Z.
    pub chunk: [i32; 2],
    /// Terrain, entity or POI region.
    pub channel: ChunkKind,
    /// Coverage in the base.
    pub before: ChunkStatus,
    /// Coverage in the target.
    pub after: ChunkStatus,
    /// Air to block.
    pub added: BlockChanges,
    /// Block to air.
    pub removed: BlockChanges,
    /// Different block identity or properties.
    pub modified: BlockChanges,
    /// Changed entity or block-entity record multiset.
    pub entities: bool,
    /// Changed POI records, status or data version.
    pub metadata: bool,
}

/// Per-page chunk changes and revision-wide flags.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Comparison {
    /// None for a root revision without a parent.
    #[schemars(with = "Option<String>")]
    pub base: Option<BlobId>,
    /// Selected head or historical revision.
    #[schemars(with = "String")]
    pub target: BlobId,
    /// Map metadata, world files, generator, dimensions or runtime requirements changed.
    pub metadata: bool,
    /// Pack or registry pins changed.
    pub pack: bool,
    /// Only changed slots and decoder diagnostics.
    pub chunks: Vec<ChunkDiff>,
    /// Resume with this cursor when present.
    pub next: Option<DiffCursor>,
}

fn coverage(chunk: &Chunk) -> ChunkStatus {
    match chunk {
        Chunk::Absent => ChunkStatus::Absent,
        Chunk::Empty(_) => ChunkStatus::Empty,
        Chunk::Present(_) => ChunkStatus::Present,
        Chunk::Corrupt(_) => ChunkStatus::Corrupt,
        Chunk::Unsupported(_) => ChunkStatus::Unsupported,
    }
}

fn data(chunk: &Chunk) -> Option<&ChunkData> {
    match chunk {
        Chunk::Empty(d) | Chunk::Present(d) => Some(d),
        _ => None,
    }
}

fn records(data: Option<&ChunkData>) -> Vec<&[u8]> {
    let mut records: Vec<_> = data.into_iter().flat_map(ChunkData::records).collect();
    records.sort_unstable();
    records
}

fn block(palette: Option<&Palette<BlockState>>, x: u8, y: u8, z: u8) -> Option<&BlockState> {
    palette?.get(x, y, z).filter(|state| {
        !matches!(
            state.name.as_str(),
            "air" | "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    })
}

/// The engine writes every property of a block. A generated world and other
/// tools leave out those that have their default, which is no change.
fn complete(palette: &Palette<BlockState>) -> Palette<BlockState> {
    let mut palette = palette.clone();
    palette.entries.iter_mut().for_each(blocks::complete);
    palette
}

fn compare_chunk(
    index: &RegionIndex,
    chunk: [i32; 2],
    before: &Chunk,
    after: &Chunk,
) -> Result<Option<ChunkDiff>> {
    let mut diff = ChunkDiff {
        dimension: index.dimension.clone(),
        chunk,
        channel: index.kind,
        before: coverage(before),
        after: coverage(after),
        added: BlockChanges::default(),
        removed: BlockChanges::default(),
        modified: BlockChanges::default(),
        entities: false,
        metadata: false,
    };
    if [diff.before, diff.after]
        .iter()
        .any(|status| matches!(status, ChunkStatus::Corrupt | ChunkStatus::Unsupported))
    {
        return Ok(Some(diff));
    }
    let sides = [data(before), data(after)];
    if let [Some(a), Some(b)] = sides {
        diff.metadata = a.status != b.status || a.data_version != b.data_version;
    }
    // The engine stores the empty surroundings that somebody looked at, and
    // an empty list of entities for each chunk that it unloads.
    let nothing = |status| matches!(status, ChunkStatus::Absent | ChunkStatus::Empty);
    if nothing(diff.before) && nothing(diff.after) {
        return Ok(diff.metadata.then_some(diff));
    }
    if records(sides[0]) != records(sides[1]) {
        if index.kind == ChunkKind::Poi {
            diff.metadata = true;
        } else {
            diff.entities = true;
        }
    }
    let [cx, cz] = chunk;
    let origin = |coord: i32| {
        coord
            .checked_mul(16)
            .ok_or_else(|| invalid("chunk", "block coordinates out of range"))
    };
    let sections: BTreeSet<_> = sides
        .into_iter()
        .flatten()
        .flat_map(|d| d.sections.keys())
        .copied()
        .collect();
    for section in sections {
        let [a, b] = sides.map(|data| data?.sections.get(&section)?.blocks.as_ref());
        if a == b {
            continue;
        }
        let [a, b] = [a, b].map(|palette| palette.map(complete));
        let [ox, oy, oz] = [origin(cx)?, origin(section)?, origin(cz)?];
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let left = block(a.as_ref(), x, y, z);
                    let right = block(b.as_ref(), x, y, z);
                    if left == right {
                        continue;
                    }
                    let changes = match (left, right) {
                        (None, _) => &mut diff.added,
                        (_, None) => &mut diff.removed,
                        _ => &mut diff.modified,
                    };
                    changes.push([ox + i32::from(x), oy + i32::from(y), oz + i32::from(z)]);
                }
            }
        }
    }
    Ok((diff.before != diff.after
        || diff.entities
        || diff.metadata
        || diff.added.count + diff.removed.count + diff.modified.count > 0)
        .then_some(diff))
}

type RegionKey = (String, ChunkKind, [i32; 2]);

// Use the intake parser so both dimension layouts and both containers
// agree without loading any index outside this page.
fn regions(m: &Manifest) -> Result<BTreeMap<RegionKey, BlobId>> {
    let mut regions = BTreeMap::new();
    for (path, &id) in &m.regions {
        let index = crate::tree::parse_region(path, true)?;
        let key = (index.dimension, index.kind, index.region);
        if regions.insert(key, id).is_some() {
            return Err(invalid(path, "duplicate region in one dimension"));
        }
    }
    Ok(regions)
}

impl MapStore {
    /// Compare a bounded page on a blocking worker, checking both live ACLs.
    pub fn compare(&self, scope: &str, actor: &str, input: Compare) -> Result<Comparison> {
        let target = input.target.revision;
        let (base, new) = self.store.read(|tx| {
            self.authorize_target(tx, scope, actor, &input.target)?;
            let new = self.manifest(target)?;
            let base = if let Some(base) = &input.base {
                if base.map != input.target.map {
                    return Err(WorldError::NotFound.into());
                }
                self.authorize_target(tx, scope, actor, base)?;
                Some(base.revision)
            } else if let Some(&id) = new.parents.first() {
                self.authorize_map(tx, scope, input.target.map, actor, MapAction::Read, id)?;
                Some(id)
            } else {
                None
            };
            Ok((base, new))
        })?;
        let mut result = Comparison {
            base,
            target,
            metadata: false,
            pack: false,
            chunks: vec![],
            next: None,
        };
        let Some(id) = base else { return Ok(result) };
        let old = self.manifest(id)?;
        result.metadata = old.metadata != new.metadata
            || old.files != new.files
            || old.dimensions != new.dimensions
            || old.generator != new.generator
            || old.data_version != new.data_version
            || old.game_version != new.game_version
            || old.dependencies.capabilities != new.dependencies.capabilities;
        result.pack = old.dependencies.pack != new.dependencies.pack
            || old.dependencies.registry != new.dependencies.registry;
        let maps = [regions(&old)?, regions(&new)?];
        let keys: BTreeSet<_> = maps.iter().flat_map(BTreeMap::keys).collect();
        let start = input.cursor.unwrap_or_default();
        let mut decoded = 0;
        let mut indexed = 0;
        for (region, key) in keys.into_iter().enumerate().skip(start.region) {
            let ids = maps.each_ref().map(|m| m.get(key).copied());
            if ids[0] == ids[1] {
                continue;
            }
            if indexed == 64 {
                result.next = Some(DiffCursor { region, slot: 0 });
                break;
            }
            indexed += 1;
            let [a, b] = ids.map(|id| id.map(|id| self.index(id)).transpose());
            let pair = [a?, b?];
            let Some(index) = pair.iter().flatten().next() else {
                continue;
            };
            let slots: BTreeSet<_> = pair
                .iter()
                .flatten()
                .flat_map(|i| i.slots.keys())
                .copied()
                .collect();
            for slot in slots {
                if region == start.region && slot < start.slot {
                    continue;
                }
                let keys = pair.each_ref().map(|i| {
                    i.as_ref()?
                        .slots
                        .get(&slot)
                        .map(|s| (s.blob, s.compression))
                });
                if keys[0] == keys[1] {
                    continue;
                }
                if result.chunks.len() == LISTED || decoded == COMPARED {
                    result.next = Some(DiffCursor { region, slot });
                    return Ok(result);
                }
                decoded += 1;
                let [rx, rz] = index.region;
                let coordinate = |r: i32, local: u16| {
                    r.checked_mul(32)
                        .and_then(|v| v.checked_add(i32::from(local)))
                        .ok_or_else(|| invalid("region", "chunk coordinates out of range"))
                };
                let [x, z] = [coordinate(rx, slot % 32)?, coordinate(rz, slot / 32)?];
                let load = |i: usize, manifest: &Manifest| {
                    pair[i].as_ref().map_or(Chunk::Absent, |source| {
                        self.indexed_chunk(manifest, source, &source.dimension, x, z)
                    })
                };
                if let Some(diff) = compare_chunk(index, [x, z], &load(0, &old), &load(1, &new))? {
                    result.chunks.push(diff);
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DATA_VERSION, chunk::ChunkError};

    fn entities(records: &[u8]) -> Chunk {
        let mut bytes = b"\x0a\0\0\x09\0\x08Entities\x0a".to_vec();
        bytes.extend((records.len() as i32).to_be_bytes());
        for &value in records {
            bytes.extend([1, 0, 1, b'x', value, 0]);
        }
        bytes.push(0);
        Chunk::decode(bytes, 0, 0, DATA_VERSION, ChunkKind::Entities)
    }

    #[test]
    fn moving_the_overworld_to_a_dimension_directory_keeps_its_blocks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path())?);
        let (base, _) = crate::validation::arena(&maps);
        let mut moved = maps.manifest(base.id())?;
        moved.parents = vec![base.id()];
        let directory = "dimensions/minecraft/overworld";
        moved
            .dimensions
            .insert("minecraft:overworld".into(), directory.into());
        let region = "region/r.0.0.mca";
        let index = moved.regions.remove(region).unwrap();
        moved.regions.insert(format!("{directory}/{region}"), index);
        let compare = |name, manifest| -> Result<Comparison> {
            let head = maps.finish(manifest)?;
            let map = maps
                .store
                .write(|tx| Ok(maps.create(tx, "local", name, None, &head)?))?;
            maps.compare(
                "local",
                "reviewer",
                Compare {
                    target: ReviewTarget {
                        map: map.id,
                        branch: "main".into(),
                        revision: head.id(),
                    },
                    base: None,
                    cursor: None,
                },
            )
        };
        let result = compare("Arena", moved.clone())?;
        assert_eq!(result.base, Some(base.id()));
        assert!(result.chunks.is_empty(), "{:?}", result.chunks);
        assert!(result.next.is_none());

        // Changing the palette in a moved region modifies the filled section.
        let mut region = maps.index(index)?;
        let chunk = region.slots.get_mut(&0).unwrap();
        let mut bytes = maps.store.blobs().get(chunk.blob)?;
        let offset = bytes.windows(5).position(|part| part == b"stone").unwrap();
        bytes[offset..offset + 5].copy_from_slice(b"glass");
        chunk.blob = maps.store.blobs().put(&bytes)?;
        moved
            .regions
            .insert(format!("{directory}/region/r.0.0.mca"), maps.put(&region)?);
        let page = compare("Glass", moved)?;
        assert_eq!(page.chunks.len(), 1);
        let diff = &page.chunks[0];
        assert_eq!(
            (diff.modified.count, diff.added.count, diff.removed.count),
            (4096, 0, 0)
        );
        Ok(())
    }

    #[test]
    fn a_page_goes_past_chunks_that_were_only_stored_again() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path())?);
        let (base, _) = crate::validation::arena(&maps);
        let mut manifest = maps.manifest(base.id())?;
        let name = "region/r.0.0.mca";
        let mut region = maps.index(manifest.regions[name])?;
        let mut chunk = region.slots[&0].clone();
        assert_eq!(chunk.compression, 3, "the fixture is uncompressed");
        let bytes = maps.store.blobs().get(chunk.blob)?;
        // The same blocks in other bytes, and other blocks.
        let mut again = bytes.clone();
        again.splice(3..3, *b"\x03\0\x0bDataVersion\0\0\x14\x15");
        let mut glass = bytes.clone();
        let offset = glass.windows(5).position(|part| part == b"stone").unwrap();
        glass[offset..offset + 5].copy_from_slice(b"glass");
        let mut stage = |parent: BlobId, bytes: &[u8], changed: &[u16]| -> Result<_> {
            chunk.blob = maps.store.blobs().put(bytes)?;
            for slot in 0..300 {
                region.slots.insert(slot, chunk.clone());
            }
            chunk.blob = maps.store.blobs().put(&glass)?;
            for &slot in changed {
                region.slots.insert(slot, chunk.clone());
            }
            manifest.parents = vec![parent];
            manifest.regions.insert(name.into(), maps.put(&region)?);
            maps.finish(manifest.clone())
        };
        let first = stage(base.id(), &bytes, &[])?;
        let head = stage(first.id(), &again, &[100, 290])?;
        let map = maps
            .store
            .write(|tx| Ok(maps.create(tx, "local", "Arena", None, &head)?.id))?;
        let page = |cursor| {
            maps.compare(
                "local",
                "reviewer",
                Compare {
                    target: ReviewTarget {
                        map,
                        branch: "main".into(),
                        revision: head.id(),
                    },
                    base: None,
                    cursor,
                },
            )
        };
        let listed = |page: &Comparison| page.chunks.iter().map(|c| c.chunk).collect::<Vec<_>>();
        let start = page(None)?;
        assert_eq!(listed(&start), [[4, 3]]);
        assert!(start.next.is_some(), "the rest of the region is missing");
        let end = page(start.next)?;
        assert_eq!(listed(&end), [[2, 9]]);
        assert!(end.next.is_none());
        Ok(())
    }

    /// A full chunk at 0, 0 made of one block with the given properties.
    fn filled(name: &str, properties: &[(&str, &str)]) -> Chunk {
        fn text(out: &mut Vec<u8>, value: &str) {
            out.extend((value.len() as u16).to_be_bytes());
            out.extend(value.as_bytes());
        }
        let mut bytes = b"\x0a\0\0\x03\0\x0bDataVersion".to_vec();
        bytes.extend(DATA_VERSION.to_be_bytes());
        bytes.extend(b"\x03\0\x04xPos\0\0\0\0\x03\0\x04zPos\0\0\0\0");
        bytes.extend(b"\x08\0\x06Status\0\x0eminecraft:full");
        bytes.extend(b"\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0");
        bytes.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
        bytes.extend(b"\x08\0\x04Name");
        text(&mut bytes, name);
        if !properties.is_empty() {
            bytes.extend(b"\x0a\0\x0aProperties");
            for (key, value) in properties {
                bytes.push(8);
                text(&mut bytes, key);
                text(&mut bytes, value);
            }
            bytes.push(0);
        }
        // The palette entry, the states, the section and the root.
        bytes.extend([0; 4]);
        Chunk::decode(bytes, 0, 0, DATA_VERSION, ChunkKind::Terrain)
    }

    #[test]
    fn empty_chunks_still_show_generation_and_version_changes() {
        let index = RegionIndex {
            dimension: "minecraft:overworld".into(),
            kind: ChunkKind::Terrain,
            region: [0, 0],
            native: true,
            slots: BTreeMap::new(),
        };
        let air = filled("minecraft:air", &[]);
        let Chunk::Empty(data) = &air else {
            panic!("expected an empty terrain chunk");
        };
        let mut earlier = data.clone();
        earlier.data_version -= 1;
        let mut ungenerated = data.clone();
        ungenerated.status = Some("minecraft:empty".into());
        for before in [earlier, ungenerated] {
            let diff = compare_chunk(&index, [0, 0], &Chunk::Empty(before), &air)
                .unwrap()
                .unwrap();
            assert!(diff.metadata && !diff.entities);
            assert_eq!(
                diff.added.count + diff.removed.count + diff.modified.count,
                0
            );
        }
        assert!(compare_chunk(&index, [0, 0], &air, &air).unwrap().is_none());
    }

    #[test]
    fn properties_with_their_default_and_empty_surroundings_are_no_change() {
        let index = RegionIndex {
            dimension: "minecraft:overworld".into(),
            kind: ChunkKind::Terrain,
            region: [0, 0],
            native: true,
            slots: BTreeMap::new(),
        };
        let check = |a: &Chunk, b: &Chunk| compare_chunk(&index, [0, 0], a, b).unwrap();
        let grass = filled("minecraft:grass_block", &[]);
        assert!(matches!(grass, Chunk::Present(_)));
        let saved = filled("minecraft:grass_block", &[("snowy", "false")]);
        assert!(check(&grass, &saved).is_none());
        let snowy = filled("minecraft:grass_block", &[("snowy", "true")]);
        assert_eq!(check(&grass, &snowy).unwrap().modified.count, 4096);

        let air = filled("minecraft:air", &[]);
        assert!(check(&Chunk::Absent, &air).is_none());
        assert_eq!(check(&air, &grass).unwrap().added.count, 4096);
    }

    #[test]
    fn coverage_and_record_changes_never_fabricate_blocks() {
        let index = RegionIndex {
            dimension: "minecraft:overworld".into(),
            kind: ChunkKind::Entities,
            region: [0, 0],
            native: false,
            slots: BTreeMap::new(),
        };
        let check = |a: &Chunk, b: &Chunk| compare_chunk(&index, [0, 0], a, b).unwrap();
        let empty = entities(&[]);
        assert!(check(&Chunk::Absent, &empty).is_none());
        let occupied = entities(&[1, 2]);
        for (nothing, status) in [
            (&Chunk::Absent, ChunkStatus::Absent),
            (&empty, ChunkStatus::Empty),
        ] {
            let diff = check(nothing, &occupied).unwrap();
            assert_eq!((diff.before, diff.after), (status, ChunkStatus::Present));
            assert!(diff.entities);
        }
        assert!(check(&occupied, &entities(&[2, 1])).is_none());
        let diff = check(&occupied, &entities(&[3, 1])).unwrap();
        assert!(diff.entities && !diff.metadata);
        assert_eq!(
            diff.added.count + diff.modified.count + diff.removed.count,
            0
        );
        let corrupt = Chunk::decode(Vec::new(), 0, 0, DATA_VERSION, ChunkKind::Entities);
        let unsupported = Chunk::Unsupported(ChunkError::Native);
        for (invalid, state) in [
            (corrupt, ChunkStatus::Corrupt),
            (unsupported, ChunkStatus::Unsupported),
        ] {
            let diff = check(&occupied, &invalid).unwrap();
            assert_eq!(diff.after, state);
            assert!(!diff.entities && !diff.metadata);
            assert_eq!(diff.removed.count, 0);
        }
    }
}
