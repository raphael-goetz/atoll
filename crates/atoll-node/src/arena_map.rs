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
        let directory = tempfile::tempdir_in(root)?;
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
    use super::*;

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
