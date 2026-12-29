//! Map immutable inputs into an instance-owned root before Pumpkin sees a path.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use pumpkin_config::chunk::{AnvilChunkConfig, ChunkCompression, ChunkConfig, Compression};
use pumpkin_util::world_seed::Seed;
use pumpkin_world::{
    chunk::io::converter::{convert_world, force_upgrade_world, requires_conversion},
    level::{MissingChunkPolicy as LevelPolicy, StoragePolicy},
    world_info::{anvil::AnvilLevelInfo, data_files::migrate_legacy_forced_chunks},
};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::{
    EngineError,
    checkpoint::{Draft, Writer, copy_tree, digest, digest_unless},
    instance,
    lighting::{Coverage, validate_snapshot},
    lobby::platform,
    setup_error,
};

/// Persistence of one world's changes.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum StorageMode {
    /// Discard the private working directory at shutdown.
    ReadOnly,
    /// Read missing files from an immutable source and persist changes separately.
    CopyOnWrite,
    /// Persist directly in the selected directory.
    #[default]
    Writable,
}

/// How normal load tickets handle absent terrain.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum MissingChunkPolicy {
    /// Run the world's selected generator.
    #[default]
    Generate,
    /// Return initialized air without starting a generator.
    #[serde(alias = "void")]
    Empty,
    /// Refuse the request.
    Reject,
}

impl From<MissingChunkPolicy> for LevelPolicy {
    fn from(value: MissingChunkPolicy) -> Self {
        match value {
            MissingChunkPolicy::Generate => Self::Generate,
            MissingChunkPolicy::Empty => Self::Empty,
            MissingChunkPolicy::Reject => Self::Reject,
        }
    }
}

/// World storage settings for the Rust host and `[server.storage]`.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Defaults to a writable world.
    pub mode: StorageMode,
    /// Published world containing level.dat. Never used as a write target.
    pub source: Option<PathBuf>,
    /// Persistent world or overlay. Defaults to the instance's world directory.
    pub directory: Option<PathBuf>,
    /// Import source into a new writable world and explicitly convert that copy.
    pub convert: bool,
    /// Supplied ownership epoch. Defaults to the next persisted generation.
    pub writer_generation: Option<u64>,
    /// Policy for terrain outside saved regions.
    pub missing_chunks: MissingChunkPolicy,
    /// Seconds between checkpoints of a writable world while it runs. Zero
    /// leaves only the final checkpoint of a drain. Backups hold the world as
    /// of its last checkpoint.
    pub checkpoint_seconds: u32,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            mode: StorageMode::default(),
            source: None,
            directory: None,
            convert: false,
            writer_generation: None,
            missing_chunks: MissingChunkPolicy::default(),
            checkpoint_seconds: 15 * 60,
        }
    }
}

pub(crate) struct Storage {
    pub root: PathBuf,
    pub policy: StoragePolicy,
    /// Shared with a checkpoint that is still being verified.
    pub writer: Option<Arc<Writer>>,
    _instance: Option<File>,
    #[cfg(unix)]
    _source: Option<File>,
    scratch: Option<TempDir>,
}

/// An overlay is only valid together with the exact base it was made from.
fn check_base(root: &Path, base: &Path, stop: &dyn Fn() -> bool) -> Result<(), EngineError> {
    let binding = fs::read_to_string(root.join(".atoll-base"))?;
    if digest_unless(base, stop)?.to_hex().as_str() != binding {
        return Err(EngineError::Checkpoint("immutable base changed".into()));
    }
    Ok(())
}

/// What a checkpoint beside the running world needs, without holding on to the
/// storage itself: a shutdown must be able to take that over at any time.
pub(crate) struct Background {
    writer: Arc<Writer>,
    root: PathBuf,
    base: Option<PathBuf>,
}

impl Background {
    pub(crate) fn draft(&self) -> Result<Draft, EngineError> {
        self.writer.draft()
    }

    pub(crate) fn refresh(&self, draft: &mut Draft) -> Result<(), EngineError> {
        self.writer.refresh(draft)
    }

    pub(crate) fn settle(
        &self,
        draft: &mut Draft,
        limit: u64,
        budget: Duration,
    ) -> Result<u64, EngineError> {
        self.writer.settle(draft, limit, budget)
    }

    pub(crate) fn seal(&self, draft: Draft) -> Result<crate::SaveOutcome, EngineError> {
        if let Some(base) = &self.base {
            let number = draft.number;
            let checked = check_base(&self.root, base, &|| self.writer.is_superseded(number));
            if let Err(error) = checked {
                draft.remove();
                return Err(error);
            }
        }
        self.writer.seal(draft)
    }
}

impl Storage {
    pub(crate) fn background(&self) -> Option<Background> {
        Some(Background {
            writer: Arc::clone(self.writer.as_ref()?),
            root: self.root.clone(),
            base: self.policy.base().map(Into::into),
        })
    }

    pub(crate) fn publish(&self) -> Result<crate::SaveOutcome, EngineError> {
        let Some(writer) = &self.writer else {
            return Ok(crate::SaveOutcome::Discarded);
        };
        if let Some(base) = self.policy.base() {
            check_base(&self.root, base, &|| false)?;
        }
        writer.publish()
    }

    pub(crate) fn finish(self, save_chunks: bool) -> Result<crate::SaveOutcome, EngineError> {
        if let Some(scratch) = self.scratch {
            scratch.close()?;
            return Ok(crate::SaveOutcome::Discarded);
        }
        if !save_chunks {
            return Ok(crate::SaveOutcome::Discarded);
        }
        self.publish()
    }
}

impl StorageConfig {
    /// Time between checkpoints of a running world, if it takes any.
    pub(crate) fn checkpoint_interval(&self) -> Option<Duration> {
        (self.mode != StorageMode::ReadOnly && self.checkpoint_seconds > 0)
            .then(|| Duration::from_secs(self.checkpoint_seconds.into()))
    }

    pub(crate) fn validate(&self) -> Result<(), EngineError> {
        let readonly = self.mode == StorageMode::ReadOnly;
        match (self.mode, self.source.is_some(), self.convert) {
            (StorageMode::ReadOnly, false, false)
                if self.missing_chunks == MissingChunkPolicy::Empty => {}
            (StorageMode::Writable, false, false)
            | (StorageMode::Writable, true, true)
            | (StorageMode::ReadOnly | StorageMode::CopyOnWrite, true, false) => {}
            _ => {
                return Err(EngineError::InvalidConfig(
                    "read-only requires a source or empty terrain, copy-on-write requires a source, conversion requires a source and a new writable copy",
                ));
            }
        }
        if readonly && (self.directory.is_some() || self.writer_generation.is_some()) {
            return Err(EngineError::InvalidConfig(
                "read-only storage has no persistent writer or directory",
            ));
        }
        Ok(())
    }

    /// A map is served in place, without a writer, scratch copy, instance lock
    /// file or generated metadata. Region fallback uses a private, absent upper
    /// path. It must never mask base files. A world without any chunk is
    /// replaced by a temporary one with a platform under the spawn.
    pub(crate) fn open_static(
        &self,
        instance_root: &Path,
        spawn: [i32; 3],
        seed: Seed,
    ) -> Result<Storage, EngineError> {
        self.validate()?;
        let root = resolve(instance_root)?.join(".atoll-static");
        if root.try_exists()? || root.is_symlink() {
            return Err(EngineError::InvalidConfig(
                "unexpected static world overlay",
            ));
        }
        validate_tree(&instance_root.join("data"), false)?;
        let mut base = self.source.as_ref().map(fs::canonicalize).transpose()?;
        let mut mapless = base.is_none();
        #[cfg(unix)]
        let lock = base
            .as_deref()
            .map(|path| instance::lock_world(path, true))
            .transpose()?;
        if let Some(source) = &base {
            validate_tree(source, true)?;
            if !source.join("level.dat").is_file() || source.join(".atoll-base").try_exists()? {
                return Err(EngineError::InvalidConfig(
                    "lobby requires a complete native map snapshot",
                ));
            }
            check_format(source)?;
            let coverage = validate_snapshot(source, spawn)?;
            if coverage != Coverage::Spawn && self.missing_chunks == MissingChunkPolicy::Reject {
                return Err(EngineError::InvalidConfig(
                    "lobby spawn chunk is missing from the snapshot",
                ));
            }
            mapless = coverage == Coverage::Empty;
        }
        let mut scratch = None;
        if mapless {
            let parent = resolve(instance_root)?;
            let data = resolve(&instance_root.join("data"))?;
            if base
                .as_ref()
                .is_some_and(|base| parent.starts_with(base) || overlaps(&data, base))
            {
                return Err(EngineError::InvalidConfig(
                    "world source and writable paths must be disjoint",
                ));
            }
            fs::create_dir_all(&parent)?;
            let world = tempfile::Builder::new()
                .prefix(".atoll-platform-")
                .tempdir_in(parent)?;
            if let Some(source) = &base {
                copy_tree(source, world.path(), true)?;
            }
            platform::publish(world.path(), seed, spawn)?;
            base = Some(world.path().to_owned());
            scratch = Some(world);
        }
        Ok(Storage {
            root,
            policy: StoragePolicy::Managed { base },
            writer: None,
            _instance: None,
            #[cfg(unix)]
            _source: lock,
            scratch,
        })
    }

    #[cfg(test)]
    fn open(&self, instance_root: &Path) -> Result<Storage, EngineError> {
        self.open_with_format(instance_root, &ChunkConfig::Pump)
    }

    pub(crate) fn open_with_format(
        &self,
        instance_root: &Path,
        format: &ChunkConfig,
    ) -> Result<Storage, EngineError> {
        self.validate()?;
        let readonly = self.mode == StorageMode::ReadOnly;

        // Resolve existing ancestors before creating even a lock file. A base
        // reached via a symlink must be protected just like its canonical path.
        let instance_root = resolve(instance_root)?;
        let access_lists = instance_root.join("data");
        let data = resolve(&access_lists)?;
        let target = resolve(
            &self
                .directory
                .clone()
                .unwrap_or_else(|| instance_root.join("world")),
        )?;
        let source = self.source.as_ref().map(fs::canonicalize).transpose()?;
        if source.as_ref().is_some_and(|base| {
            instance_root.starts_with(base)
                || overlaps(&data, base)
                || (!readonly && overlaps(&target, base))
        }) || (!readonly && (instance_root.starts_with(&target) || overlaps(&data, &target)))
        {
            return Err(EngineError::InvalidConfig(
                "world source and writable paths must be disjoint",
            ));
        }
        validate_tree(&access_lists, false)?;
        validate_tree(&instance_root.join(".atoll.lock"), false)?;
        let instance = instance::lock(&instance_root)?;
        #[cfg(unix)]
        let source_lock = source
            .as_deref()
            .map(|path| instance::lock_world(path, true))
            .transpose()?;
        let scratch = readonly
            .then(|| TempDir::new_in(&instance_root))
            .transpose()?;
        let root = scratch
            .as_ref()
            .map_or(target, |temp| temp.path().to_owned());
        validate_tree(&root, true)?;
        if let Some(base) = &source {
            validate_tree(base, true)?;
            if base.join(".atoll-base").try_exists()? {
                return Err(EngineError::InvalidConfig(
                    "source must be a complete world, not a partial overlay",
                ));
            }
            if !self.convert {
                check_format(base)?;
            }
        }
        let writer = if readonly {
            None
        } else {
            Some(Arc::new(Writer::acquire(&root, self.writer_generation)?))
        };

        let binding = root.join(".atoll-base");
        let base = if cfg!(feature = "world-write") && self.convert {
            if let Some(source) = &source {
                import(source, &root, format)?;
            }
            None
        } else if let Some(source) = source {
            // Small level metadata and datapacks are private from the outset.
            // Region, entity, POI and player files are resolved on demand.
            if !cfg!(feature = "world-write") || readonly {
                copy_tree(&source, &root, true)?;
            } else {
                let identity = digest(&source)?.to_hex();
                if binding.try_exists()? {
                    if fs::read_to_string(&binding)? != identity.as_str() {
                        return Err(EngineError::InvalidConfig(
                            "overlay belongs to another base",
                        ));
                    }
                } else {
                    require_empty(&root)?;
                    copy_tree(&source, &root, true)?;
                    fs::write(&binding, identity.as_bytes())?;
                }
            }
            Some(source)
        } else {
            if binding.try_exists()? {
                return Err(EngineError::InvalidConfig(
                    "an overlay must be opened with its base",
                ));
            }
            None
        };
        if root.join("level.dat").try_exists()? {
            check_format_for(&root, format)?;
        }
        Ok(Storage {
            root,
            policy: StoragePolicy::Managed { base },
            writer,
            _instance: Some(instance),
            #[cfg(unix)]
            _source: source_lock,
            scratch,
        })
    }
}

fn require_empty(root: &Path) -> Result<(), EngineError> {
    for entry in fs::read_dir(root)? {
        if entry?.file_name() != ".atoll" {
            return Err(EngineError::InvalidConfig(
                "import or new overlay requires an empty directory",
            ));
        }
    }
    Ok(())
}

pub(crate) fn build_format() -> ChunkConfig {
    ChunkConfig::Anvil(AnvilChunkConfig {
        compression: ChunkCompression {
            algorithm: Compression::ZLib,
            ..Default::default()
        },
    })
}

/// Copy a stopped Build world's files for local recovery. Exclude ownership
/// and checkpoint history and convert older native regions only on the copy.
pub fn copy_build_world(source: &Path) -> Result<TempDir, EngineError> {
    // A slash at the end would make the checks below follow a linked folder.
    let source: &Path = &source.components().collect::<PathBuf>();
    if fs::symlink_metadata(source)?.is_symlink() {
        return Err(EngineError::InvalidConfig(
            "recovery requires the world folder itself instead of a link",
        ));
    }
    #[cfg(unix)]
    let _lease = instance::lock_world(source, true)?;
    #[cfg(not(unix))]
    let _lease = {
        let file = File::open(source.join(".atoll/.atoll.lock"))?;
        file.try_lock_shared()
            .map_err(|_| EngineError::AlreadyRunning)?;
        file
    };
    validate_tree(source, true)?;
    if !source.join("level.dat").is_file() || source.join(".atoll-base").try_exists()? {
        return Err(EngineError::InvalidConfig(
            "recovery requires a complete Build world",
        ));
    }
    let copy = TempDir::new()?;
    if fs::canonicalize(copy.path())?.starts_with(fs::canonicalize(source)?) {
        return Err(EngineError::InvalidConfig(
            "temporary directory is inside the world",
        ));
    }
    copy_tree(source, copy.path(), false)?;
    if digest(source)? != digest(copy.path())? {
        return Err(EngineError::Checkpoint(
            "the world changed while copying".into(),
        ));
    }
    let format = build_format();
    match check_format_for(copy.path(), &format) {
        Ok(()) => {}
        Err(EngineError::ConversionRequired) => {
            // Refuse a mixed or incomplete source instead of merging regions.
            check_format(copy.path())?;
            convert_world(copy.path(), &format, true).map_err(setup_error)?;
            check_format_for(copy.path(), &format)?;
        }
        Err(error) => return Err(error),
    }
    Ok(copy)
}

fn import(source: &Path, root: &Path, format: &ChunkConfig) -> Result<(), EngineError> {
    require_empty(root)?;
    if !source.join("level.dat").is_file() {
        return Err(EngineError::InvalidConfig(
            "import source must contain level.dat",
        ));
    }
    // A failed conversion cannot expose a half-converted map on the next boot.
    let staging = TempDir::new_in(root.join(".atoll"))?;
    copy_tree(source, staging.path(), false)?;
    let anvil = match format {
        ChunkConfig::Anvil(config) => config.clone(),
        _ => AnvilChunkConfig::default(),
    };
    force_upgrade_world(staging.path(), &anvil).map_err(setup_error)?;
    convert_world(staging.path(), format, true).map_err(setup_error)?;
    for directory in dimensions(staging.path())? {
        migrate_legacy_forced_chunks(&directory).map_err(setup_error)?;
    }
    check_format_for(staging.path(), format)?;
    for entry in fs::read_dir(staging.path())? {
        let entry = entry?;
        if entry.file_name() != "level.dat" {
            fs::rename(entry.path(), root.join(entry.file_name()))?;
        }
    }
    fs::rename(staging.path().join("level.dat"), root.join("level.dat"))?;
    Ok(())
}

pub(crate) fn check_format(root: &Path) -> Result<(), EngineError> {
    check_format_for(root, &ChunkConfig::Pump)
}

fn check_format_for(root: &Path, format: &ChunkConfig) -> Result<(), EngineError> {
    if AnvilLevelInfo::requires_conversion(root).map_err(setup_error)? {
        return Err(EngineError::ConversionRequired);
    }
    for directory in dimensions(root)? {
        let data = directory.join("data/minecraft");
        if data.join("forced_chunks.dat").try_exists()?
            && !data.join("chunk_tickets.dat").try_exists()?
        {
            return Err(EngineError::ConversionRequired);
        }
        for folder in ["region", "entities"] {
            let child = directory.join(folder);
            if child.try_exists()? && requires_conversion(&child, format).map_err(setup_error)? {
                return Err(EngineError::ConversionRequired);
            }
        }
    }
    Ok(())
}

fn dimensions(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut result = vec![root.to_owned(), root.join("DIM-1"), root.join("DIM1")];
    let dimensions = root.join("dimensions");
    if dimensions.try_exists()? {
        for namespace in fs::read_dir(dimensions)? {
            let namespace = namespace?;
            if namespace.file_type()?.is_dir() {
                for dimension in fs::read_dir(namespace.path())? {
                    let dimension = dimension?;
                    if dimension.file_type()?.is_dir() {
                        result.push(dimension.path());
                    }
                }
            }
        }
    }
    Ok(result)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn resolve(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("empty storage path"));
    }
    let absolute = std::path::absolute(path)?;
    if absolute.try_exists()? {
        return fs::canonicalize(absolute);
    }
    let name = absolute
        .file_name()
        .ok_or_else(|| io::Error::other("invalid storage path"))?;
    let parent = absolute
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    Ok(resolve(parent)?.join(name))
}

// Reject links before mounting a tree. In particular a pre-existing hard link
// in the overlay must not let an in-place region write reach a published file.
pub(crate) fn validate_tree(path: &Path, world: bool) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if world && entry.file_name() == ".atoll" {
                continue;
            }
            validate_tree(&entry.path(), false)?;
        }
    } else {
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
            return Err(io::Error::other(
                "linked files are unsupported in world storage",
            ));
        }
        if !metadata.is_file() {
            return Err(io::Error::other(
                "world storage requires regular files and directories",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    use crate::{Engine, EngineConfig, SaveOutcome};
    use crate::{WorldKind, world};

    type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    #[cfg(unix)]
    #[test]
    fn recovery_refuses_a_linked_world_with_or_without_a_slash() -> Result {
        let temp = tempfile::tempdir()?;
        let world = temp.path().join("world");
        fs::create_dir(&world)?;
        fs::write(world.join("level.dat"), b"")?;
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&world, &link)?;
        for path in [link.clone(), link.join("")] {
            let error = copy_build_world(&path).err().ok_or("a link was followed")?;
            assert!(error.to_string().contains("a link"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn a_platform_is_never_written_into_the_source() -> Result {
        let temp = tempfile::tempdir()?;
        let instance = temp.path().join("server");
        for (source, root) in [
            (temp.path().join("same"), temp.path().join("same")),
            (
                temp.path().join("outer"),
                temp.path().join("outer/a/server"),
            ),
            (instance.join("data/world"), instance),
        ] {
            world::prepare(&source, &Default::default(), WorldKind::Void)?;
            let original = digest(&source)?;
            let options = StorageConfig {
                mode: StorageMode::ReadOnly,
                source: Some(source.clone()),
                missing_chunks: MissingChunkPolicy::Empty,
                ..Default::default()
            };
            assert!(matches!(
                options.open_static(&root, [0, 64, 0], Seed(7)),
                Err(EngineError::InvalidConfig(reason)) if reason.contains("disjoint")
            ));
            assert_eq!(digest(&source)?, original);
        }
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    fn config(data_dir: PathBuf, storage: StorageConfig) -> EngineConfig {
        EngineConfig {
            data_dir,
            storage,
            online_mode: false,
            port: 0,
            ..Default::default()
        }
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incompatible_regions_require_an_explicit_writable_import() -> Result {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("published");
        world::prepare(&source, &Default::default(), WorldKind::Void)?;
        let region = source.join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&region)?;
        fs::write(region.join("r.0.0.mca"), [0; 8192])?;
        let original = digest(&source)?;
        let instance = temp.path().join("server");
        for mode in [StorageMode::ReadOnly, StorageMode::CopyOnWrite] {
            let options = StorageConfig {
                mode,
                source: Some(source.clone()),
                ..Default::default()
            };
            assert!(matches!(
                Engine::start(config(instance.clone(), options)).await,
                Err(EngineError::ConversionRequired)
            ));
            assert_eq!(digest(&source)?, original);
            assert!(!source.join(".atoll").exists());
        }

        let options = StorageConfig {
            source: Some(source.clone()),
            convert: true,
            ..Default::default()
        };
        let server = Engine::start(config(instance.clone(), options.clone())).await?;
        server.shutdown().await?;
        assert_eq!(digest(&source)?, original);
        assert!(
            source
                .join("dimensions/minecraft/overworld/region/r.0.0.mca")
                .exists()
        );
        assert!(
            !instance
                .join("world/dimensions/minecraft/overworld/region/r.0.0.mca")
                .exists()
        );
        assert!(matches!(
            Engine::start(config(instance, options)).await,
            Err(EngineError::InvalidConfig(_))
        ));
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn writer_generation_fences_restarts_across_instance_roots() -> Result {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("shared");
        let settings = |name: &str, generation| {
            config(
                temp.path().join(name),
                StorageConfig {
                    directory: Some(root.clone()),
                    writer_generation: generation,
                    ..Default::default()
                },
            )
        };
        let owner = Engine::start(settings("a", Some(7))).await?;
        assert!(matches!(
            Engine::start(settings("b", Some(8))).await,
            Err(EngineError::AlreadyRunning)
        ));
        owner.shutdown().await?;
        let next = Engine::start(settings("b", None)).await?;
        assert!(matches!(
            next.checkpoint().await?,
            SaveOutcome::Saved { generation: 8, .. }
        ));
        next.shutdown().await?;
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        let before = digest(&root)?;
        for stale in [7, 8] {
            assert!(matches!(
                Engine::start(settings("a", Some(stale))).await,
                Err(EngineError::StaleWriter)
            ));
        }
        assert_eq!(digest(&root)?, before);
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        Ok(())
    }

    /// Without the hand-over the tick command drops the draft, and the tick
    /// waits until the copy of the whole world is deleted.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_checkpoint_given_up_deletes_its_copy_outside_the_tick() -> Result {
        const LIMIT: u64 = 2 * 1024 * 1024;
        let temp = tempfile::tempdir()?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let SaveOutcome::Saved { .. } = owner.checkpoint().await? else {
            return Err("writable checkpoint discarded".into());
        };
        let root = temp.path().join("world");
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        // Never final because its time lies ahead, so the settling tick always
        // finds more than it may copy.
        let large = root.join("large");
        let file = File::create(&large)?;
        file.set_len(LIMIT + 1)?;
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))?;
        drop(file);

        let save = owner
            .background_checkpoint_within(LIMIT, Duration::from_secs(60))
            .await;
        assert!(
            matches!(
                save.outcome,
                Err(EngineError::CheckpointTooLarge { limit: LIMIT, .. })
            ),
            "{save:?}"
        );
        // Measured although nothing was published.
        assert!(!save.stalls.flush.is_zero() && !save.stalls.settle.is_zero());
        assert_eq!(save.stalls.copied_bytes, 0);
        let (_, ticker) = owner
            .commands()
            .try_enqueue(|_| std::thread::current().id())?
            .wait()
            .await?;
        // Other tests of this process delete copies too.
        let real = fs::canonicalize(&root)?;
        let threads: Vec<_> = crate::checkpoint::DELETED
            .lock()
            .map_err(|_| "poisoned")?
            .iter()
            .filter(|(path, _)| path.starts_with(&root) || path.starts_with(&real))
            .map(|(_, thread)| *thread)
            .collect();
        assert_eq!(threads.len(), 1);
        assert_ne!(threads[0], ticker);
        assert_ne!(threads[0], std::thread::current().id());
        // It is gone before the checkpoint is reported as given up.
        for entry in fs::read_dir(root.join(".atoll/checkpoints"))? {
            assert_eq!(entry?.file_name().len(), 64);
        }
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        fs::remove_file(&large)?;
        owner.shutdown().await?;
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_checkpoint_out_of_time_leaves_the_previous_one_current() -> Result {
        const LIMIT: u64 = 64 * 1024 * 1024;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("world");
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let SaveOutcome::Saved { digest: first, .. } = owner.checkpoint().await? else {
            return Err("writable checkpoint discarded".into());
        };
        let current = fs::read(root.join(".atoll/CURRENT"))?;
        fs::write(root.join("extra"), b"changed since")?;

        let save = owner
            .background_checkpoint_within(LIMIT, Duration::ZERO)
            .await;
        assert!(
            matches!(save.outcome, Err(EngineError::CheckpointTooSlow { copied, .. })
                if copied == save.stalls.copied_bytes),
            "{save:?}"
        );
        assert!(!save.stalls.flush.is_zero() && !save.stalls.settle.is_zero());
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, current);
        assert!(root.join(".atoll/checkpoints").join(&first).is_dir());

        let save = owner
            .background_checkpoint_within(LIMIT, Duration::from_secs(60))
            .await;
        let SaveOutcome::Saved { digest: second, .. } = save.outcome? else {
            return Err("writable checkpoint discarded".into());
        };
        assert_ne!(first, second);
        let published = root.join(".atoll/checkpoints").join(&second);
        assert_eq!(fs::read(published.join("extra"))?, b"changed since");
        owner.shutdown().await?;
        Ok(())
    }

    /// What a checkpoint costs a world that blocks change in on every tick.
    /// Files dated ahead are never final, so they stand for region files that
    /// the settling tick has to copy. Writes less than 2 GB in all.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "measurement: writes less than 2 GB"]
    async fn measure_checkpoints_of_a_changing_world() -> Result {
        use std::{io::Read, sync::atomic, time::Instant};

        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk_system::ChunkPos, world::BlockFlags};

        use crate::{checkpoint, items::containers::on_tick};

        const MIB: usize = 1024 * 1024;
        const EDGE: i32 = 8;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("world");
        let mut settings = config(temp.path().into(), StorageConfig::default());
        settings.world = WorldKind::Flat;
        let owner = Arc::new(Engine::start(settings).await?);
        {
            let worlds = owner.server.worlds.load();
            let mut tickets = worlds[0]
                .level
                .chunk_loading
                .lock()
                .map_err(|_| "ticket lock")?;
            for x in -EDGE..EDGE {
                for z in -EDGE..EDGE {
                    tickets.add_force_ticket(ChunkPos::new(x, z));
                }
            }
            tickets.send_change();
        }
        for x in -EDGE..EDGE {
            for z in -EDGE..EDGE {
                owner.load_chunk(x, z, true).await?;
            }
        }
        let ballast = |name: &str, mib: usize, ahead: bool| -> Result {
            let folder = root.join(name);
            fs::create_dir_all(&folder)?;
            for file in 0..mib / 8 {
                let file = File::create(folder.join(file.to_string()))?;
                io::copy(&mut io::repeat(7).take((8 * MIB) as u64), &mut &file)?;
                if ahead {
                    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))?;
                }
            }
            Ok(())
        };
        ballast("still", 64, false)?;

        let stop = Arc::new(atomic::AtomicBool::new(false));
        let changed = Arc::new(atomic::AtomicUsize::new(0));
        let changes = tokio::spawn({
            let (owner, stop, changed) = (owner.clone(), stop.clone(), changed.clone());
            async move {
                let mut state = 1_u32;
                while !stop.load(atomic::Ordering::Relaxed) {
                    let mut next = state;
                    state = state.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
                    on_tick(&owner, move |world| {
                        for _ in 0..500 {
                            next = next.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let [x, y, z, block] = next.to_be_bytes().map(i32::from);
                            let block = if block < 128 {
                                &Block::STONE
                            } else {
                                &Block::GOLD_BLOCK
                            };
                            world.set_block_state(
                                &BlockPos::new(x - 128, y % 64, z - 128),
                                block.default_state.id,
                                BlockFlags::NOTIFY_ALL,
                            );
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                    changed.fetch_add(500, atomic::Ordering::Relaxed);
                }
                Ok::<_, String>(())
            }
        });

        let default = checkpoint::SETTLE_BUDGET;
        for (hot, budget, published) in [
            (0, default, true),
            (0, default, true),
            (64, default, true),
            (128, default, true),
            (128, Duration::from_millis(20), false),
        ] {
            let _ = fs::remove_dir_all(root.join("hot"));
            ballast("hot", hot, true)?;
            let current = fs::read(root.join(".atoll/CURRENT")).ok();
            let blocks = changed.load(atomic::Ordering::Relaxed);
            let started = Instant::now();
            let save = owner
                .background_checkpoint_within(checkpoint::SETTLE_LIMIT, budget)
                .await;
            let elapsed = started.elapsed();
            let blocks = changed.load(atomic::Ordering::Relaxed) - blocks;
            let stalls = save.stalls;
            #[expect(clippy::cast_precision_loss, reason = "printed only")]
            let rate = stalls.copied_bytes as f64 / 1e6 / stalls.copy.as_secs_f64();
            eprintln!(
                "MEASURED hot={hot}MiB budget={budget:?} blocks_changed={blocks} \
                 flush_ms={} stalled_ms={} settling_ms={} copied_bytes={} MB/s={rate:.0} \
                 elapsed_ms={} outcome={:?}",
                stalls.flush.as_millis(),
                stalls.settle.as_millis(),
                stalls.copy.as_millis(),
                stalls.copied_bytes,
                elapsed.as_millis(),
                save.outcome,
            );
            if published {
                assert!(matches!(save.outcome, Ok(SaveOutcome::Saved { .. })));
            } else {
                assert!(matches!(
                    save.outcome,
                    Err(EngineError::CheckpointTooSlow { .. })
                ));
                assert_eq!(fs::read(root.join(".atoll/CURRENT")).ok(), current);
            }
        }
        stop.store(true, atomic::Ordering::Relaxed);
        changes.await??;
        Arc::try_unwrap(owner)
            .map_err(|_| "the engine is still in use")?
            .shutdown()
            .await?;
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn entity_region_read_failure_blocks_publication_until_retry() -> Result {
        check_entity_retry(false).await
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn entity_region_read_failure_keeps_an_unloading_entity_live() -> Result {
        check_entity_retry(true).await
    }

    /// An item that lies in the world, over a chunk whose entities nobody loaded.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    fn lay_down(
        world: &Arc<pumpkin_core::world::World>,
        at: f64,
    ) -> (uuid::Uuid, pumpkin_util::math::vector2::Vector2<i32>) {
        use pumpkin_core::entity::{Entity, decoration::display::ItemDisplayEntity};

        let entity = Entity::new(
            Arc::clone(world),
            pumpkin_util::math::vector3::Vector3::new(at, 96.0, at),
            &pumpkin_data::entity::EntityType::ITEM_DISPLAY,
        );
        let (id, pos) = (entity.entity_uuid, entity.chunk_pos.load());
        world.level.mark_chunks_as_newly_watched(&[pos]);
        assert!(world.spawn_entity(ItemDisplayEntity::new(entity)));
        (id, pos)
    }

    /// The entities of a chunk in the region file of a world folder.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    fn stored(
        folder: &Path,
        pos: pumpkin_util::math::vector2::Vector2<i32>,
    ) -> Result<Vec<uuid::Uuid>> {
        use pumpkin_world::chunk::{
            ChunkEntityData,
            format::{anvil::SingleChunkDataSerializer, pump::PumpFile},
            io::{RegionFile, region_chunk_index, region_of},
        };

        let region = region_of(pos);
        let file = folder.join(PumpFile::file_name(region));
        let Some(raw) =
            PumpFile::open_read_only(&file, region)?.read_chunk(region_chunk_index(pos))?
        else {
            return Ok(Vec::new());
        };
        let chunk = ChunkEntityData::from_bytes(&PumpFile::decode_chunk(raw)?, pos)?;
        let records = chunk.data.into_inner().map_err(|_| "poisoned records")?;
        Ok(records.iter().filter_map(|r| r.get_uuid("UUID")).collect())
    }

    /// The snapshot is taken and the region is not written yet when somebody
    /// comes near and the chunk hands its records to the world.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn a_chunk_that_is_activated_during_a_save_is_written_with_its_entities() -> Result {
        let temp = tempfile::tempdir()?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let world = Arc::clone(&owner.server.worlds.load()[0]);
        let entities = world.level.level_folder.entities_folder.clone();
        let (id, pos) = lay_down(&world, 2048.5);
        let regions = world.level.freeze_regions().await?;
        let saving = tokio::spawn({
            let world = Arc::clone(&world);
            async move { world.save().await }
        });
        tokio::time::timeout(Duration::from_secs(30), async {
            while world
                .level
                .get_entity_chunk_sync(&pos)
                .is_none_or(|chunk| chunk.data.lock().map_or(true, |records| records.is_empty()))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let near = tokio::spawn({
            let world = Arc::clone(&world);
            async move { world.load_held_entity_chunk(pos).await }
        });
        // Either it waits for the save, or it has taken the records by now.
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(regions);
        saving.await??;
        assert!(near.await?);
        assert_eq!(stored(&entities, pos)?, [id]);
        owner.shutdown().await?;
        Ok(())
    }

    /// A save wrote the entity into a chunk that nobody has activated. Once it
    /// is gone from the world, that record must not bring it back.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_entity_that_left_the_world_does_not_come_back_from_its_record() -> Result {
        for activate in [false, true] {
            let temp = tempfile::tempdir()?;
            let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
            let world = Arc::clone(&owner.server.worlds.load()[0]);
            let entities = world.level.level_folder.entities_folder.clone();
            let (gone, pos) = lay_down(&world, 2048.5);
            let (stays, _) = lay_down(&world, 2049.5);
            owner.checkpoint().await?;
            assert_eq!(stored(&entities, pos)?.len(), 2);
            let entity = world.get_entity_by_uuid(gone).ok_or("no entity")?;
            world.remove_entity(entity.as_ref());
            if activate {
                assert!(world.load_held_entity_chunk(pos).await);
                assert!(world.get_entity_by_uuid(gone).is_none());
            }
            owner.checkpoint().await?;
            assert_eq!(stored(&entities, pos)?, [stays]);
            owner.shutdown().await?;
        }
        Ok(())
    }

    /// The entity region called `name` below a world folder.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    fn region_file(world: &Path, name: &str) -> Option<PathBuf> {
        let mut folders = vec![world.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() && entry.file_name() != ".atoll" {
                    folders.push(path);
                } else if folder.ends_with("entities") && entry.file_name() == name {
                    return Some(path);
                }
            }
        }
        None
    }

    /// The header still names a chunk that the shortened file does not hold.
    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_region_that_is_too_short_for_its_chunks_is_damaged() -> Result {
        use pumpkin_world::chunk::{
            format::pump::PumpFile,
            io::{RegionFile, region_of},
        };

        let temp = tempfile::tempdir()?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let world = Arc::clone(&owner.server.worlds.load()[0]);
        let (_, pos) = lay_down(&world, 2048.5);
        let name = PumpFile::file_name(region_of(pos));
        owner.checkpoint().await?;
        let whole = fs::read(world.level.level_folder.entities_folder.join(&name))?;
        owner.shutdown().await?;
        // Signature, position and table take 33 sectors of 256 bytes.
        let short = &whole[..33 * 256];

        // The world still opens, and the other chunks of the region are saved.
        let file = region_file(&temp.path().join("world"), &name).ok_or("no region file")?;
        fs::write(&file, short)?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let world = Arc::clone(&owner.server.worlds.load()[0]);
        let (id, near) = lay_down(&world, 2080.5);
        owner.checkpoint().await?;
        let folder = &world.level.level_folder.entities_folder;
        assert_eq!(stored(folder, near)?, [id]);
        assert!(stored(folder, pos).is_err());
        owner.shutdown().await?;

        // A server that has not opened this region yet.
        let temp = tempfile::tempdir()?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let world = Arc::clone(&owner.server.worlds.load()[0]);
        let file = world.level.level_folder.entities_folder.join(&name);
        fs::write(&file, short)?;
        lay_down(&world, 2048.5);
        let result = owner.checkpoint().await;
        assert!(
            matches!(result, Err(EngineError::Checkpoint(_))),
            "{result:?}"
        );
        assert_eq!(fs::read(&file)?, short);
        fs::remove_file(&file)?;
        owner.shutdown().await?;
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    async fn check_entity_retry(unload: bool) -> Result {
        use pumpkin_core::entity::{Entity, decoration::display::ItemDisplayEntity};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::chunk::{
            ChunkEntityData,
            format::{anvil::SingleChunkDataSerializer, pump::PumpFile},
            io::{RegionFile, region_chunk_index, region_of},
        };

        let temp = tempfile::tempdir()?;
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        owner.checkpoint().await?;
        let world = Arc::clone(&owner.server.worlds.load()[0]);
        let folder = &world.level.level_folder;
        let current = folder.root_folder.join(".atoll/CURRENT");
        let before = fs::read(&current)?;
        // A newly spawned entity can precede the first read of its region.
        let entity = Entity::new(
            Arc::clone(&world),
            Vector3::new(2048.5, 96.0, 2048.5),
            &EntityType::ITEM_DISPLAY,
        );
        let uuid = entity.entity_uuid;
        let pos = entity.chunk_pos.load();
        let region = region_of(pos);
        let file = folder.entities_folder.join(PumpFile::file_name(region));
        assert!(!file.exists());
        fs::write(&file, b"truncated")?;
        world.level.mark_chunks_as_newly_watched(&[pos]);
        assert!(world.level.get_entity_chunk_sync(&pos).is_none());
        assert!(world.spawn_entity(ItemDisplayEntity::new(entity)));
        if unload {
            world.level.mark_chunk_as_not_watched(pos);
            world.remove_entities_in_chunks([pos]).await;
            world.level.mark_chunks_as_newly_watched(&[pos]);
            assert!(world.get_entity_by_uuid(uuid).is_some());
        }

        let result = owner.checkpoint().await;
        assert!(
            matches!(result, Err(EngineError::Checkpoint(_))),
            "{result:?}"
        );
        assert_eq!(fs::read(&current)?, before);
        assert_eq!(fs::read(&file)?, b"truncated");
        assert!(world.level.get_entity_chunk_sync(&pos).is_none());

        fs::remove_file(&file)?;
        let SaveOutcome::Saved { digest, .. } = owner.checkpoint().await? else {
            return Err("writable checkpoint discarded".into());
        };
        let saved = folder
            .root_folder
            .join(".atoll/checkpoints")
            .join(digest)
            .join(file.strip_prefix(&folder.root_folder)?);
        let raw = PumpFile::open_read_only(&saved, region)?
            .read_chunk(region_chunk_index(pos))?
            .ok_or("missing entity chunk")?;
        let chunk = ChunkEntityData::from_bytes(&PumpFile::decode_chunk(raw)?, pos)?;
        let records = chunk.data.into_inner().map_err(|_| "poisoned records")?;
        assert!(matches!(&records[..], [record] if record.get_uuid("UUID") == Some(uuid)));
        owner.shutdown().await?;
        Ok(())
    }

    #[cfg(all(feature = "world-write", feature = "worldgen"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn metadata_failure_leaves_the_previous_checkpoint_reopenable() -> Result {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("world");
        let owner = Engine::start(config(temp.path().into(), StorageConfig::default())).await?;
        let SaveOutcome::Saved { digest: hash, .. } = owner.checkpoint().await? else {
            return Err("writable checkpoint discarded".into());
        };
        let manifest = fs::read(root.join(".atoll/CURRENT"))?;
        let snapshot = root.join(".atoll/checkpoints").join(&hash);
        let settings = root.join("data/minecraft/world_gen_settings.dat");
        fs::remove_file(&settings)?;
        fs::create_dir(&settings)?;
        assert!(matches!(
            owner.checkpoint().await,
            Err(EngineError::Checkpoint(_))
        ));
        assert!(owner.shutdown().await.is_err());
        assert_eq!(fs::read(root.join(".atoll/CURRENT"))?, manifest);
        assert_eq!(digest(&snapshot)?.to_hex().as_str(), hash);
        let recovered = temp.path().join("recovered");
        fs::create_dir_all(recovered.join("world"))?;
        copy_tree(&snapshot, &recovered.join("world"), false)?;
        Engine::start(config(recovered, StorageConfig::default()))
            .await?
            .shutdown()
            .await?;
        Ok(())
    }

    #[test]
    fn layered_regions_are_copied_on_mutation_and_deletions_mask_the_base() -> Result {
        use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
        use pumpkin_world::{
            chunk::{format::pump::PumpFile, io::RegionFile},
            poi::PoiStorage,
        };
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("base");
        let overlay = temp.path().join("overlay");
        fs::create_dir(&base)?;
        fs::create_dir(&overlay)?;
        let pos = Vector2::new(0, 0);
        let region = base.join("r.0.0.pump");
        let target = overlay.join("r.0.0.pump");
        let mut file = PumpFile::open(&region, pos)?;
        for index in 0..2 {
            file.stage_chunk(index, PumpFile::encode_chunk(vec![3, 4, 5].into(), &())?);
        }
        file.flush(true)?;
        drop(file);
        let portal = BlockPos::new(1, 64, 1);
        let mut poi = PoiStorage::new(base.join("poi"));
        poi.add_portal(portal);
        poi.save_all()?;
        let before = digest(&base)?;
        let open = || PumpFile::open_layered(&target, Some(&region), pos);
        let mut layer = open()?;
        assert!(layer.read_chunk(0)?.is_some());
        assert!(!target.exists());
        assert!(layer.delete_chunk(0)?);
        layer.flush(true)?;
        drop(layer);
        let reopened = open()?;
        assert!(reopened.read_chunk(0)?.is_none());
        assert!(reopened.read_chunk(1)?.is_some());
        let open_poi = || PoiStorage::new(overlay.join("poi")).with_base(Some(base.join("poi")));
        let mut current = open_poi();
        assert!(current.remove(&portal));
        current.save_all()?;
        assert!(!open_poi().remove(&portal));
        assert_eq!(digest(&base)?, before);
        Ok(())
    }

    #[test]
    fn legacy_native_payload_and_ticket_migrations_are_detected_without_writes() -> Result {
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::{format::pump::PumpFile, io::RegionFile};
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("base");
        world::prepare(&base, &Default::default(), WorldKind::Flat)?;
        let tickets = base.join("data/minecraft/forced_chunks.dat");
        fs::write(&tickets, b"legacy")?;
        let original = digest(&base)?;
        assert!(matches!(
            check_format(&base),
            Err(EngineError::ConversionRequired)
        ));
        assert_eq!(digest(&base)?, original);
        fs::remove_file(tickets)?;
        fs::create_dir(base.join("region"))?;
        let mut file = PumpFile::open(&base.join("region/r.0.0.pump"), Vector2::new(0, 0))?;
        file.stage_chunk(0, PumpFile::encode_chunk(b"PCHK\x01".to_vec().into(), &())?);
        file.flush(true)?;
        let original = digest(&base)?;
        assert!(matches!(
            check_format(&base),
            Err(EngineError::ConversionRequired)
        ));
        assert_eq!(digest(&base)?, original);
        Ok(())
    }

    #[test]
    #[cfg(all(unix, feature = "world-write"))]
    fn published_world_accepts_concurrent_readers_but_excludes_a_writer() -> Result {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("published");
        world::prepare(&source, &Default::default(), WorldKind::Flat)?;
        let before = digest(&source)?;
        let reader = StorageConfig {
            mode: StorageMode::ReadOnly,
            source: Some(source.clone()),
            ..Default::default()
        };
        let first = reader.open(&temp.path().join("first"))?;
        let second = reader.open(&temp.path().join("second"))?;
        let writer = StorageConfig {
            directory: Some(source.clone()),
            ..Default::default()
        };
        for lease in [first, second] {
            assert!(matches!(
                writer.open(&temp.path().join("writer")),
                Err(EngineError::AlreadyRunning)
            ));
            drop(lease);
        }
        assert_eq!(digest(&source)?, before);
        assert!(!source.join(".atoll").exists());
        writer.open(&temp.path().join("writer"))?;
        Ok(())
    }

    #[test]
    fn rejects_overlapping_and_linked_writes_before_touching_the_source() -> Result {
        let temp = tempfile::tempdir()?;
        let base = temp.path().join("published");
        world::prepare(&base, &Default::default(), WorldKind::Flat)?;
        let initial = digest(&base)?;
        let mut storage = StorageConfig {
            mode: StorageMode::CopyOnWrite,
            source: Some(base.clone()),
            ..Default::default()
        };
        assert!(storage.open(&base.join("instance")).is_err());
        let instance = temp.path().join("server");
        storage.directory = Some(base.join("overlay"));
        assert!(storage.open(&instance).is_err());
        #[cfg(unix)]
        {
            fs::create_dir_all(&instance)?;
            std::os::unix::fs::symlink(&base, instance.join("alias"))?;
            storage.directory = Some(instance.join("alias/overlay"));
            assert!(storage.open(&instance).is_err());
            fs::create_dir_all(instance.join("world"))?;
            std::os::unix::fs::symlink(&base, instance.join("world/players"))?;
            storage.directory = None;
            assert!(storage.open(&instance).is_err());
        }
        assert_eq!(digest(&base)?, initial);
        Ok(())
    }
}
