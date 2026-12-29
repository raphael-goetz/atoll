//! Directory and ZIP intake. Only world data is promoted. Player identities,
//! session locks, server configuration and executable datapacks stay outside.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::Path,
};

use atoll_store::{BlobId, Storage};
use flate2::{Compression, write::GzEncoder};
use tempfile::TempDir;

use crate::{
    Dependencies, Manifest, MapMetadata, MapStore, Placement, Prepared, RegionIndex, Result,
    SkipReason, Skipped, WorldError,
    archive::{self, MAX_BYTES, MAX_FILES, safe_path},
    chunk::{self, ChunkKind, MAX_NBT_BYTES},
    invalid, metadata, platform, region,
};

const OVERWORLD: &str = "minecraft:overworld";
/// Where the engine looks for the generator of the missing terrain.
pub(crate) const GENERATOR_SETTINGS: &str = "data/minecraft/world_gen_settings.dat";
const OVERWORLD_SETTINGS: &str =
    "dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat";
// Independent from the archive and on-disk budgets. Process a chunk at a time.
const MAX_EXPANDED_WORLD: u64 = 8 << 30;

#[derive(Default)]
struct Tree {
    directories: BTreeSet<String>,
    files: BTreeMap<String, u64>,
    bytes: u64,
    managed_save: bool,
}

pub(crate) fn regular(path: &Path) -> Result<u64> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() {
        return Err(invalid("world", "expected a regular file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&info) != 1 {
        return Err(invalid("world", "hard links are forbidden"));
    }
    Ok(info.len())
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("world", "expected a directory without links"));
    }
    Ok(())
}

pub(crate) fn read_small(path: &Path, label: &str, max: usize) -> Result<Vec<u8>> {
    if regular(path)? > max as u64 {
        return Err(invalid(label, "file too large"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(invalid(label, "file too large"));
    }
    Ok(bytes)
}

impl Tree {
    // When hashing a checkpoint, follow the exact entry order and framing of
    // crates/atoll-pumpkin/src/checkpoint.rs, including empty directories.
    fn walk(
        &mut self,
        root: &Path,
        prefix: &str,
        mut hash: Option<&mut blake3::Hasher>,
    ) -> Result<()> {
        let dir = root.join(prefix);
        directory(&dir)?;
        let mut entries = fs::read_dir(dir)?
            .take(if self.managed_save {
                usize::MAX
            } else {
                MAX_FILES + 1
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_unstable_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if self.files.len() + self.directories.len() >= MAX_FILES {
                return Err(invalid(prefix, "too many files"));
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid(prefix, "folder contains a non-UTF-8 name"))?;
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if !safe_path(&path) || path == ".atoll" {
                return Err(invalid(path, "unsafe or reserved world path"));
            }
            let folder = entry.file_type()?.is_dir();
            if let Some(h) = &mut hash {
                let relative = Path::new(&path)
                    .components()
                    .collect::<std::path::PathBuf>();
                let bytes = relative.as_os_str().as_encoded_bytes();
                h.update(&[u8::from(folder)]);
                h.update(&(bytes.len() as u64).to_le_bytes());
                h.update(bytes);
            }
            if folder {
                if !self.managed_save {
                    self.directories.insert(path.clone());
                }
                self.walk(root, &path, hash.as_deref_mut())?;
            } else {
                let len = regular(&entry.path())?;
                if !self.managed_save {
                    self.bytes = self
                        .bytes
                        .checked_add(len)
                        .filter(|n| *n <= MAX_BYTES)
                        .ok_or_else(|| invalid(&path, "world size limit exceeded"))?;
                }
                if let Some(h) = &mut hash {
                    let mut file = blake3::Hasher::new();
                    file.update_reader(File::open(entry.path())?.take(len + 1))?;
                    if file.count() != len {
                        return Err(invalid(&path, "file changed during hashing"));
                    }
                    h.update(file.finalize().as_bytes());
                }
                if !self.managed_save {
                    self.files.insert(path, len);
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn digest(root: &Path) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    Tree::default().walk(root, "", Some(&mut hash))?;
    Ok(hash.finalize().to_hex().to_string())
}

// A persistent survival world can outgrow the import limits. It still needs
// the same path and file checks, but no archive listing or intake budget.
pub(crate) fn saved_digest(root: &Path) -> Result<String> {
    let mut hash = blake3::Hasher::new();
    Tree {
        managed_save: true,
        ..Tree::default()
    }
    .walk(root, "", Some(&mut hash))?;
    Ok(hash.finalize().to_hex().to_string())
}

/// Whether a world folder is close to what a revision can hold: nine tenths
/// of the size or the number of files. A host stops large changes there, while
/// the world can still be saved. Reads no file contents.
pub fn nearly_full(root: &Path) -> Result<bool> {
    fn walk(dir: &Path, bytes: &mut u64, files: &mut usize) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            // The control folder is no part of a revision.
            if entry.file_name() == ".atoll" {
                continue;
            }
            *files += 1;
            if *files > MAX_FILES {
                return Ok(());
            }
            match entry.metadata() {
                Ok(info) if info.is_dir() => walk(&entry.path(), bytes, files)?,
                Ok(info) => *bytes = bytes.saturating_add(info.len()),
                // The engine replaces files while the world is open.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    let (mut bytes, mut files) = (0, 0);
    walk(root, &mut bytes, &mut files)?;
    Ok(bytes > MAX_BYTES / 10 * 9 || files > MAX_FILES / 10 * 9)
}

fn dimension(path: &str) -> Result<String> {
    let id = match path {
        "" => OVERWORLD.into(),
        "DIM-1" => "minecraft:the_nether".into(),
        "DIM1" => "minecraft:the_end".into(),
        _ => {
            let (namespace, name) = path
                .strip_prefix("dimensions/")
                .and_then(|r| r.split_once('/'))
                .ok_or_else(|| invalid(path, "unexpected dimension layout"))?;
            format!("{namespace}:{name}")
        }
    };
    if !metadata::valid_dimension(&id) {
        return Err(invalid(path, "invalid dimension identifier"));
    }
    Ok(id)
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn channel(path: &str) -> Option<(&str, ChunkKind)> {
    let (prefix, name) = split(path);
    Some((
        prefix,
        match name {
            "region" => ChunkKind::Terrain,
            "entities" => ChunkKind::Entities,
            "poi" => ChunkKind::Poi,
            _ => return None,
        },
    ))
}

pub(crate) fn parse_region(path: &str, native_allowed: bool) -> Result<RegionIndex> {
    let (directory, name) = split(path);
    let (prefix, kind) =
        channel(directory).ok_or_else(|| invalid(path, "region outside dimension"))?;
    let error = || invalid(path, "invalid or unsupported region filename");
    let mut parts = name.split('.');
    if parts.next() != Some("r") {
        return Err(error());
    }
    let x = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or_else(error)?;
    let z = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or_else(error)?;
    let extension = parts.next().ok_or_else(error)?;
    let native = extension == "pump" && native_allowed && kind != ChunkKind::Poi;
    if extension == "pump" && !native_allowed {
        return Err(invalid(
            path,
            "native Atoll regions can only come from a workspace checkpoint",
        ));
    }
    if (!native && extension != "mca") || name != format!("r.{x}.{z}.{extension}") {
        return Err(error());
    }
    Ok(RegionIndex {
        dimension: dimension(prefix)?,
        kind,
        region: [x, z],
        native,
        slots: BTreeMap::new(),
    })
}

pub(crate) fn check_index(manifest: &Manifest, path: &str, index: &RegionIndex) -> Result<()> {
    let expected = parse_region(path, true)?;
    let prefix = split(split(path).0).0;
    if expected.dimension != index.dimension
        || expected.kind != index.kind
        || expected.native != index.native
        || expected.region != index.region
        || manifest
            .dimensions
            .get(&index.dimension)
            .map(String::as_str)
            != Some(prefix)
    {
        return Err(invalid(path, "region index and dimension layout disagree"));
    }
    for (&slot, object) in &index.slots {
        index.coordinates(slot)?;
        let valid = if index.native {
            object.compression == 0 && !object.external
        } else {
            (1..=4).contains(&object.compression)
        };
        if !valid {
            return Err(invalid(format!("{path}[{slot}]"), "invalid chunk framing"));
        }
    }
    Ok(())
}

fn world_data(path: &str) -> bool {
    path.ends_with(".dat")
        && (path.starts_with("data/")
            || ((path.starts_with("DIM-1/")
                || path.starts_with("DIM1/")
                || path.starts_with("dimensions/"))
                && path.contains("/data/")))
}

/// Pack a private Anvil tree for the normal world upload. Send only the
/// files used by map intake, excluding player saves and server state.
pub fn anvil_archive(root: &Path) -> Result<tempfile::NamedTempFile> {
    let mut tree = Tree::default();
    tree.walk(root, "", None)?;
    if !tree.files.contains_key("level.dat") || tree.files.contains_key(".atoll-base") {
        return Err(invalid("world", "expected a complete Anvil world"));
    }
    let mut archive = tempfile::Builder::new().suffix(".zip").tempfile()?;
    let mut zip = zip::ZipWriter::new(archive.as_file_mut());
    for (path, len) in tree.files {
        if path.ends_with(".pump") || path.ends_with(".linear") {
            return Err(invalid(path, "convert the world to Anvil first"));
        }
        let region =
            (path.ends_with(".mca") || path.ends_with(".mcc")) && channel(split(&path).0).is_some();
        if path != "level.dat" && !world_data(&path) && !region {
            continue;
        }
        let mut file = File::open(root.join(&path))?.take(len + 1);
        zip.start_file(path.as_str(), zip::write::SimpleFileOptions::DEFAULT)?;
        if std::io::copy(&mut file, &mut zip)? != len {
            return Err(invalid(path, "file changed while preparing the upload"));
        }
    }
    let file = zip.finish()?;
    file.sync_all()?;
    archive::check_footer(file)?;
    Ok(archive)
}

fn read_nbt(root: &Path, path: &str, remaining: &mut u64) -> Result<(Vec<u8>, Vec<u8>)> {
    let bytes = read_small(&root.join(path), path, MAX_NBT_BYTES)?;
    let codec = if bytes.starts_with(&[0x1f, 0x8b]) {
        1
    } else {
        3
    };
    let nbt = region::expand(path, codec, &bytes)?;
    *remaining = remaining
        .checked_sub(nbt.len() as u64)
        .ok_or_else(|| invalid(path, "world expansion limit exceeded"))?;
    Ok((bytes, nbt))
}

fn identities(path: &str) -> Skipped {
    Skipped {
        path: path.to_owned(),
        reason: SkipReason::ItemIdentity,
    }
}

fn gzip(nbt: &[u8]) -> Result<Vec<u8>> {
    let mut out = GzEncoder::new(Vec::new(), Compression::default());
    out.write_all(nbt)?;
    Ok(out.finish()?)
}

/// The file to keep. A foreign one must not name our custom items.
fn own_items(
    foreign: bool,
    path: &str,
    bytes: Vec<u8>,
    nbt: &[u8],
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<u8>> {
    if !foreign {
        return Ok(bytes);
    }
    let clean = chunk::without_identities(nbt, true).map_err(|source| WorldError::Nbt {
        path: path.to_owned(),
        source,
    })?;
    let Some(clean) = clean else {
        return Ok(bytes);
    };
    skipped.push(identities(path));
    gzip(&clean)
}

impl MapStore {
    /// Import a bounded ZIP32 upload from a seekable stream. The temporary
    /// directory is private and removed even when validation fails. Workspace
    /// state and operating-system files are left out and reported by
    /// [`Prepared::skipped`]; every refusal names the entry it is about.
    pub fn stage_zip(&self, reader: impl Read + Seek) -> Result<Prepared> {
        self.stage_archive(reader, region::Intake::Import)
    }

    /// The same for the files of our own server that a failed save left on
    /// disk. A chunk in them may hold as much as a save, and one crafted to
    /// that limit needs about 1 GB of memory. So the caller must trust whoever
    /// sent the archive.
    pub fn stage_recovery(&self, reader: impl Read + Seek) -> Result<Prepared> {
        self.stage_archive(reader, region::Intake::Recovery)
    }

    fn stage_archive(&self, reader: impl Read + Seek, intake: region::Intake) -> Result<Prepared> {
        let temp = TempDir::new()?;
        let (root, skipped) = archive::extract(reader, temp.path())?;
        Ok(self.stage_foreign(&root, intake)?.with_skipped(skipped))
    }

    /// Import a quiescent, private Anvil tree. Do not pass an active server
    /// directory or a directory that another process can modify during intake.
    /// Custom items lose their identity, which [`Prepared::skipped`] reports.
    pub fn stage_directory(&self, root: &Path) -> Result<Prepared> {
        self.stage_foreign(root, region::Intake::Import)
    }

    fn stage_foreign(&self, root: &Path, intake: region::Intake) -> Result<Prepared> {
        self.stage_with(root, None, None, None, intake)
    }

    /// Whether a revision has chunks in a region, in either container.
    fn had_chunks(&self, revision: Option<BlobId>, path: &str) -> Result<bool> {
        let Some(revision) = revision else {
            return Ok(false);
        };
        let manifest = self.manifest(revision)?;
        let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
        for extension in ["mca", "pump"] {
            if let Some(&id) = manifest.regions.get(&format!("{stem}.{extension}"))
                && !self.index(id)?.slots.is_empty()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // An overlay masks entire region files, never individual missing slots.
    // The engine eagerly copied level metadata, so those files are authoritative.
    pub(crate) fn stage_tree(
        &self,
        root: &Path,
        parent: Option<BlobId>,
        base: Option<&Manifest>,
        placements: Option<BTreeMap<String, Placement>>,
    ) -> Result<Prepared> {
        let intake = if parent.is_none() {
            region::Intake::Import
        } else if base.is_some() {
            region::Intake::Overlay
        } else {
            region::Intake::Writable
        };
        self.stage_with(root, parent, base, placements, intake)
    }

    fn stage_with(
        &self,
        root: &Path,
        parent: Option<BlobId>,
        base: Option<&Manifest>,
        placements: Option<BTreeMap<String, Placement>>,
        intake: region::Intake,
    ) -> Result<Prepared> {
        let mut tree = Tree::default();
        tree.walk(root, "", None)?;
        if tree.files.contains_key(".atoll-base") != base.is_some() {
            return Err(invalid(
                ".atoll-base",
                "partial overlay requires a verified base",
            ));
        }
        if !tree.files.contains_key("level.dat") {
            return Err(invalid("level.dat", "missing level metadata"));
        }
        let mut remaining = MAX_EXPANDED_WORLD;
        let foreign = parent.is_none();
        let mut skipped = Vec::new();
        let (bytes, level) = read_nbt(root, "level.dat", &mut remaining)?;
        let bytes = own_items(foreign, "level.dat", bytes, &level, &mut skipped)?;
        let (data_version, name) =
            chunk::level_version(&level).map_err(|source| WorldError::Nbt {
                path: "level.dat".into(),
                source,
            })?;
        let blobs = self.store.blobs();
        let mut files = BTreeMap::from([("level.dat".into(), blobs.put(&bytes)?)]);
        let mut settled = false;
        let mut dimensions = base.map(|m| m.dimensions.clone()).unwrap_or_default();
        let mut regions = base.map(|m| m.regions.clone()).unwrap_or_default();
        let mut sidecars: BTreeSet<_> = tree
            .files
            .keys()
            .filter(|p| p.ends_with(".mcc"))
            .cloned()
            .collect();
        for dir in &tree.directories {
            if let Some((prefix, _)) = channel(dir) {
                let id = dimension(prefix)?;
                if let Some(previous) = dimensions.insert(id, prefix.to_owned())
                    && previous != prefix
                {
                    return Err(invalid(dir, "ambiguous dimension layout"));
                }
            }
        }
        dimensions.entry(OVERWORLD.into()).or_insert_with(|| {
            if tree.directories.contains("dimensions/minecraft/overworld") {
                "dimensions/minecraft/overworld".into()
            } else {
                String::new()
            }
        });
        let mut void = BTreeSet::new();
        let mut terrain = Vec::new();
        for (path, &length) in &tree.files {
            if world_data(path) {
                let (mut bytes, mut nbt) = read_nbt(root, path, &mut remaining)?;
                let error = |source| WorldError::Nbt {
                    path: path.clone(),
                    source,
                };
                // In file order the root settings precede Paper's overworld
                // copy. Like the engine, use the first one with a seed.
                if foreign
                    && !settled
                    && matches!(path.as_str(), GENERATOR_SETTINGS | OVERWORLD_SETTINGS)
                {
                    let before = nbt.len();
                    settled = chunk::complete_generator(&mut nbt).map_err(error)?;
                    if settled && (nbt.len() != before || !bytes.starts_with(&[0x1f, 0x8b])) {
                        bytes = gzip(&nbt)?;
                    }
                } else {
                    chunk::validate_nbt(&nbt).map_err(error)?;
                }
                if path == GENERATOR_SETTINGS {
                    void = chunk::void_dimensions(&nbt).unwrap_or_default();
                }
                let bytes = own_items(foreign, path, bytes, &nbt, &mut skipped)?;
                files.insert(path.clone(), blobs.put(&bytes)?);
            } else if path.ends_with(".mca") || path.ends_with(".pump") || path.ends_with(".linear")
            {
                let mut index = parse_region(path, parent.is_some())?;
                if index.kind == ChunkKind::Poi && length == 0 && base.is_some() {
                    regions.remove(path);
                    continue;
                }
                let other = if index.native { "mca" } else { "pump" };
                if regions.contains_key(&format!(
                    "{}.{other}",
                    path.trim_end_matches(if index.native { ".pump" } else { ".mca" })
                )) {
                    return Err(invalid(path, "mixed native and Anvil region"));
                }
                if length == 0 && foreign {
                    skipped.push(Skipped {
                        path: path.clone(),
                        reason: SkipReason::EmptyRegion,
                    });
                    continue;
                }
                let contents = index.read(
                    root,
                    path,
                    data_version,
                    blobs,
                    &mut remaining,
                    &mut sidecars,
                    intake,
                )?;
                if contents.reduced {
                    skipped.push(identities(path));
                }
                let name = match path.strip_suffix(".mca") {
                    Some(stem) if index.native => format!("{stem}.pump"),
                    _ => path.clone(),
                };
                if intake == region::Intake::Writable && regions.contains_key(&name) {
                    return Err(invalid(path, "mixed native and Anvil region"));
                }
                if intake == region::Intake::Writable && index.slots.is_empty() {
                    // A header alone cannot replace saved terrain. Entities
                    // and points of interest can legitimately all disappear.
                    if (length == 0 || index.kind == ChunkKind::Terrain)
                        && self.had_chunks(parent, path)?
                    {
                        return Err(invalid(
                            path,
                            "the region file is empty, but the last revision has chunks there",
                        ));
                    }
                    continue;
                }
                regions.insert(name.clone(), self.put(&index)?);
                if intake == region::Intake::Writable && index.kind == ChunkKind::Terrain {
                    terrain.push((name, index, contents.vacant));
                }
            }
        }
        if foreign && !settled {
            let settings = chunk::generator_settings(&level, data_version).map_err(|source| {
                WorldError::Nbt {
                    path: "level.dat".into(),
                    source,
                }
            })?;
            let bytes = match settings {
                Some(nbt) => {
                    let bytes = gzip(&nbt)?;
                    own_items(true, GENERATOR_SETTINGS, bytes, &nbt, &mut skipped)?
                }
                // No file or seed. Without settings the engine would grow a
                // normal landscape around these chunks.
                None => platform::void_settings()?,
            };
            files.insert(GENERATOR_SETTINGS.into(), blobs.put(&bytes)?);
        }
        terrain.retain(|(_, index, _)| void.contains(&index.dimension));
        for (name, index) in without_distant_void(terrain)? {
            if index.slots.is_empty() {
                regions.remove(&name);
            } else {
                regions.insert(name, self.put(&index)?);
            }
        }
        if let Some(path) = sidecars.first() {
            return Err(invalid(path, "unreferenced external chunk"));
        }
        let (mut metadata, dependencies) = if let Some(parent) = parent {
            (self.metadata(parent)?, self.manifest(parent)?.dependencies)
        } else {
            (
                MapMetadata::for_dimensions(dimensions.keys().cloned()),
                Dependencies::default(),
            )
        };
        for dim in dimensions.keys() {
            metadata.dimensions.entry(dim.clone()).or_default();
        }
        if let Some(placements) = placements {
            metadata.placements = placements;
        }
        let prepared = self.finish(Manifest {
            version: 1,
            parents: parent.into_iter().collect(),
            data_version,
            game_version: name.unwrap_or_else(|| format!("data-{data_version}")),
            generator: None,
            dimensions,
            files,
            regions,
            metadata: self.put(&metadata)?,
            dependencies,
        })?;
        Ok(prepared.with_skipped(skipped))
    }

    /// Check only the spawn column and the generator that would fill it.
    /// A finished chunk stays as it is even in a world with normal terrain.
    pub(crate) fn empty_spawn(&self, revision: BlobId) -> Result<Option<[i32; 3]>> {
        let manifest = self.manifest(revision)?;
        let read = |path: &str, id| {
            let bytes = self.store.blobs().get(id)?;
            if bytes.starts_with(&[0x1f, 0x8b]) {
                region::expand(path, 1, &bytes)
            } else {
                Ok(bytes)
            }
        };
        let Some(&level) = manifest.files.get("level.dat") else {
            return Ok(None);
        };
        let pos @ [x, _, z] =
            chunk::level_spawn(&read("level.dat", level)?).map_err(|source| WorldError::Nbt {
                path: "level.dat".into(),
                source,
            })?;
        // Atoll loads only the Overworld. Pumpkin falls back to it at the
        // same coordinates even when the import contains other dimensions.
        let [cx, cz] = [x, z].map(|v| v.div_euclid(16));
        let terrain = self.lookup(&manifest, OVERWORLD, ChunkKind::Terrain, cx, cz)?;
        if !matches!(terrain, chunk::Chunk::Absent) {
            let error = |source| WorldError::Nbt {
                path: format!("region[{cx},{cz}]"),
                source,
            };
            let data = terrain.into_data().map_err(error)?;
            if data.column_has_block(x, z) {
                return Ok(None);
            }
            if data.spawn_terrain_finished().map_err(error)? {
                return Ok(Some(pos));
            }
        }
        for path in [GENERATOR_SETTINGS, OVERWORLD_SETTINGS] {
            if let Some(&id) = manifest.files.get(path)
                && let Some(air) =
                    chunk::overworld_generates_only_air(&read(path, id)?).map_err(|source| {
                        WorldError::Nbt {
                            path: path.into(),
                            source,
                        }
                    })?
            {
                return Ok(air.then_some(pos));
            }
        }
        Ok(None)
    }

    /// Materialize a complete snapshot in a new private directory. Anvil imports
    /// remain Anvil, and native engine checkpoints remain native. No conversion
    /// runs on a published source. Generator-only manifests require a first save.
    pub fn export(&self, revision: BlobId, destination: &Path) -> Result<()> {
        if destination.try_exists()? || destination.is_symlink() {
            return Err(WorldError::Conflict);
        }
        let m = self.manifest(revision)?;
        if !m.files.contains_key("level.dat") {
            return Err(invalid("level.dat", "generator has not been materialized"));
        }
        self.verify(revision)?;
        self.write_snapshot(&m, destination)
    }

    pub(crate) fn write_snapshot(&self, m: &Manifest, destination: &Path) -> Result<()> {
        let parent = destination
            .parent()
            .ok_or_else(|| invalid("destination", "missing parent"))?;
        let staging = TempDir::new_in(parent)?;
        // Empty dimensions still have a layout. Without a channel directory
        // a second import could silently drop them or move the overworld.
        for (id, prefix) in &m.dimensions {
            if (!prefix.is_empty() && !safe_path(prefix)) || dimension(prefix)? != *id {
                return Err(invalid("dimensions", "invalid stored dimension path"));
            }
            fs::create_dir_all(staging.path().join(prefix).join("region"))?;
        }
        for (path, &id) in &m.files {
            if !safe_path(path) || (path != "level.dat" && !world_data(path)) {
                return Err(invalid("files", "invalid metadata path"));
            }
            let file = staging.path().join(path);
            if let Some(dir) = file.parent() {
                fs::create_dir_all(dir)?;
            }
            File::create_new(file)?.write_all(&self.store.blobs().get(id)?)?;
        }
        for (path, &id) in &m.regions {
            if !safe_path(path) {
                return Err(invalid("regions", "invalid region path"));
            }
            parse_region(path, true)?;
            let file = staging.path().join(path);
            if let Some(dir) = file.parent() {
                fs::create_dir_all(dir)?;
            }
            self.index(id)?.export(self.store.blobs(), &file)?;
        }
        fs::rename(staging.path(), destination)?;
        Ok(())
    }
}

/// Chunks between the last block of a void world and the first empty chunk
/// that a save leaves out. The light of a block ends in the next chunk, and a
/// new void world may have a stone platform next to the origin.
const VOID_MARGIN: i32 = 4;

/// Take out the empty chunks that a builder only flew past. The generator
/// makes them again, and a match can load only a limited number of chunks.
/// Returns the regions that changed.
fn without_distant_void(
    mut regions: Vec<(String, RegionIndex, BTreeSet<u16>)>,
) -> Result<Vec<(String, RegionIndex)>> {
    let mut built = HashSet::new();
    let mut empty = Vec::new();
    for (at, (_, index, vacant)) in regions.iter().enumerate() {
        let dimension = index.dimension.as_str();
        built.insert((dimension, [0, 0]));
        for &slot in index.slots.keys() {
            let position = index.coordinates(slot)?;
            if vacant.contains(&slot) {
                empty.push((at, slot, dimension, position));
            } else {
                built.insert((dimension, position));
            }
        }
    }
    let margin = -VOID_MARGIN..=VOID_MARGIN;
    let distant: Vec<_> = empty
        .into_iter()
        .filter(|&(_, _, dimension, [x, z])| {
            !margin.clone().any(|dx| {
                margin.clone().any(|dz| {
                    built.contains(&(dimension, [x.saturating_add(dx), z.saturating_add(dz)]))
                })
            })
        })
        .map(|(at, slot, ..)| (at, slot))
        .collect();
    drop(built);
    let mut changed = BTreeSet::new();
    for (at, slot) in distant {
        regions[at].1.slots.remove(&slot);
        changed.insert(at);
    }
    Ok(regions
        .into_iter()
        .enumerate()
        .filter(|(at, _)| changed.contains(at))
        .map(|(_, (name, index, _))| (name, index))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_upload_contains_only_world_data_and_regions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let expected = [
            "data/minecraft/world_gen_settings.dat",
            "dimensions/minecraft/overworld/entities/r.0.0.mca",
            "level.dat",
            "region/c.0.0.mcc",
            "region/r.0.0.mca",
        ];
        for path in expected.into_iter().chain([
            "players/data/player.dat",
            "atoll-edit/record",
            "server.properties",
            "session.lock",
        ]) {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, b"record")?;
        }
        let archive = anvil_archive(root)?;
        let zip = zip::ZipArchive::new(archive.reopen()?)?;
        let mut names = zip
            .file_names()
            .collect::<zip::result::ZipResult<Vec<_>>>()?;
        names.sort_unstable();
        assert_eq!(names, expected);
        fs::write(root.join("region/r.1.0.pump"), b"unconverted")?;
        assert!(anvil_archive(root).is_err());
        Ok(())
    }

    /// A world with one chunk at 3, 5 that holds `count` empty tags.
    fn filled(root: &Path, count: u32) -> Result<()> {
        let mut nbt = b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
        nbt.extend(b"\x08\0\x06Status\0\x0eminecraft:full\x09\0\x04pile\x01");
        nbt.extend(count.to_be_bytes());
        nbt.resize(nbt.len() + count as usize, 0);
        nbt.push(0);
        let payload = gzip(&nbt)?;
        let mut region = vec![0; 8192];
        let slot = 4 * (3 + 32 * 5);
        let sectors = (payload.len() + 5).div_ceil(4096);
        region[slot..slot + 4].copy_from_slice(&[0, 0, 2, sectors as u8]);
        region.extend((payload.len() as u32 + 1).to_be_bytes());
        region.push(1);
        region.extend(payload);
        region.resize(8192 + sectors * 4096, 0);
        fs::create_dir_all(root.join("region"))?;
        fs::write(root.join("region/r.0.0.mca"), region)?;
        fs::write(
            root.join("level.dat"),
            b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
        )?;
        Ok(())
    }

    /// A region 0, 0 of uncompressed chunks that need one sector each.
    fn region(chunks: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut region = vec![0; 8192];
        for (at, (slot, nbt)) in chunks.iter().enumerate() {
            let entry = 4 * usize::from(*slot);
            region[entry..entry + 4].copy_from_slice(&[0, 0, 2 + at as u8, 1]);
            region.extend((nbt.len() as u32 + 1).to_be_bytes());
            region.push(3);
            region.extend(nbt);
            region.resize(8192 + 4096 * (at + 1), 0);
        }
        region
    }

    #[test]
    fn the_spawn_check_ignores_floors_in_unloaded_dimensions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let source = temp.path().join("source");
        let mut stone = b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
        stone.extend(b"\x08\0\x06status\0\x0eminecraft:full");
        stone.extend(b"\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\x04");
        stone.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
        stone.extend(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0");
        let floor = region(&[(0, stone)]);
        for (dir, dimension) in [
            ("DIM-1", "minecraft:the_nether"),
            ("DIM1", "minecraft:the_end"),
        ] {
            let folder = source.join(dir).join("region");
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("r.0.0.mca"), &floor)?;
            let mut level = b"\x0a\0\0\x0a\0\x04Data\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
            level.extend(b"\x0a\0\x05spawn\x08\0\x09dimension");
            level.extend((dimension.len() as u16).to_be_bytes());
            level.extend(dimension.as_bytes());
            level.extend(b"\x0b\0\x03pos\0\0\0\x03");
            let spawn = [3_i32, 80, 5];
            for axis in spawn {
                level.extend(axis.to_be_bytes());
            }
            level.extend([0; 3]);
            fs::write(source.join("level.dat"), gzip(&level)?)?;
            let revision = maps.stage_directory(&source)?.id();
            let saved = maps.chunk(revision, dimension, ChunkKind::Terrain, 0, 0)?;
            assert!(saved.into_data().unwrap().column_has_block(3, 5));
            assert_eq!(maps.empty_spawn(revision)?, Some(spawn));
        }
        Ok(())
    }

    /// An import with the default spawn and the settings up to the generator type.
    fn spawn_settings_prefix(source: &Path) -> Result<Vec<u8>> {
        fs::create_dir_all(source.join("data/minecraft"))?;
        fs::write(
            source.join("level.dat"),
            b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\0",
        )?;
        let mut start = b"\x0a\0\0\x04\0\x04seed\0\0\0\0\0\0\0\x07".to_vec();
        start.extend(b"\x0a\0\x0adimensions\x0a\0\x13minecraft:overworld");
        start.extend(b"\x08\0\x04type\0\x13minecraft:overworld");
        start.extend(b"\x0a\0\x09generator\x08\0\x04type");
        Ok(start)
    }

    #[test]
    fn the_spawn_check_looks_in_the_exact_column_and_allows_new_terrain() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let mut platform = crate::Platform {
            blocks: vec![crate::Cuboid {
                min: [-17, 12, 34],
                max: [-17, 12, 34],
                block: "minecraft:stone",
            }],
            metadata: MapMetadata::default(),
            spawn: [-17, 83, 34],
        };
        assert_eq!(
            maps.empty_spawn(maps.stage_platform(&platform)?.id())?,
            None
        );
        platform.spawn[0] -= 1;
        assert_eq!(
            maps.empty_spawn(maps.stage_platform(&platform)?.id())?,
            Some(platform.spawn)
        );

        let source = temp.path().join("source");
        let mut noise = spawn_settings_prefix(&source)?;
        noise.extend(b"\0\x0fminecraft:noise\0\0\0\0");
        fs::write(source.join(GENERATOR_SETTINGS), gzip(&noise)?)?;
        assert_eq!(maps.empty_spawn(maps.stage_directory(&source)?.id())?, None);

        // The engine resumes at the retrogen target. A finished chunk
        // cannot rely on its noise generator to fill the empty column.
        fs::create_dir_all(source.join("region"))?;
        for (version, key) in [(4671_i32, "below_zero_retrogen"), (5141, "retrogen")] {
            for (target, warning) in [("full", Some([0, 200, 0])), ("biomes", None)] {
                let mut terrain = b"\x0a\0\0\x03\0\x0bDataVersion".to_vec();
                terrain.extend(version.to_be_bytes());
                terrain.extend(b"\x08\0\x06status\0\x16minecraft:noise_biomes\x0a");
                terrain.extend((key.len() as u16).to_be_bytes());
                terrain.extend(key.as_bytes());
                terrain.extend(b"\x08\0\x0dtarget_status");
                terrain.extend((target.len() as u16).to_be_bytes());
                terrain.extend(target.as_bytes());
                terrain.extend([0, 0]);
                fs::write(source.join("region/r.0.0.mca"), region(&[(0, terrain)]))?;
                assert_eq!(
                    maps.empty_spawn(maps.stage_directory(&source)?.id())?,
                    warning
                );
            }
        }
        Ok(())
    }

    #[test]
    fn the_spawn_check_follows_flat_layer_heights_and_air_blocks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let source = temp.path().join("source");
        // A flat world can have the plains biome but no ground at all.
        let mut plains = spawn_settings_prefix(&source)?;
        plains
            .extend(b"\0\x0eminecraft:flat\x0a\0\x08settings\x08\0\x05biome\0\x10minecraft:plains");
        plains.extend(b"\x09\0\x06layers\x0a");
        let check = |layers: &[(&str, Option<i32>)]| -> Result<Option<[i32; 3]>> {
            let mut settings = plains.clone();
            settings.extend((layers.len() as i32).to_be_bytes());
            for &(block, height) in layers {
                settings.extend(b"\x08\0\x05block");
                settings.extend((block.len() as u16).to_be_bytes());
                settings.extend(block.as_bytes());
                if let Some(height) = height {
                    settings.extend(b"\x03\0\x06height");
                    settings.extend(height.to_be_bytes());
                }
                settings.push(0);
            }
            settings.extend([0; 5]);
            assert!(chunk::void_dimensions(&settings).unwrap().is_empty());
            fs::write(source.join(GENERATOR_SETTINGS), gzip(&settings)?)?;
            maps.empty_spawn(maps.stage_directory(&source)?.id())
        };
        let warning = Some([0, 200, 0]);
        assert_eq!(check(&[])?, warning);
        assert_eq!(check(&[("minecraft:stone", Some(0))])?, warning);
        assert_eq!(check(&[("minecraft:cave_air", Some(1))])?, warning);
        assert_eq!(check(&[("void_air", None), ("stone", Some(-1))])?, warning);
        assert_eq!(check(&[("unknown:block", None)])?, warning);
        assert_eq!(check(&[("air", Some(384)), ("stone", None)])?, warning);
        assert_eq!(check(&[("air", Some(383)), ("stone", None)])?, None);
        Ok(())
    }

    #[test]
    fn a_save_leaves_out_what_a_builder_only_flew_past() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let platform = maps.stage_platform(&crate::Platform {
            blocks: vec![crate::Cuboid {
                min: [0, 63, 0],
                max: [0, 63, 0],
                block: "minecraft:stone",
            }],
            metadata: MapMetadata::default(),
            spawn: [0, 64, 0],
        })?;
        let files = maps.manifest(platform.id())?.files;
        let world = temp.path().join("world");
        for name in ["level.dat", GENERATOR_SETTINGS] {
            let file = world.join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, maps.store.blobs().get(files[name])?)?;
        }
        // One section at Y 64 with one block and one biome.
        let chunk = |block: &str, biome: &str| {
            let mut nbt = b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
            nbt.extend(b"\x08\0\x06Status\0\x0eminecraft:full");
            nbt.extend(b"\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\x04");
            nbt.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01\x08\0\x04Name");
            nbt.extend((block.len() as u16).to_be_bytes());
            nbt.extend(block.as_bytes());
            nbt.extend(b"\0\0\x0a\0\x06biomes\x09\0\x07palette\x08\0\0\0\x01");
            nbt.extend((biome.len() as u16).to_be_bytes());
            nbt.extend(biome.as_bytes());
            nbt.extend([0; 3]);
            nbt
        };
        // A flight from west to east, five chunks south of the origin, past
        // a chunk with another biome and one with blocks.
        let row: Vec<_> = (0..32)
            .map(|x| {
                let nbt = match x {
                    0 => chunk("minecraft:air", "minecraft:desert"),
                    20 => chunk("minecraft:stone", "minecraft:the_void"),
                    _ => chunk("minecraft:air", "minecraft:the_void"),
                };
                (5 * 32 + x, nbt)
            })
            .collect();
        for folder in ["region", "entities"] {
            fs::create_dir_all(world.join(folder))?;
        }
        fs::write(world.join("region/r.0.0.mca"), region(&row))?;
        let none =
            b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15\x09\0\x08Entities\x0a\0\0\0\0\0".to_vec();
        let entities: Vec<_> = (0..32).map(|x| (5 * 32 + x, none.clone())).collect();
        fs::write(world.join("entities/r.0.0.mca"), region(&entities))?;
        let parent = Some(platform.id());
        let kept = || -> Result<Vec<i32>> {
            let saved = maps.stage_tree(&world, parent, None, None)?.id();
            assert_eq!(maps.manifest(saved)?.regions.len(), 1, "empty entity lists");
            let mut kept = Vec::new();
            for x in 0..32 {
                match maps.chunk(saved, OVERWORLD, ChunkKind::Terrain, x, 5)? {
                    chunk::Chunk::Absent => {}
                    found => {
                        found.into_data().unwrap();
                        kept.push(x);
                    }
                }
            }
            Ok(kept)
        };
        assert_eq!(kept()?, (0..=4).chain(16..=24).collect::<Vec<_>>());
        // Another generator would put a landscape where the chunks were.
        fs::remove_file(world.join(GENERATOR_SETTINGS))?;
        assert_eq!(kept()?, (0..32).collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn a_crowded_chunk_can_be_saved_and_recovered_and_an_overfull_one_is_named() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let world = temp.path().join("world");
        filled(&world, 600_000)?;
        // An upload may not need that much memory for a single chunk.
        let error = maps.stage_directory(&world).err().unwrap();
        assert_eq!(error.chunk(), Some([3, 5]), "{error}");
        // The intake of a recovered world, and then a save in Build.
        let recovery = region::Intake::Recovery;
        let first = maps.stage_foreign(&world, recovery)?.id();
        let saved = maps.stage_tree(&world, Some(first), None, None)?.id();
        for revision in [first, saved] {
            maps.chunk(revision, OVERWORLD, ChunkKind::Terrain, 3, 5)?
                .into_data()
                .unwrap();
        }
        filled(&world, 2_500_000)?;
        for intake in [
            maps.stage_foreign(&world, recovery),
            maps.stage_tree(&world, Some(first), None, None),
        ] {
            let error = intake.err().unwrap();
            assert_eq!(error.chunk(), Some([3, 5]), "{error}");
            let error = atoll_types::ApiError::from(error);
            assert!(error.message.contains("chunk 3, 5"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn an_empty_region_file_is_skipped_unless_chunks_would_vanish() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(temp.path().join("store"))?);
        let world = temp.path().join("world");
        filled(&world, 1)?;
        // What a full disk leaves behind.
        fs::write(world.join("region/r.1.0.mca"), b"")?;
        let import = maps.stage_directory(&world)?;
        // An import cannot know whether something was in the file, so it says so.
        assert_eq!(
            import.skipped(),
            [Skipped {
                path: "region/r.1.0.mca".into(),
                reason: SkipReason::EmptyRegion,
            }]
        );
        let first = import.id();
        let saved = maps.stage_tree(&world, Some(first), None, None)?.id();
        for revision in [first, saved] {
            maps.chunk(revision, OVERWORLD, ChunkKind::Terrain, 3, 5)?
                .into_data()
                .unwrap();
        }
        fs::write(world.join("region/r.0.0.mca"), b"")?;
        let error = maps.stage_tree(&world, Some(saved), None, None);
        let Err(WorldError::Invalid { path, .. }) = error else {
            panic!("a save dropped the chunks of the last revision");
        };
        assert_eq!(path, "region/r.0.0.mca");
        Ok(())
    }

    #[test]
    fn managed_saves_outlive_the_map_upload_size_limit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        // A sparse file exercises the accounting without hashing a large save.
        File::create(temp.path().join("region"))?.set_len(MAX_BYTES + 1)?;
        assert!(Tree::default().walk(temp.path(), "", None).is_err());
        let mut saved = Tree {
            managed_save: true,
            ..Tree::default()
        };
        saved.walk(temp.path(), "", None)?;
        assert!(saved.files.is_empty() && saved.directories.is_empty());
        Ok(())
    }
}
