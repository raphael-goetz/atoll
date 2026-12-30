//! A small arena receives only the frozen world files needed for play.
//! The pinned revision authenticates each object through its region indexes.
//! No editor history, credentials, content packages or local paths cross hosts.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use atoll_store::{BlobError, BlobId, Storage, Store};
use atoll_types::InstanceId;

use crate::{MapStore, Placements, Result, WorldError, chunk::ChunkKind, invalid, tree};

/// Maximum decoded bytes in a managed arena delivery, counting shared
/// payloads each time they will be written to the private world tree.
pub const ARENA_MAP_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on the number of files, index records and payloads.
pub const ARENA_MAP_OBJECTS: usize = 4096;

/// Revisions that this process found deliverable, by store. A start is decided
/// in the only database write, which must not read a whole world each time. A
/// revision never changes, but its files can be damaged later. The delivery
/// itself reads them all again and forgets a revision that fails.
static DELIVERABLE: LazyLock<Mutex<HashSet<(PathBuf, BlobId)>>> = LazyLock::new(Mutex::default);
const REMEMBERED: usize = 1024;

fn deliverable() -> MutexGuard<'static, HashSet<(PathBuf, BlobId)>> {
    DELIVERABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bounded native files for a game, read before any editor history.
/// This handle cannot be supplied by an API caller.
pub struct ArenaSnapshot {
    pub(crate) revision: BlobId,
    pub(crate) epoch: atoll_types::OperationId,
    pub(crate) objects: HashMap<BlobId, Vec<u8>>,
}

impl MapStore {
    fn delivery_key(&self, revision: BlobId) -> (PathBuf, BlobId) {
        (self.store.data_dir().to_path_buf(), revision)
    }

    pub(crate) fn check_arena_delivery(&self, revision: BlobId) -> Result<()> {
        let key = self.delivery_key(revision);
        if deliverable().contains(&key) {
            return Ok(());
        }
        arena_starts(&self.metadata(revision)?)?;
        self.arena_tree(revision)?;
        let mut known = deliverable();
        if known.len() >= REMEMBERED {
            known.clear();
        }
        known.insert(key);
        Ok(())
    }

    /// Verify the selected publication without following a channel or changing
    /// readiness. The caller must authorize the node and active generation first.
    pub fn arena_objects(
        &self,
        instance: InstanceId,
        generation: u64,
        revision: BlobId,
    ) -> Result<Vec<Vec<u8>>> {
        let (source, profile) = self.pinned_profile(instance, generation, revision)?;
        let objects = self.arena_tree(source).and_then(|objects| {
            self.validate_published(source, &profile)?;
            if source == revision {
                Ok(objects)
            } else {
                self.lobby_tree(source, revision)
            }
        });
        if objects.is_err() {
            deliverable().remove(&self.delivery_key(source));
        }
        let objects = objects?;
        // The API pages a long list and compares its digest between pages.
        let mut objects: Vec<_> = objects.into_values().collect();
        objects.sort_unstable();
        Ok(objects)
    }

    pub(crate) fn arena_tree(&self, revision: BlobId) -> Result<HashMap<BlobId, Vec<u8>>> {
        self.arena_graph(revision, false, None)
    }

    /// Read and authenticate one native snapshot within the delivery budget.
    pub fn arena_snapshot(&self, revision: BlobId) -> Result<ArenaSnapshot> {
        Ok(ArenaSnapshot {
            revision,
            epoch: self.epoch()?,
            objects: self.arena_tree(revision)?,
        })
    }
}

impl ArenaSnapshot {
    /// Visit the saved Overworld once, within the match delivery limits.
    /// Use the checked payloads, without reopening the index for each chunk.
    pub fn visit_terrain(
        &self,
        mut visit: impl FnMut([i32; 2], crate::chunk::ChunkData),
    ) -> Result<()> {
        let object = |id| {
            self.objects
                .get(&id)
                .map(Vec::as_slice)
                .ok_or(WorldError::Conflict)
        };
        let manifest: crate::Manifest = serde_json::from_slice(object(self.revision)?)?;
        for (path, id) in manifest.regions {
            let index: crate::RegionIndex = serde_json::from_slice(object(id)?)?;
            if index.dimension != "minecraft:overworld" || index.kind != ChunkKind::Terrain {
                continue;
            }
            let [rx, rz] = index.region;
            if rx.unsigned_abs() > 58_594 || rz.unsigned_abs() > 58_594 {
                continue;
            }
            for (slot, entry) in index.slots {
                let slot = i32::from(slot);
                let (x, z) = (rx * 32 + slot % 32, rz * 32 + slot / 32);
                if !(-1_875_000..1_875_000).contains(&x) || !(-1_875_000..1_875_000).contains(&z) {
                    continue;
                }
                let unreadable = || {
                    invalid(
                        "map",
                        "Cannot read the terrain. Open the map in Build and save it again.",
                    )
                };
                let bytes = crate::region::expand(&path, entry.compression, object(entry.blob)?)
                    .map_err(|_| unreadable())?;
                let data =
                    crate::chunk::Chunk::decode(bytes, x, z, manifest.data_version, index.kind)
                        .into_data()
                        .map_err(|_| unreadable())?;
                visit([x, z], data);
            }
        }
        Ok(())
    }
}

impl MapStore {
    /// Refuse to release a map that no match could load, because it has too
    /// much in it. An import may still be in the Anvil format at this point.
    pub(crate) fn check_arena_size(&self, revision: BlobId) -> Result<()> {
        self.arena_graph(revision, true, None).map(drop)
    }

    pub(crate) fn arena_graph(
        &self,
        revision: BlobId,
        anvil: bool,
        changes: Option<&HashMap<BlobId, Vec<u8>>>,
    ) -> Result<HashMap<BlobId, Vec<u8>>> {
        let changed = |id: BlobId| changes.and_then(|objects| objects.get(&id));
        let mut objects = HashMap::new();
        let mut remaining = ARENA_MAP_BYTES;
        let mut count = 0;
        let mut include = |id| -> Result<()> {
            count += 1;
            if count > ARENA_MAP_OBJECTS {
                return Err(invalid(
                    "map",
                    "a match can load at most 4,096 saved chunks and files of a map. In a void map, a new save in Build drops the empty chunks. Otherwise import a smaller part of the world",
                ));
            }
            let bytes = if let Some(bytes) = changed(id) {
                if bytes.len() > remaining {
                    return Err(invalid(
                        "map",
                        "the lit lobby exceeds the 8 MiB delivery limit",
                    ));
                }
                bytes.clone()
            } else {
                let store = self
                    .store
                    .blobs()
                    .clone()
                    .with_verify_on_read(true)
                    .with_max_bytes(remaining as u64);
                store.get(id).map_err(|error| match error {
                    BlobError::TooLarge { .. } => invalid(
                        "map",
                        "a match can load at most 8 MiB of a map. In a void map, a new save in Build drops the empty chunks. Otherwise import a smaller part of the world",
                    ),
                    other => other.into(),
                })?
            };
            remaining -= bytes.len();
            objects.insert(id, bytes);
            Ok(())
        };
        include(revision)?;
        let manifest = match changed(revision) {
            Some(bytes) => serde_json::from_slice(bytes)?,
            None => self.manifest(revision)?,
        };
        if !manifest.files.contains_key("level.dat") {
            return Err(invalid("map", "arena map is missing level.dat"));
        }
        if manifest.regions.len() > 256 {
            return Err(invalid(
                "map",
                "a match can load at most 256 region files of a map. In a void map, a new save in Build drops the empty chunks. Otherwise import a smaller part of the world",
            ));
        }
        include(manifest.metadata)?;
        for &id in manifest.files.values() {
            include(id)?;
        }
        for (path, &id) in &manifest.regions {
            include(id)?;
            let index = match changed(id) {
                Some(bytes) => serde_json::from_slice(bytes)?,
                None => self.index(id)?,
            };
            tree::check_index(&manifest, path, &index)?;
            if !anvil && !index.native && index.kind != ChunkKind::Poi {
                return Err(invalid(
                    "map",
                    "it still has Anvil regions, which a match cannot load. Open the map in Build, save it and publish the new revision. Build opens worlds from Minecraft 1.21.11 on. Open and save an older one in a newer Minecraft first and import it again",
                ));
            }
            for object in index.slots.values() {
                include(object.blob)?;
            }
        }
        Ok(objects)
    }

    /// Materialize a local bot trial from the same bounded snapshot a match
    /// receives. No editor history is needed to play this saved version.
    pub fn export_arena(&self, revision: BlobId, destination: &Path) -> Result<()> {
        if destination.try_exists()? || destination.is_symlink() {
            return Err(WorldError::Conflict);
        }
        self.arena_tree(revision)?;
        self.write_arena(revision, destination).map(drop)
    }

    /// Rebuild the private tree from content-addressed bytes under a trusted
    /// launch directory. Only the exact deployment graph is accepted. Return
    /// the spawn blocks the engine must load before acknowledging the pin, and
    /// the models placed in the map.
    pub fn restore_arena(
        revision: BlobId,
        objects: Vec<Vec<u8>>,
        destination: &Path,
    ) -> Result<(Vec<[i32; 3]>, Placements)> {
        let (spawns, metadata) = Self::restore_arena_metadata(revision, objects, destination)?;
        Ok((spawns, metadata.placements))
    }

    /// Restore the same verified tree and return its gameplay metadata, including
    /// the volumes a developer can inspect in the running match.
    pub fn restore_arena_metadata(
        revision: BlobId,
        objects: Vec<Vec<u8>>,
        destination: &Path,
    ) -> Result<(Vec<[i32; 3]>, crate::MapMetadata)> {
        if destination.try_exists()?
            || destination.is_symlink()
            || objects.len() > ARENA_MAP_OBJECTS
        {
            return Err(WorldError::Conflict);
        }
        let scratch = tempfile::tempdir()?;
        let maps = Self::new(Store::open(scratch.path())?);
        let mut remaining = ARENA_MAP_BYTES;
        let count = objects.len();
        for bytes in objects {
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| invalid("map", "arena byte budget exceeded"))?;
            maps.store.blobs().put(&bytes)?;
        }
        if maps.arena_tree(revision)?.len() != count {
            return Err(invalid("map", "unexpected arena objects"));
        }
        maps.write_arena(revision, destination)
    }

    fn write_arena(
        &self,
        revision: BlobId,
        destination: &Path,
    ) -> Result<(Vec<[i32; 3]>, crate::MapMetadata)> {
        let metadata = self.metadata(revision)?;
        metadata.validate()?;
        let spawns = arena_starts(&metadata)?;
        self.write_snapshot(&self.manifest(revision)?, destination)?;
        Ok((spawns, metadata))
    }
}

pub(crate) fn arena_starts(metadata: &crate::MapMetadata) -> Result<Vec<[i32; 3]>> {
    if metadata.spawns.is_empty() || metadata.spawns.len() > 128 {
        return Err(invalid("spawns", "arena requires 1 to 128 starts"));
    }
    let mut spawns = Vec::new();
    for spawn in metadata.spawns.values() {
        if spawn.position.dimension != "minecraft:overworld" {
            return Err(invalid("spawns", "arena supports overworld starts only"));
        }
        let [x, y, z] = spawn.position.xyz.map(|value| value.floor() as i32);
        if !(-63..=318).contains(&y) {
            return Err(invalid(
                "spawns",
                "arena starts must be between Y -63 and 318",
            ));
        }
        spawns.push([x, y, z]);
    }
    Ok(spawns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trial_reads_only_the_bounded_snapshot_and_never_replaces_a_world() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let maps = MapStore::new(Store::open(dir.path())?);
        let world = maps.stage_platform(&crate::manor::generate(1))?;
        let mut m = maps.manifest(world.id())?;
        m.parents
            .push(BlobId::digest(b"editor history is elsewhere"));
        let revision = maps.put(&m)?;
        let destination = dir.path().join("trial");
        maps.export_arena(revision, &destination)?;
        assert!(destination.join("level.dat").is_file());
        assert!(matches!(
            maps.export_arena(revision, &destination),
            Err(WorldError::Conflict)
        ));
        let index = *m.regions.values().next().unwrap();
        for i in 0..257 {
            m.regions.insert(format!("region/r.{i}.0.pump"), index);
        }
        let oversized = maps.put(&m)?;
        let other = dir.path().join("other");
        assert!(matches!(
            maps.export_arena(oversized, &other),
            Err(WorldError::Invalid { reason, .. }) if reason.contains("256 region")
        ));
        assert!(!other.exists());
        Ok(())
    }

    #[test]
    fn a_checked_revision_is_not_read_again_before_its_delivery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let maps = MapStore::new(Store::open(dir.path())?);
        let mut metadata = crate::MapMetadata::default();
        metadata.spawns.insert(
            "spawn".into(),
            crate::Spawn {
                position: crate::Position {
                    dimension: "minecraft:overworld".into(),
                    xyz: [0.5, 64.0, 0.5],
                },
                yaw: 0.0,
                pitch: 0.0,
                purpose: "start".into(),
                team: None,
            },
        );
        let revision = maps
            .stage_platform(&crate::Platform {
                blocks: vec![crate::Cuboid {
                    min: [0, 63, 0],
                    max: [1, 63, 1],
                    block: "minecraft:stone",
                }],
                metadata,
                spawn: [0, 64, 0],
            })?
            .id();
        maps.check_arena_delivery(revision)?;
        let level = maps.manifest(revision)?.files["level.dat"].to_string();
        std::fs::remove_file(dir.path().join("blobs").join(&level[..2]).join(&level[2..]))?;
        maps.check_arena_delivery(revision)?;
        // Another store has checked nothing yet.
        let copy = tempfile::tempdir()?;
        let other = MapStore::new(Store::open(copy.path())?);
        assert!(other.check_arena_delivery(revision).is_err());
        Ok(())
    }
}
