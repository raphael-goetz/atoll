//! Review two authenticated revision pins without materializing either world.
//! Historical pins follow catalog ancestry. A blob digest alone grants no access.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Manifest, MapAction, MapId, MapStore, RegionIndex, Result, WorldError,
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
    if records(sides[0]) != records(sides[1]) {
        if index.kind == ChunkKind::Poi {
            diff.metadata = true;
        } else {
            diff.entities = true;
        }
    }
    if let [Some(a), Some(b)] = sides {
        diff.metadata |= a.status != b.status || a.data_version != b.data_version;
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
        let [ox, oy, oz] = [origin(cx)?, origin(section)?, origin(cz)?];
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let left = block(a, x, y, z);
                    let right = block(b, x, y, z);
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

// Match Anvil and native representations of the same region by stem.
fn regions(m: &Manifest) -> BTreeMap<&str, BlobId> {
    m.regions
        .iter()
        .map(|(name, id)| (name.rsplit_once('.').map_or(name.as_str(), |v| v.0), *id))
        .collect()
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
        let maps = [regions(&old), regions(&new)];
        let paths: BTreeSet<_> = maps.iter().flat_map(|m| m.keys()).copied().collect();
        let start = input.cursor.unwrap_or_default();
        let mut decoded = 0;
        let mut indexed = 0;
        for (region, path) in paths.into_iter().enumerate().skip(start.region) {
            let ids = maps.each_ref().map(|m| m.get(path).copied());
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
                if decoded == 16 {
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
                        self.indexed_chunk(manifest, source, path, x, z)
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
        let diff = check(&Chunk::Absent, &empty).unwrap();
        assert_eq!(
            (diff.before, diff.after),
            (ChunkStatus::Absent, ChunkStatus::Empty)
        );
        let occupied = entities(&[1, 2]);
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
