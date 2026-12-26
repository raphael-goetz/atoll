//! A small arena receives only the frozen world files needed for play.
//! The pinned revision authenticates each object through its region indexes.
//! No editor history, credentials, content packages or local paths cross hosts.

use std::{collections::HashMap, path::Path};

use atoll_store::{BlobError, BlobId, Storage, Store};
use atoll_types::InstanceId;

use crate::{MapStore, Placements, Result, WorldError, chunk::ChunkKind, invalid, tree};

/// Maximum decoded bytes in a managed arena delivery, counting shared
/// payloads each time they will be written to the private world tree.
pub const ARENA_MAP_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on the number of files, index records and payloads.
pub const ARENA_MAP_OBJECTS: usize = 4096;

impl MapStore {
    pub(crate) fn check_arena_delivery(&self, revision: BlobId) -> Result<()> {
        arena_starts(&self.metadata(revision)?)?;
        self.arena_tree(revision).map(drop)
    }

    /// Verify the selected publication without following a channel or changing
    /// readiness. The caller must authorize the node and active generation first.
    pub fn arena_objects(
        &self,
        instance: InstanceId,
        generation: u64,
        revision: BlobId,
    ) -> Result<Vec<Vec<u8>>> {
        let profile = self.pinned_profile(instance, generation, revision)?;
        let objects = self.arena_tree(revision)?;
        self.validate_release(revision, &profile)?;
        // The API pages a long list and compares its digest between pages.
        let mut objects: Vec<_> = objects.into_values().collect();
        objects.sort_unstable();
        Ok(objects)
    }

    pub(crate) fn arena_tree(&self, revision: BlobId) -> Result<HashMap<BlobId, Vec<u8>>> {
        let mut objects = HashMap::new();
        let mut remaining = ARENA_MAP_BYTES;
        let mut count = 0;
        let mut include = |id| -> Result<()> {
            count += 1;
            if count > ARENA_MAP_OBJECTS {
                return Err(invalid(
                    "map",
                    "arena map exceeds the limit of 4096 object references",
                ));
            }
            let bytes = self
                .store
                .blobs()
                .clone()
                .with_max_bytes(remaining as u64)
                .get(id)
                .map_err(|error| match error {
                    BlobError::TooLarge { .. } => {
                        invalid("map", "arena map exceeds the 8 MiB delivery limit")
                    }
                    other => other.into(),
                })?;
            remaining -= bytes.len();
            objects.insert(id, bytes);
            Ok(())
        };
        include(revision)?;
        let manifest = self.manifest(revision)?;
        if !manifest.files.contains_key("level.dat") {
            return Err(invalid("map", "arena map is missing level.dat"));
        }
        if manifest.regions.len() > 256 {
            return Err(invalid("map", "arena map exceeds the limit of 256 regions"));
        }
        include(manifest.metadata)?;
        for &id in manifest.files.values() {
            include(id)?;
        }
        for (path, &id) in &manifest.regions {
            include(id)?;
            let index = self.index(id)?;
            tree::check_index(&manifest, path, &index)?;
            if !index.native && index.kind != ChunkKind::Poi {
                return Err(invalid(
                    "map",
                    "Anvil regions cannot be delivered directly. Open the map in Build, save it and publish the new revision",
                ));
            }
            for object in index.slots.values() {
                include(object.blob)?;
            }
        }
        Ok(objects)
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
        let metadata = maps.metadata(revision)?;
        metadata.validate()?;
        let spawns = arena_starts(&metadata)?;
        maps.write_snapshot(&maps.manifest(revision)?, destination)?;
        Ok((spawns, metadata))
    }
}

fn arena_starts(metadata: &crate::MapMetadata) -> Result<Vec<[i32; 3]>> {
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
