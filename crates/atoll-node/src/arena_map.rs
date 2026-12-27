//! Generation-private handoff. The child receives the expected digest on
//! the authenticated runtime link and verifies all objects before restoring.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::Path,
};

use atoll_store::BlobId;
use atoll_world::{ARENA_MAP_BYTES, ARENA_MAP_OBJECTS, MapId, MapStore, Placement};
use base64::{Engine as _, engine::general_purpose::STANDARD};

const DELIVERY: &str = "arena-map.json";
// One reserved directory in the generation, never in the shared data
// directory. Backups already ignore staging names beginning with .tmp.
const PRIVATE: &str = ".tmp-atoll-map";
// Include per-object base64 padding, JSON quotes and delimiters.
const MAX_ENCODED: usize = ARENA_MAP_BYTES.div_ceil(3) * 4 + ARENA_MAP_OBJECTS * 8 + 2;

pub(super) fn stage(directory: &Path, objects: Vec<String>) -> Result<(), crate::Error> {
    if objects.len() > ARENA_MAP_OBJECTS
        || objects.iter().map(String::len).sum::<usize>() > MAX_ENCODED
    {
        return Err(crate::Error::Assignment);
    }
    crate::local::publish(&directory.join(DELIVERY), &objects)?;
    Ok(())
}

pub(super) fn staged(directory: &Path) -> bool {
    directory
        .join(DELIVERY)
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_ENCODED as u64)
}

/// Only called for a confirmed exit. Keep logs, receipts, and unrelated
/// temporary files intact. An interrupted cleanup can safely run again.
pub(super) fn retire(directory: &Path) -> io::Result<()> {
    if !directory.symlink_metadata()?.is_dir()
        || directory.parent().is_some_and(|parent| parent.is_symlink())
    {
        return Err(io::Error::other("invalid map generation directory"));
    }
    let private = directory.join(PRIVATE);
    let restored = match private.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(private),
        Ok(_) => Err(io::Error::other("invalid private map directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    };
    let packed = match fs::remove_file(directory.join(DELIVERY)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    restored.and(packed)
}

/// A private world tree that remains alive until the server has closed every
/// match. The name and location cannot be selected by an operator command.
pub struct ArenaMap {
    directory: tempfile::TempDir,
    /// Permanent identity, which later revisions keep. Absent for a map that
    /// was never published under one.
    pub id: Option<MapId>,
    /// Verified content identity.
    pub revision: BlobId,
    /// Published entry points, in block coordinates.
    pub spawns: Vec<[i32; 3]>,
    /// Neutral starts with their precise position and facing, in map key order.
    pub arrivals: Vec<atoll_world::Spawn>,
    /// Map settings for the assigned server profile.
    pub fields: atoll_world::GameFields,
    /// Named points from the same revision, including private game markers.
    pub markers: BTreeMap<String, atoll_world::Marker>,
    /// Models placed in the map, by their permanent name.
    pub placements: BTreeMap<String, Placement>,
    /// Protected volumes from the same verified revision as the terrain.
    pub regions: BTreeMap<String, atoll_world::ProtectedRegion>,
}

impl ArenaMap {
    /// Restore the node's generation-local handoff under the launch directory.
    pub fn restore(revision: BlobId, id: Option<MapId>) -> io::Result<Self> {
        Self::load(Path::new("."), revision, id)
    }

    /// Restore the handoff that the node left in the directory `root`.
    pub fn load(root: &Path, revision: BlobId, id: Option<MapId>) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "arena map integrity check failed",
            )
        };
        if !staged(root) {
            return Err(invalid());
        }
        let file = fs::File::open(root.join(DELIVERY))?;
        let encoded: Vec<String> = serde_json::from_reader(file.take(MAX_ENCODED as u64))?;
        if encoded.len() > ARENA_MAP_OBJECTS {
            return Err(invalid());
        }
        let bytes = encoded
            .into_iter()
            .map(|value| STANDARD.decode(value).map_err(|_| invalid()))
            .collect::<io::Result<Vec<_>>>()?;
        let private = root.join(PRIVATE);
        match fs::create_dir(&private) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !private.symlink_metadata()?.is_dir() {
                    return Err(invalid());
                }
            }
            Err(error) => return Err(error),
        }
        let directory = tempfile::tempdir_in(private)?;
        let (spawns, metadata) =
            MapStore::restore_arena_metadata(revision, bytes, &directory.path().join("world"))
                .map_err(|error| {
                    let mut text = format!("arena map integrity check failed: {error}");
                    let mut cause = std::error::Error::source(&error);
                    while let Some(error) = cause {
                        text = format!("{text}: {error}");
                        cause = error.source();
                    }
                    io::Error::new(io::ErrorKind::InvalidData, text)
                })?;
        Ok(Self {
            directory,
            id,
            revision,
            spawns,
            arrivals: metadata
                .spawns
                .into_values()
                .filter(atoll_world::Spawn::is_lobby_start)
                .collect(),
            fields: metadata.fields,
            markers: metadata.markers,
            placements: metadata.placements,
            regions: metadata.regions,
        })
    }

    /// The private immutable source shared by all matches of this generation.
    pub fn snapshot(&self) -> std::path::PathBuf {
        self.directory.path().join("world")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_private_match_keeps_the_authored_markers() -> Result<(), Box<dyn std::error::Error>> {
        use atoll_store::{Storage, Store};
        use atoll_world::{Cuboid, MapMetadata, Marker, Platform, Position, Spawn};

        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().join("store"))?;
        let maps = MapStore::new(store.clone());
        let mut metadata = MapMetadata::default();
        let position = Position {
            dimension: "minecraft:overworld".into(),
            xyz: [0.5, 64.0, 0.5],
        };
        metadata.spawns.insert(
            "start".into(),
            Spawn {
                position: position.clone(),
                yaw: 0.0,
                pitch: 0.0,
                purpose: "start".into(),
                team: None,
            },
        );
        metadata.markers.insert(
            "door".into(),
            Marker {
                position,
                label: "Door".into(),
                public: false,
            },
        );
        let platform = Platform {
            metadata,
            spawn: [0, 64, 0],
            blocks: vec![Cuboid {
                min: [0, 63, 0],
                max: [0, 63, 0],
                block: "minecraft:stone",
            }],
        };
        let id = maps.stage_platform(&platform)?.id();
        let world = maps.manifest(id)?;
        let mut objects = vec![id, world.metadata];
        objects.extend(world.files.into_values());
        for region in world.regions.into_values() {
            objects.push(region);
            objects.extend(
                maps.index(region)?
                    .slots
                    .into_values()
                    .map(|chunk| chunk.blob),
            );
        }
        let mut seen = HashSet::new();
        objects.retain(|object| seen.insert(*object));
        let encoded = objects
            .into_iter()
            .map(|object| {
                store
                    .blobs()
                    .get(object)
                    .map(|bytes| STANDARD.encode(bytes))
            })
            .collect::<Result<_, _>>()?;
        stage(root.path(), encoded)?;
        let arena = ArenaMap::load(root.path(), id, None)?;
        assert_eq!(arena.markers, platform.metadata.markers);
        assert_eq!(arena.arrivals, [platform.metadata.spawns["start"].clone()]);
        let restored = arena.snapshot();
        assert!(restored.is_dir());
        // Simulate an abrupt exit without running the TempDir destructor.
        let abandoned = arena.directory.keep();
        retire(root.path())?;
        assert!(!abandoned.exists());
        assert!(!staged(root.path()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_map_cleanup_never_enters_a_linked_directory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        fs::write(other.path().join("keep"), [])?;
        fs::write(root.path().join(DELIVERY), "[]")?;
        std::os::unix::fs::symlink(other.path(), root.path().join(PRIVATE))?;
        assert!(retire(root.path()).is_err());
        assert!(!staged(root.path()));
        assert!(other.path().join("keep").exists());
        Ok(())
    }

    #[test]
    fn refuses_oversized_and_unverified_staging() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(stage(root, vec![String::new(); ARENA_MAP_OBJECTS + 1]).is_err());
        assert!(!staged(root));
        stage(root, vec![STANDARD.encode(b"wrong root")])?;
        assert!(staged(root));
        assert!(ArenaMap::load(root, BlobId::digest(b"assigned"), None).is_err());
        let file = fs::File::create(root.join(DELIVERY))?;
        file.set_len(MAX_ENCODED as u64 + 1)?;
        assert!(!staged(root));
        Ok(())
    }
}
