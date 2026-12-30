//! Map revisions are trees of immutable objects. Follow the same references
//! as atoll-world's MapStore::mark, starting at the rows in this dump.

use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::Path,
};

use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};

use crate::{
    BlobId, DEFAULT_BLOB_MAX_BYTES,
    backup::{BackupError, open_blob},
};

#[derive(Default)]
pub(super) struct Maps {
    revisions: Vec<BlobId>,
    registries: HashSet<BlobId>,
    previews: HashSet<BlobId>,
}

#[derive(Deserialize)]
struct Preview {
    thumbnail: BlobId,
    isometric: Option<BlobId>,
    atlas: Option<BlobId>,
    tiles: Vec<Tile>,
}

#[derive(Deserialize)]
struct Tile {
    blob: BlobId,
}

#[derive(Deserialize)]
struct Map {
    branches: BTreeMap<String, BlobId>,
}

#[derive(Deserialize)]
struct Pin {
    revision: BlobId,
}

#[derive(Deserialize)]
struct Candidate {
    key: Pin,
}

#[derive(Deserialize)]
struct Index {
    profile: Option<Profile>,
    candidates: BTreeMap<String, Candidate>,
}

#[derive(Deserialize)]
struct Publication {
    candidate: Pin,
    profile: Profile,
}

#[derive(Deserialize)]
struct Profile {
    profile: Validation,
}

#[derive(Deserialize)]
struct Validation {
    runtime_digest: BlobId,
    game: Option<BlobId>,
    target: Target,
}

#[derive(Deserialize)]
struct Target {
    placements: BTreeMap<String, (BlobId, IgnoredAny)>,
    dependencies: Dependencies,
}

#[derive(Deserialize)]
struct Dependencies {
    pack: Option<BlobId>,
    registry: Option<BlobId>,
}

#[derive(Deserialize)]
struct Manifest {
    version: u32,
    parents: Vec<BlobId>,
    regions: BTreeMap<String, BlobId>,
    files: BTreeMap<String, BlobId>,
    metadata: BlobId,
    dependencies: Dependencies,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    placements: BTreeMap<String, Pin>,
}

#[derive(Deserialize)]
struct Region {
    slots: BTreeMap<u16, Chunk>,
}

#[derive(Deserialize)]
struct Chunk {
    blob: BlobId,
}

#[derive(Deserialize)]
struct Registry {
    schema_version: u32,
    content: Inventory,
}

#[derive(Deserialize)]
struct Inventory {
    assets: BTreeMap<String, BlobId>,
}

impl Maps {
    pub(super) fn row(
        &mut self,
        table: &str,
        bytes: &[u8],
        blobs: &mut HashSet<BlobId>,
    ) -> crate::Result<bool> {
        match table {
            "ops.map_render_roots" | "ops.map_builds" => self
                .previews
                .extend(serde_json::from_slice::<Vec<BlobId>>(bytes)?),
            "world.maps" => self
                .revisions
                .extend(serde_json::from_slice::<Map>(bytes)?.branches.into_values()),
            "world.uploads" => self
                .revisions
                .extend(serde_json::from_slice::<BTreeMap<String, BlobId>>(bytes)?.into_values()),
            "world.retained" => {
                type Pins = BTreeMap<String, BTreeMap<String, BlobId>>;
                self.revisions.extend(
                    serde_json::from_slice::<Pins>(bytes)?
                        .into_values()
                        .flat_map(BTreeMap::into_values),
                );
            }
            "world.instance_pins" => self
                .revisions
                .push(serde_json::from_slice::<Pin>(bytes)?.revision),
            "world.releases" => {
                let release: Publication = serde_json::from_slice(bytes)?;
                self.revisions.push(release.candidate.revision);
                self.profile(release.profile.profile, blobs);
            }
            "world.release_index" => {
                let index: Index = serde_json::from_slice(bytes)?;
                self.revisions
                    .extend(index.candidates.into_values().map(|c| c.key.revision));
                if let Some(profile) = index.profile {
                    self.profile(profile.profile, blobs);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn profile(&mut self, profile: Validation, blobs: &mut HashSet<BlobId>) {
        blobs.insert(profile.runtime_digest);
        blobs.extend(profile.game);
        blobs.extend(profile.target.placements.into_values().map(|(id, _)| id));
        blobs.extend(profile.target.dependencies.pack);
        self.registries.extend(profile.target.dependencies.registry);
    }

    /// Only read documents with outgoing references. Payloads, chunks and
    /// runtime binaries are checked as the ordinary file pass copies them.
    pub(super) fn expand(
        &mut self,
        data: &Path,
        blobs: &mut HashSet<BlobId>,
    ) -> Result<(), BackupError> {
        // Follow the same published reports as mark_render_roots in atoll-ops.
        for id in self.previews.drain() {
            let report: Preview = document(data, id)?;
            blobs.extend([id, report.thumbnail]);
            blobs.extend(report.isometric);
            blobs.extend(report.atlas);
            blobs.extend(report.tiles.into_iter().map(|tile| tile.blob));
        }
        let mut visited = HashSet::new();
        let mut regions = HashSet::new();
        let mut metadata = HashSet::new();
        while let Some(id) = self.revisions.pop() {
            if !visited.insert(id) {
                continue;
            }
            let m: Manifest = document(data, id)?;
            if m.version != 1 {
                return Err(BackupError::DamagedSource(
                    "unknown map revision format".into(),
                ));
            }
            blobs.insert(id);
            blobs.extend(m.files.into_values());
            blobs.extend(m.dependencies.pack);
            self.registries.extend(m.dependencies.registry);
            self.revisions.extend(m.parents);
            regions.extend(m.regions.into_values());
            metadata.insert(m.metadata);
        }
        for id in regions {
            let index: Region = document(data, id)?;
            blobs.insert(id);
            blobs.extend(index.slots.into_values().map(|slot| slot.blob));
        }
        for id in metadata {
            let map: Metadata = document(data, id)?;
            blobs.insert(id);
            blobs.extend(map.placements.into_values().map(|p| p.revision));
        }
        for id in self.registries.drain() {
            let registry: Registry = document(data, id)?;
            if registry.schema_version != 1 {
                return Err(BackupError::DamagedSource(
                    "unknown map registry format".into(),
                ));
            }
            blobs.insert(id);
            blobs.extend(registry.content.assets.into_values());
        }
        Ok(())
    }
}

fn document<T: DeserializeOwned>(data: &Path, id: BlobId) -> Result<T, BackupError> {
    // Hash the same bytes we parse. A replacement before the ordinary file
    // pass must not be able to hide an outgoing reference.
    let invalid = || BackupError::DamagedSource(format!("missing or damaged map object {id}"));
    let mut bytes = Vec::new();
    open_blob(data, id)
        .map_err(|_| invalid())?
        .take(DEFAULT_BLOB_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > DEFAULT_BLOB_MAX_BYTES || BlobId::digest(&bytes) != id {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}
