//! Repository layout, generation writing, verification, pruning and restore.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{
    BackupError, Recipient, RecoveryKey, Retention,
    keys::{self, KEY_LEN, SecretKey, WrappedKey, decode_bytes, encode_hex},
    source,
};
use super::{Erasure, ErasureKey, FILE_ERASURES, FileEdit, FileErasures, FileFilter, REPLAY};
use crate::{DumpSummary, ReadTransaction, Storage, Store, WriteTransaction};

const CONFIG: &str = "atoll-backup.json";
const FORMAT: u32 = 1;
const CHUNK: usize = 4 * 1024 * 1024;
const STORE_ENTRY: &str = "store snapshot";
const DUMP_FILE: &str = ".backup-store-dump";
const INCOMPLETE: &str = ".backup-restore-incomplete";
const CHUNK_AAD: &[u8] = b"atoll.backup.chunk.v1";
const CHUNK_CONTEXT: &[u8] = b"atoll backup v1 chunk key\0";
const NONCE: [u8; 12] = [0; 12];
/// Listings of one world per generation. A retry is needed only when its
/// server published and pruned checkpoints while the files were read.
const WORLD_ATTEMPTS: usize = 5;

#[derive(Serialize, Deserialize)]
struct Config {
    format: u32,
    recipient: String,
    #[serde(default)]
    erasure_repository: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ObjectRef {
    id: String,
    size: u64,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u32,
    id: String,
    created_at: u64,
    objects: Vec<ObjectRef>,
    /// Worlds whose files were matched to the checkpoint their manifest names
    /// before this generation was written. Absent in older generations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worlds: Option<usize>,
    key: WrappedKey,
    body: String,
}

impl Manifest {
    fn aad(&self) -> Vec<u8> {
        let mut aad = format!(
            "atoll.backup.body.v1\0{}\0{}\0{}",
            self.id, self.created_at, self.format
        );
        for object in &self.objects {
            aad.push_str(&format!("\0{}:{}", object.id, object.size));
        }
        aad.into_bytes()
    }

    fn summary(&self) -> GenerationSummary {
        GenerationSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            objects: self.objects.len(),
            stored_bytes: self.objects.iter().map(|o| o.size).sum(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Store,
    File,
    Directory,
}

#[derive(Serialize, Deserialize)]
struct Chunk {
    object: String,
    key: String,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    path: String,
    kind: Kind,
    mode: Option<u32>,
    size: u64,
    digest: String,
    chunks: Vec<Chunk>,
}

#[derive(Serialize, Deserialize)]
struct Body {
    entries: Vec<Entry>,
    store: DumpSummary,
    #[serde(default)]
    erasure_key: Option<String>,
    #[serde(default)]
    erasure_repository: Option<String>,
}

/// One generation as listed without the recovery key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GenerationSummary {
    /// Sortable generation identifier.
    pub id: String,
    /// Creation time in Unix seconds.
    pub created_at: u64,
    /// Distinct objects the generation references.
    pub objects: usize,
    /// Bytes of those objects, shared ones included.
    pub stored_bytes: u64,
}

/// Inputs of one backup run.
pub struct BackupOptions {
    /// Host-local key from which chunk keys are derived. It only enables
    /// deduplication; restore never needs it.
    pub dedup_key: SecretKey,
    /// Storage limit of the repository, in bytes.
    pub max_bytes: Option<u64>,
    /// Creation time in Unix seconds; the current time when `None`.
    pub created_at: Option<u64>,
}

/// Result of [`Repository::verify`].
#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct VerifyReport {
    /// Verified generation.
    pub generation: String,
    /// Objects checked by digest.
    pub objects: usize,
    /// Files decrypted and checked, when a recovery key was supplied.
    pub entries: Option<usize>,
    /// Persistent worlds whose files belong to the checkpoint their manifest
    /// names. Without the recovery key this is what the backup proved when it
    /// wrote the generation. Absent when an older Atoll wrote it: check such a
    /// generation offline with the recovery key.
    #[serde(default)]
    pub worlds: Option<usize>,
    /// Problems, each naming an object or a path. Empty when intact.
    pub problems: Vec<String>,
    /// Manifests in the repository that cannot be read, by file name. Without
    /// a requested generation, one of them may be newer than the verified one.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

/// Generations to delete whatever the policy says, in Unix seconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expiry {
    /// Everything created before this goes.
    pub before: u64,
    /// The current time. A generation from after it was written while the
    /// clock was wrong. Its real age is unknown, so it goes as well.
    pub now: u64,
    /// Exact generations covered by decisions from the current host version.
    pub generations: BTreeSet<String>,
}

impl Expiry {
    /// Clocks of one host differ by less between two runs.
    const DRIFT: u64 = 60;

    fn covers(&self, id: &str, created_at: u64) -> bool {
        self.generations.contains(id)
            || (self.before != 0
                && (created_at < self.before || created_at > self.now + Self::DRIFT))
    }
}

struct Listed {
    summary: GenerationSummary,
    objects: Vec<ObjectRef>,
    /// Size of the manifest itself.
    manifest: u64,
}

/// The generations of a repository at one moment, oldest first. Planning from
/// it reads nothing, so it is safe inside a store transaction.
#[derive(Default)]
pub struct Inventory {
    generations: Vec<Listed>,
    unreadable: Vec<String>,
}

impl Inventory {
    /// Whether an expiry would delete every generation that can be restored.
    /// An unreadable one cannot, so it does not count.
    pub fn emptied_by(&self, expiry: Expiry) -> bool {
        !self.generations.is_empty()
            && self
                .generations
                .iter()
                .all(|g| expiry.covers(&g.summary.id, g.summary.created_at))
    }

    /// Whether there is no generation that can be restored. There may still be
    /// unreadable ones.
    pub fn is_empty(&self) -> bool {
        self.generations.is_empty()
    }

    /// How many generations can be read.
    pub fn len(&self) -> usize {
        self.generations.len()
    }

    /// The generations that can be read, oldest first.
    pub fn summaries(&self) -> impl Iterator<Item = GenerationSummary> + '_ {
        self.generations.iter().map(|g| g.summary.clone())
    }

    /// The file names of the manifests that cannot be read.
    pub fn unreadable(&self) -> &[String] {
        &self.unreadable
    }

    /// What [`Repository::prune`] would remove and keep.
    pub fn plan(&self, policy: &Retention, expiry: Option<Expiry>) -> PrunePlan {
        self.plan_for(policy, expiry, None)
    }

    fn plan_for(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
        incoming: Option<u64>,
    ) -> PrunePlan {
        let pairs = self
            .generations
            .iter()
            .map(|g| (g.summary.id.as_str(), g.summary.created_at));
        let keep = kept(pairs, policy, expiry, incoming);
        let (kept, removed): (Vec<_>, Vec<_>) = self
            .generations
            .iter()
            .partition(|g| keep.contains(g.summary.id.as_str()));
        let objects = |list: &[&Listed]| -> BTreeMap<String, u64> {
            list.iter()
                .flat_map(|g| g.objects.iter().map(|o| (o.id.clone(), o.size)))
                .collect()
        };
        let held = objects(&kept);
        let manifests: u64 = removed.iter().map(|g| g.manifest).sum();
        let unused: u64 = objects(&removed)
            .iter()
            .filter(|(id, _)| self.unreadable.is_empty() && !held.contains_key(*id))
            .map(|(_, size)| size)
            .sum();
        let summaries = |list: Vec<&Listed>| list.into_iter().map(|g| g.summary.clone()).collect();
        PrunePlan {
            bytes_freed: manifests + unused,
            bytes_kept: held.values().sum(),
            removed: summaries(removed),
            kept: summaries(kept),
            unreadable: self.unreadable.clone(),
        }
    }
}

/// What a retention run would do, by [`Inventory::plan`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrunePlan {
    /// Generations that would be deleted, oldest first.
    pub removed: Vec<GenerationSummary>,
    /// Generations that would stay, oldest first.
    pub kept: Vec<GenerationSummary>,
    /// File names of the manifests that cannot be read. They stay, and no
    /// object is deleted while there are any.
    pub unreadable: Vec<String>,
    /// Bytes this would free: the deleted manifests and the objects only they
    /// use.
    pub bytes_freed: u64,
    /// Bytes of the objects the remaining generations use.
    pub bytes_kept: u64,
}

/// Result of [`Repository::prune`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PruneReport {
    /// Surviving generations.
    pub kept: Vec<String>,
    /// Removed generations.
    pub removed: Vec<String>,
    /// File names of the manifests that cannot be read. They were left alone,
    /// and no object was removed, because they may reference any of them.
    #[serde(default)]
    pub unreadable: Vec<String>,
    /// Objects no surviving generation referenced.
    pub objects_removed: usize,
    /// Bytes released.
    pub bytes_freed: u64,
    /// Bytes still held.
    pub bytes_held: u64,
    /// Whether the repository still exceeds its storage limit, which happens
    /// when the retained generations alone need more space.
    pub over_limit: bool,
}

/// Result of [`Repository::restore`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RestoreReport {
    /// Decisions the host must replay before opening its listeners.
    #[serde(default)]
    pub erasures_staged: usize,
    /// Explicit acknowledgement that decisions may be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erasure_warning: Option<String>,
    /// Restored generation.
    pub generation: String,
    /// Creation time of the generation in Unix seconds.
    pub created_at: u64,
    /// Files written, not counting the store.
    pub files: usize,
    /// Plaintext bytes written.
    pub bytes: u64,
    /// Restored store contents.
    pub store: DumpSummary,
    /// Persistent worlds rebuilt from their checkpoints.
    pub worlds: usize,
    /// Manifests in the repository that cannot be read, by file name. Without
    /// a requested generation, one of them may be newer than the restored one.
    #[serde(default)]
    pub unreadable: Vec<String>,
    /// Wall time of the restore in milliseconds.
    pub elapsed_ms: u64,
}

/// A backup repository on a local filesystem.
#[derive(Clone, Debug)]
pub struct Repository {
    root: PathBuf,
}

fn new_repository_id() -> Result<String, BackupError> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| BackupError::Random)?;
    Ok(encode_hex(&id))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(unix)]
pub(super) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(super) fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = tempfile::Builder::new().prefix(".tmp-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(name)).map_err(|e| e.error)?;
    sync_dir(dir)
}

fn chunk_key(dedup: &[u8; KEY_LEN], plain: &[u8]) -> SecretKey {
    let mut hasher = blake3::Hasher::new_keyed(dedup);
    hasher.update(CHUNK_CONTEXT);
    hasher.update(plain);
    Zeroizing::new(*hasher.finalize().as_bytes())
}

fn parse_key(hex: &str) -> Option<SecretKey> {
    let bytes = Zeroizing::new(decode_bytes(hex)?);
    Some(Zeroizing::new(bytes.as_slice().try_into().ok()?))
}

/// Fill `buf` from `reader`, returning the number of bytes read.
fn fill(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut read = 0;
    while read < buf.len() {
        match reader.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(read)
}

fn blob_name(relative: &str) -> Option<String> {
    let rest = relative.strip_prefix("blobs/")?;
    let (dir, file) = rest.split_once('/')?;
    (dir.len() == 2 && !file.contains('/')).then(|| format!("{dir}{file}"))
}

/// The world directory of a `<world>/.atoll/CURRENT` entry.
fn world_of(entry: &Entry) -> Option<&str> {
    (entry.kind == Kind::File)
        .then(|| entry.path.strip_suffix("/.atoll/CURRENT"))
        .flatten()
}

/// Whether the entries of `world` are exactly the checkpoint `manifest`
/// names. See [`source::TreeHash`].
fn check_world(entries: &[Entry], world: &str, manifest: &str) -> Result<(), String> {
    let digest = source::current_checkpoint(manifest)
        .ok_or_else(|| format!("{world}/.atoll/CURRENT: invalid manifest"))?;
    let checkpoints = format!("{world}/.atoll/checkpoints/");
    let mut present = false;
    let mut tree = source::TreeHash::default();
    for entry in entries {
        let Some(path) = entry.path.strip_prefix(&checkpoints) else {
            continue;
        };
        let inner = match path.split_once('/') {
            None if path == digest && entry.kind == Kind::Directory => {
                present = true;
                continue;
            }
            Some((name, inner)) if name == digest => inner,
            _ => {
                return Err(format!(
                    "{world}: holds files of another checkpoint than {digest}, which its manifest names"
                ));
            }
        };
        let content = match entry.kind {
            Kind::Directory => None,
            _ => Some(
                blake3::Hash::from_hex(&entry.digest)
                    .map_err(|_| format!("{}: invalid content digest", entry.path))?,
            ),
        };
        tree.add(inner, content);
    }
    if !present {
        return Err(format!(
            "{world}: the files of checkpoint {digest}, which its manifest names, are missing"
        ));
    }
    if tree.finish() != digest {
        return Err(format!(
            "{world}: the files do not match checkpoint {digest}, which its manifest names"
        ));
    }
    Ok(())
}

impl Repository {
    /// Create a repository for `recipient`, or open an existing one that
    /// belongs to the same recipient.
    pub fn init(root: impl AsRef<Path>, recipient: &Recipient) -> Result<Self, BackupError> {
        let root = root.as_ref();
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("generations"))?;
        match Self::open(root) {
            Ok(repo) => {
                if repo.recipient()? != *recipient {
                    return Err(BackupError::RecipientMismatch);
                }
                Ok(repo)
            }
            Err(BackupError::NotARepository) => {
                let config = Config {
                    format: FORMAT,
                    recipient: recipient.to_string(),
                    erasure_repository: Some(new_repository_id()?),
                };
                write_atomic(root, CONFIG, &serde_json::to_vec_pretty(&config)?)?;
                Ok(Self {
                    root: root.to_owned(),
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Open an existing repository.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, BackupError> {
        let root = root.as_ref().to_owned();
        let repo = Self { root };
        repo.config()?;
        Ok(repo)
    }

    fn config(&self) -> Result<Config, BackupError> {
        let bytes = match fs::read(self.root.join(CONFIG)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(BackupError::NotARepository);
            }
            Err(error) => return Err(error.into()),
        };
        let config: Config = serde_json::from_slice(&bytes)?;
        if config.format > FORMAT {
            return Err(BackupError::NewerFormat(config.format));
        }
        Ok(config)
    }

    /// The repository directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The public key every generation is sealed to.
    pub fn recipient(&self) -> Result<Recipient, BackupError> {
        self.config()?.recipient.parse()
    }

    /// Stable identity of the repository, independent of mount point and
    /// recipient. Legacy repositories get one on their first list write.
    pub fn erasure_repository(&self) -> Result<Option<String>, BackupError> {
        Ok(self.config()?.erasure_repository)
    }

    // A repository created by an older binary has no list. Mark the upgrade
    // before publishing any new generation. Older sealed bodies lack the
    // installation key and always require an explicit acknowledgement.
    pub(super) fn upgrade_list(
        &self,
        initialize: impl FnOnce(&str) -> Result<(), BackupError>,
    ) -> Result<String, BackupError> {
        let mut config = self.config()?;
        if let Some(id) = config.erasure_repository {
            return Ok(id);
        }
        let id = new_repository_id()?;
        initialize(&id)?;
        config.erasure_repository = Some(id.clone());
        write_atomic(&self.root, CONFIG, &serde_json::to_vec_pretty(&config)?)?;
        Ok(id)
    }

    pub(super) fn lock(&self) -> Result<File, BackupError> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(fs::TryLockError::WouldBlock) => Err(BackupError::Busy),
            Err(fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    // Recovery media can be mounted read-only. Exclude writers so the
    // selected manifest and its decision list remain one consistent view.
    fn recovery_lock(&self) -> Result<File, BackupError> {
        let file = match File::open(self.root.join("lock")) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return self.lock(),
            Err(error) => return Err(error.into()),
        };
        match file.try_lock_shared() {
            Ok(()) => Ok(file),
            Err(fs::TryLockError::WouldBlock) => Err(BackupError::Busy),
            Err(fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn object_path(&self, id: &str) -> PathBuf {
        self.root.join("objects").join(&id[..2]).join(&id[2..])
    }

    fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|b| (b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) || b == b'-')
    }

    fn read_manifest(&self, id: &str) -> Result<Manifest, BackupError> {
        if !Self::valid_id(id) {
            return Err(BackupError::UnknownGeneration(id.into()));
        }
        let bytes = match fs::read(self.root.join("generations").join(format!("{id}.json"))) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(BackupError::UnknownGeneration(id.into()));
            }
            Err(error) => return Err(error.into()),
        };
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        if manifest.format > FORMAT {
            return Err(BackupError::NewerFormat(manifest.format));
        }
        if manifest.id != id || manifest.objects.iter().any(|o| !object_id(&o.id)) {
            return Err(BackupError::Damaged(vec![format!(
                "manifest of generation {id} is inconsistent"
            )]));
        }
        Ok(manifest)
    }

    /// The manifest of a generation someone asked for by its ID.
    fn requested(&self, id: &str) -> Result<Manifest, BackupError> {
        self.read_manifest(id).map_err(|error| match error {
            BackupError::UnknownGeneration(_) => error,
            _ => BackupError::Unreadable {
                manifest: format!("{id}.json"),
                reason: error.to_string(),
            },
        })
    }

    /// The readable manifests, oldest first, and the file names of the others.
    fn readable(&self) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let mut manifests = Vec::new();
        let mut unreadable = Vec::new();
        for entry in fs::read_dir(self.root.join("generations"))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            if id.starts_with('.') {
                continue;
            }
            match self.read_manifest(id) {
                Ok(manifest) => manifests.push(manifest),
                // A retention run deleted it since the directory was listed.
                Err(BackupError::UnknownGeneration(_))
                    if fs::symlink_metadata(entry.path())
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound) => {}
                Err(_) => unreadable.push(name.to_owned()),
            }
        }
        manifests.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        unreadable.sort_unstable();
        Ok((manifests, unreadable))
    }

    /// Every generation that can be read, oldest first.
    /// [`Inventory::unreadable`] names the others.
    pub fn generations(&self) -> Result<Vec<GenerationSummary>, BackupError> {
        let (manifests, _) = self.readable()?;
        Ok(manifests.iter().map(Manifest::summary).collect())
    }

    /// Bytes held by objects and manifests.
    pub fn usage(&self) -> Result<u64, BackupError> {
        fn size(dir: &Path) -> io::Result<u64> {
            let mut total = 0;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let metadata = entry.metadata()?;
                total += if metadata.is_dir() {
                    size(&entry.path())?
                } else {
                    metadata.len()
                };
            }
            Ok(total)
        }
        Ok(size(&self.root.join("objects"))? + size(&self.root.join("generations"))?)
    }

    fn check_object(&self, object: &ObjectRef) -> Result<Vec<u8>, String> {
        let bytes = match fs::read(self.object_path(&object.id)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(format!("object {} is missing", object.id));
            }
            Err(error) => return Err(format!("object {} cannot be read: {error}", object.id)),
        };
        if (bytes.len() as u64) < object.size {
            return Err(format!("object {} is truncated", object.id));
        }
        if blake3::hash(&bytes).to_hex().as_str() != object.id || bytes.len() as u64 != object.size
        {
            return Err(format!("object {} is damaged", object.id));
        }
        Ok(bytes)
    }

    fn open_body(&self, manifest: &Manifest, key: &RecoveryKey) -> Result<Body, BackupError> {
        let data_key = key.unwrap_key(&manifest.key)?;
        let sealed = decode_bytes(&manifest.body).ok_or_else(|| {
            BackupError::Damaged(vec![format!("manifest of {} is damaged", manifest.id)])
        })?;
        let plain = keys::open(&data_key, NONCE, &manifest.aad(), sealed).map_err(|_| {
            BackupError::Damaged(vec![format!(
                "manifest of generation {} fails authentication",
                manifest.id
            )])
        })?;
        Ok(serde_json::from_slice(&plain)?)
    }

    fn chunk_plain(
        &self,
        objects: &BTreeMap<&str, &ObjectRef>,
        chunk: &Chunk,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        let object = objects
            .get(chunk.object.as_str())
            .ok_or_else(|| format!("object {} is not listed in the manifest", chunk.object))?;
        let sealed = self.check_object(object)?;
        let key =
            parse_key(&chunk.key).ok_or_else(|| format!("object {} has no key", object.id))?;
        keys::open(&key, NONCE, CHUNK_AAD, sealed)
            .map_err(|_| format!("object {} fails authentication", object.id))
    }

    /// The worlds of a generation and what is wrong with them. Only world
    /// manifests are decrypted.
    fn check_worlds(
        &self,
        objects: &BTreeMap<&str, &ObjectRef>,
        body: &Body,
    ) -> (usize, Vec<String>) {
        let mut worlds = 0;
        let mut problems = Vec::new();
        for entry in &body.entries {
            let Some(world) = world_of(entry) else {
                continue;
            };
            worlds += 1;
            let mut text = Vec::new();
            let read: Result<(), String> = entry.chunks.iter().try_for_each(|chunk| {
                text.extend_from_slice(&self.chunk_plain(objects, chunk)?);
                Ok(())
            });
            let checked = read
                .map_err(|problem| format!("{}: {problem}", entry.path))
                .and_then(|()| check_world(&body.entries, world, &String::from_utf8_lossy(&text)));
            problems.extend(checked.err());
        }
        (worlds, problems)
    }

    /// Check every object of a generation by digest. With the recovery key,
    /// also decrypt every file, compare its digest and check that the files of
    /// every world are the checkpoint its manifest names. Nothing is restored.
    pub fn verify(&self, id: &str, key: Option<&RecoveryKey>) -> Result<VerifyReport, BackupError> {
        let manifest = self.requested(id)?;
        let (_, unreadable) = self.readable()?;
        let mut problems: Vec<String> = manifest
            .objects
            .iter()
            .filter_map(|object| self.check_object(object).err())
            .collect();
        let mut entries = None;
        let mut worlds = manifest.worlds;
        if let Some(key) = key {
            let body = self.open_body(&manifest, key)?;
            let objects = manifest
                .objects
                .iter()
                .map(|o| (o.id.as_str(), o))
                .collect();
            for entry in &body.entries {
                let mut hasher = blake3::Hasher::new();
                let mut failed = false;
                for chunk in &entry.chunks {
                    match self.chunk_plain(&objects, chunk) {
                        Ok(plain) => {
                            hasher.update(&plain);
                        }
                        Err(problem) => {
                            problems.push(format!("{}: {problem}", entry.path));
                            failed = true;
                        }
                    }
                }
                if !failed
                    && entry.kind != Kind::Directory
                    && hasher.finalize().to_hex().as_str() != entry.digest
                {
                    problems.push(format!("{}: content digest mismatch", entry.path));
                }
            }
            entries = Some(body.entries.len());
            let (checked, mixed) = self.check_worlds(&objects, &body);
            worlds = Some(checked);
            problems.extend(mixed);
        }
        problems.dedup();
        Ok(VerifyReport {
            generation: manifest.id,
            objects: manifest.objects.len(),
            entries,
            worlds,
            problems,
            unreadable,
        })
    }

    /// The newest generation that can be read.
    pub fn latest(&self) -> Result<GenerationSummary, BackupError> {
        let (manifests, unreadable) = self.readable()?;
        match manifests.last() {
            Some(manifest) => Ok(manifest.summary()),
            None if unreadable.is_empty() => Err(BackupError::Empty),
            None => Err(BackupError::Damaged(
                unreadable
                    .iter()
                    .map(|name| format!("manifest {name} cannot be read"))
                    .collect(),
            )),
        }
    }

    /// Authenticate all erasure decisions and count those for the requested
    /// generation, without staging them or changing the repository.
    pub fn verify_erasures(&self, id: &str, recovery: &RecoveryKey) -> Result<usize, BackupError> {
        let body = self.open_body(&self.requested(id)?, recovery)?;
        let key = body
            .erasure_key
            .as_deref()
            .and_then(ErasureKey::parse)
            .ok_or(BackupError::ErasureList)?;
        self.decisions(
            id,
            recovery,
            &key,
            body.erasure_repository.as_deref(),
            false,
        )
        .map(|decisions| decisions.len())
        .map_err(|_| BackupError::ErasureList)
    }

    /// Apply a retention policy: remove generations it does not keep, then
    /// objects no surviving generation references. Generations created
    /// before an `expiry` are removed even if the policy would keep them;
    /// privacy erasure uses this to expire older copies.
    pub fn prune(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
    ) -> Result<PruneReport, BackupError> {
        self.delete(policy, |manifests| {
            let pairs = manifests.iter().map(|m| (m.id.as_str(), m.created_at));
            kept(pairs, policy, expiry, None)
        })
    }

    /// Remove what a generation created at `incoming` would replace under the
    /// policy, so that a repository at its storage limit can take it. The
    /// newest generation stays, because the next backup may still fail.
    /// Removes nothing when that would free less than `bytes`.
    pub fn make_room(
        &self,
        policy: &Retention,
        incoming: u64,
        bytes: u64,
    ) -> Result<PruneReport, BackupError> {
        let plan = self.inventory()?.plan_for(policy, None, Some(incoming));
        // Objects stay while a generation is unreadable, so space would too.
        if plan.removed.is_empty() || !plan.unreadable.is_empty() || plan.bytes_freed < bytes {
            return Ok(PruneReport::default());
        }
        let ids = plan.removed.into_iter().map(|g| g.id).collect();
        self.remove(&ids, policy)
    }

    /// Read what is in the repository once, to plan retention from it.
    pub fn inventory(&self) -> Result<Inventory, BackupError> {
        let (manifests, unreadable) = self.readable()?;
        let generations = manifests
            .into_iter()
            .map(|manifest| Listed {
                manifest: fs::metadata(
                    self.root
                        .join("generations")
                        .join(format!("{}.json", manifest.id)),
                )
                .map_or(0, |m| m.len()),
                summary: manifest.summary(),
                objects: manifest.objects,
            })
            .collect();
        Ok(Inventory {
            generations,
            unreadable,
        })
    }

    /// Delete exactly these generations, as far as they still exist, then the
    /// objects no other generation references.
    pub fn remove(
        &self,
        ids: &BTreeSet<String>,
        policy: &Retention,
    ) -> Result<PruneReport, BackupError> {
        self.delete(policy, |manifests| {
            manifests
                .iter()
                .map(|m| m.id.as_str())
                .filter(|id| !ids.contains(*id))
                .collect()
        })
    }

    /// Delete every generation `select` does not keep.
    fn delete(
        &self,
        policy: &Retention,
        select: impl for<'a> FnOnce(&'a [Manifest]) -> BTreeSet<&'a str>,
    ) -> Result<PruneReport, BackupError> {
        let _lock = self.lock()?;
        let (manifests, unreadable) = self.readable()?;
        let keep = select(&manifests);
        let mut report = PruneReport {
            unreadable,
            ..PruneReport::default()
        };
        let mut referenced = BTreeSet::new();
        for manifest in &manifests {
            if keep.contains(manifest.id.as_str()) {
                report.kept.push(manifest.id.clone());
                referenced.extend(manifest.objects.iter().map(|o| o.id.clone()));
            }
        }
        // Manifests go first, so an interruption leaves only unreferenced
        // objects behind, which the next prune removes.
        let generations = self.root.join("generations");
        for manifest in &manifests {
            if !keep.contains(manifest.id.as_str()) {
                let path = generations.join(format!("{}.json", manifest.id));
                report.bytes_freed += fs::metadata(&path).map_or(0, |m| m.len());
                fs::remove_file(path)?;
                report.removed.push(manifest.id.clone());
            }
        }
        sync_dir(&generations)?;
        // An unreadable manifest may reference any object.
        let objects = report
            .unreadable
            .is_empty()
            .then(|| fs::read_dir(self.root.join("objects")))
            .transpose()?;
        for dir in objects.into_iter().flatten() {
            let dir = dir?;
            let prefix = dir.file_name().to_string_lossy().into_owned();
            if !dir.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(dir.path())? {
                let file = file?;
                let id = format!("{prefix}{}", file.file_name().to_string_lossy());
                if !referenced.contains(&id) {
                    report.bytes_freed += file.metadata().map_or(0, |m| m.len());
                    fs::remove_file(file.path())?;
                    if object_id(&id) {
                        report.objects_removed += 1;
                    }
                }
            }
        }
        report.bytes_held = self.usage()?;
        report.over_limit = policy.max_bytes.is_some_and(|max| report.bytes_held > max);
        Ok(report)
    }

    /// Restore a generation (the newest when `id` is `None`) into an empty or
    /// absent directory. Needs no running service. On failure the target is
    /// emptied again and the error names every damaged object or path.
    pub fn restore(
        &self,
        id: Option<&str>,
        key: &RecoveryKey,
        target: &Path,
    ) -> Result<RestoreReport, BackupError> {
        self.restore_with_options(id, key, target, false)
    }

    /// Restore with an explicit operator decision about an unavailable erasure
    /// list. Even with the override a readable list is always applied.
    pub fn restore_with_options(
        &self,
        id: Option<&str>,
        key: &RecoveryKey,
        target: &Path,
        allow_missing_erasures: bool,
    ) -> Result<RestoreReport, BackupError> {
        let _lock = self.recovery_lock()?;
        let started = Instant::now();
        let exists = match fs::read_dir(target) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(BackupError::TargetNotEmpty);
                }
                true
            }
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) if error.kind() == ErrorKind::NotADirectory => {
                return Err(BackupError::TargetNotEmpty);
            }
            Err(error) => return Err(error.into()),
        };
        let id = match id {
            Some(id) => id.to_owned(),
            None => self.latest()?.id,
        };
        let manifest = self.requested(&id)?;
        let (_, unreadable) = self.readable()?;
        // A wrong or missing key fails before anything is written.
        let body = self.open_body(&manifest, key)?;
        let erasure_key = body.erasure_key.as_deref().and_then(ErasureKey::parse);
        let decisions = erasure_key
            .as_ref()
            .ok_or(BackupError::ErasureList)
            .and_then(|host| {
                self.decisions(&id, key, host, body.erasure_repository.as_deref(), false)
            });
        let (decisions, warning) = match decisions {
            Ok(decisions) => (decisions, None),
            Err(_) if allow_missing_erasures => {
                // A prepared decision may still be unsettled. Keep every
                // authenticated decision in the last published list.
                let known = erasure_key
                    .as_ref()
                    .and_then(|host| {
                        self.decisions(&id, key, host, body.erasure_repository.as_deref(), true)
                            .ok()
                    })
                    .unwrap_or_default();
                (known, Some(
                    "Erasure list unavailable or incomplete. Erased data may be present. Reconcile deletions before allowing access. This installation cannot update the source repository.".to_owned()
                ))
            }
            Err(_) => return Err(BackupError::ErasureList),
        };
        if !exists {
            create_private_dir(target)?;
        }
        // A crash between writing the first file and staging the decisions
        // must never expose an unguarded database to a subsequent start.
        // Two restores can target the same empty directory, even when
        // their repositories are different. Only the marker's creator may
        // write or clean up that target.
        let mut marker = match File::create_new(target.join(INCOMPLETE)) {
            Ok(marker) => marker,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                return Err(BackupError::TargetNotEmpty);
            }
            Err(error) => return Err(error.into()),
        };
        marker.write_all(id.as_bytes())?;
        marker.sync_all()?;
        drop(marker);
        sync_dir(target)?;
        for entry in fs::read_dir(target)? {
            if entry?.file_name() != INCOMPLETE {
                fs::remove_file(target.join(INCOMPLETE))?;
                return Err(BackupError::TargetNotEmpty);
            }
        }
        let result = self
            .restore_into(
                &manifest,
                &body,
                target,
                erasure_key.as_ref(),
                &decisions,
                warning.is_some(),
            )
            .and_then(|report| {
                fs::remove_file(target.join(INCOMPLETE))?;
                sync_dir(target)?;
                Ok(report)
            });
        match result {
            Ok(mut report) => {
                report.erasure_warning = warning;
                report.unreadable = unreadable;
                report.elapsed_ms = started.elapsed().as_millis() as u64;
                Ok(report)
            }
            Err(error) => {
                if let Ok(entries) = fs::read_dir(target) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path == target.join(INCOMPLETE) {
                            continue;
                        }
                        let _ = if path.is_dir() {
                            fs::remove_dir_all(path)
                        } else {
                            fs::remove_file(path)
                        };
                    }
                }
                if !target.join(crate::DATABASE).exists() {
                    let _ = fs::remove_file(target.join(INCOMPLETE));
                }
                Err(error)
            }
        }
    }

    fn restore_into(
        &self,
        manifest: &Manifest,
        body: &Body,
        target: &Path,
        erasure_key: Option<&ErasureKey>,
        decisions: &[(String, Erasure)],
        unverified: bool,
    ) -> Result<RestoreReport, BackupError> {
        let objects: BTreeMap<&str, &ObjectRef> = manifest
            .objects
            .iter()
            .map(|o| (o.id.as_str(), o))
            .collect();
        // A generation that mixes two checkpoints fails before any write.
        let (_, mut problems) = self.check_worlds(&objects, body);
        if !problems.is_empty() {
            return Err(BackupError::Damaged(problems));
        }
        let mut report = RestoreReport {
            erasures_staged: 0,
            erasure_warning: None,
            generation: manifest.id.clone(),
            created_at: manifest.created_at,
            files: 0,
            bytes: 0,
            store: body.store,
            worlds: 0,
            unreadable: Vec::new(),
            elapsed_ms: 0,
        };
        let mut directories = Vec::new();
        let mut worlds = Vec::new();
        for entry in &body.entries {
            // An older generation can carry a separate edge database with
            // pre-erasure enforcement data. Rebuild it from the authority.
            if source::edge_cache(&entry.path) {
                continue;
            }
            // Can be newer than the store snapshot, see the `source` module.
            if entry.kind == Kind::File
                && (source::node_dir(&entry.path, "cursor.json")
                    || source::node_dir(&entry.path, "restored"))
            {
                continue;
            }
            let destination = match entry.kind {
                Kind::Store => target.join(DUMP_FILE),
                _ => target.join(safe_relative(&entry.path)?),
            };
            if entry.kind == Kind::Directory {
                fs::create_dir_all(&destination)?;
                if source::node_dir(&entry.path, "instances") {
                    let marker = destination.with_file_name("restored");
                    let mut file = File::create(marker)?;
                    file.write_all(manifest.id.as_bytes())?;
                    file.sync_all()?;
                }
                directories.push((destination, entry.mode));
                continue;
            }
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = File::create_new(&destination)?;
            let mut hasher = blake3::Hasher::new();
            let mut failed = false;
            for chunk in &entry.chunks {
                match self.chunk_plain(&objects, chunk) {
                    Ok(plain) => {
                        hasher.update(&plain);
                        file.write_all(&plain)?;
                        report.bytes += plain.len() as u64;
                    }
                    Err(problem) => {
                        problems.push(format!("{}: {problem}", entry.path));
                        failed = true;
                        break;
                    }
                }
            }
            file.sync_all()?;
            if failed {
                continue;
            }
            if hasher.finalize().to_hex().as_str() != entry.digest {
                problems.push(format!("{}: content digest mismatch", entry.path));
                continue;
            }
            if let Some(name) = blob_name(&entry.path)
                && name != entry.digest
            {
                problems.push(format!("{}: blob digest mismatch", entry.path));
            }
            set_mode(&destination, entry.mode)?;
            if entry.kind == Kind::File {
                report.files += 1;
                if world_of(entry).is_some() {
                    worlds.push(entry.path.clone());
                }
            }
        }
        if !problems.is_empty() {
            return Err(BackupError::Damaged(problems));
        }
        let dump = target.join(DUMP_FILE);
        let (store, summary) = Store::import_snapshot(target, BufReader::new(File::open(&dump)?))?;
        if let Some(key) = erasure_key {
            key.install(target)?;
        }
        if unverified {
            store.quarantine_repository(self)?;
        }
        if !decisions.is_empty() {
            store.write(|tx| {
                for (id, decision) in decisions {
                    tx.put(REPLAY, id, decision, Some(0))?;
                    report.erasures_staged += 1;
                }
                Ok(())
            })?;
        }
        drop(store);
        fs::remove_file(&dump)?;
        if summary != body.store {
            return Err(BackupError::Damaged(vec![
                "store snapshot counts differ from the manifest".into(),
            ]));
        }
        for current in worlds {
            let control = target.join(safe_relative(&current)?);
            let Some(world) = control.parent().and_then(Path::parent) else {
                continue;
            };
            let text = fs::read_to_string(&control)?;
            let digest = source::current_checkpoint(&text).ok_or_else(|| {
                BackupError::Damaged(vec![format!("{current}: invalid manifest")])
            })?;
            copy_tree(&world.join(".atoll/checkpoints").join(digest), world)?;
            report.worlds += 1;
        }
        // Read-only directories are restored last so files could be written.
        for (directory, mode) in directories.into_iter().rev() {
            set_mode(&directory, mode)?;
        }
        Ok(report)
    }
}

/// The generations a policy keeps, given one more created at `incoming`.
/// `generations` are sorted, oldest first.
fn kept<'a>(
    generations: impl Iterator<Item = (&'a str, u64)>,
    policy: &Retention,
    expiry: Option<Expiry>,
    incoming: Option<u64>,
) -> BTreeSet<&'a str> {
    // Generation IDs are never empty.
    const INCOMING: &str = "";
    let mut pairs: Vec<(&str, u64)> = generations.collect();
    let newest = pairs.last().map(|(id, _)| *id);
    pairs.extend(incoming.map(|at| (INCOMING, at)));
    let mut keep = policy.keep(&pairs);
    keep.remove(INCOMING);
    keep.extend(newest);
    if let Some(expiry) = expiry {
        keep.retain(|id| {
            pairs
                .iter()
                .any(|(g, at)| g == id && !expiry.covers(id, *at))
        });
    }
    keep
}

fn object_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn safe_relative(path: &str) -> Result<PathBuf, BackupError> {
    let relative = Path::new(path);
    let safe = !path.is_empty()
        && relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !safe {
        return Err(BackupError::Damaged(vec![format!("unsafe path {path:?}")]));
    }
    Ok(relative.to_owned())
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match mode {
        Some(mode) => fs::set_permissions(path, fs::Permissions::from_mode(mode)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: Option<u32>) -> io::Result<()> {
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let destination = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir_all(&destination)?;
            copy_tree(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}

struct Writer<'a> {
    repo: &'a Repository,
    data: &'a Path,
    filter: Option<&'a dyn FileFilter>,
    erasure_key: &'a ErasureKey,
    active: FileErasures,
    dedup: &'a [u8; KEY_LEN],
    created: Vec<PathBuf>,
    referenced: BTreeMap<String, u64>,
    base: u64,
    added: u64,
    /// Bytes past the limit. From the first object that does not fit, the run
    /// only counts what it would add, so that the error names the full size.
    /// It never writes a generation then.
    counted: u64,
    limit: Option<u64>,
    /// Told each path right before its content is read.
    observe: &'a mut dyn FnMut(&str),
}

impl Writer<'_> {
    fn check_limit(&self, more: u64) -> Result<(), BackupError> {
        let needed = self.base + self.added + self.counted + more;
        match self.limit {
            Some(limit) if needed > limit => Err(BackupError::LimitReached { limit, needed }),
            _ => Ok(()),
        }
    }

    fn put(&mut self, plain: &[u8]) -> Result<Chunk, BackupError> {
        let key = chunk_key(self.dedup, plain);
        // A chunk key encrypts only this exact content, so the zero nonce is
        // never reused with different plaintext.
        let sealed = keys::seal(&key, NONCE, CHUNK_AAD, plain)?;
        let id = blake3::hash(&sealed).to_hex().to_string();
        if !self.referenced.contains_key(&id) {
            let path = self.repo.object_path(&id);
            let intact = fs::read(&path).is_ok_and(|bytes| bytes == sealed);
            let size = sealed.len() as u64;
            if !intact && (self.counted > 0 || self.check_limit(size).is_err()) {
                self.counted += size;
            } else if !intact {
                let dir = path.parent().ok_or(BackupError::Crypto)?;
                let fresh = !path.exists();
                fs::create_dir_all(dir)?;
                write_atomic(dir, &id[2..], &sealed)?;
                if fresh {
                    self.created.push(path);
                }
                self.added += size;
            }
            self.referenced.insert(id.clone(), size);
        }
        Ok(Chunk {
            object: id,
            key: encode_hex(&key[..]),
        })
    }

    fn entry(
        &mut self,
        path: String,
        kind: Kind,
        mode: Option<u32>,
        mut reader: impl Read,
    ) -> Result<Entry, BackupError> {
        let mut hasher = blake3::Hasher::new();
        let mut chunks = Vec::new();
        let mut buffer = Zeroizing::new(vec![0; CHUNK]);
        let mut size = 0;
        loop {
            let n = fill(&mut reader, &mut buffer)?;
            if n == 0 && !chunks.is_empty() {
                break;
            }
            hasher.update(&buffer[..n]);
            size += n as u64;
            chunks.push(self.put(&buffer[..n])?);
            if n < CHUNK {
                break;
            }
        }
        Ok(Entry {
            path,
            kind,
            mode,
            size,
            digest: hasher.finalize().to_hex().to_string(),
            chunks,
        })
    }

    /// When a file changes, return its original hash as well. A missing file
    /// with no original hash disappeared during the copy.
    fn item(
        &mut self,
        item: source::Item,
        original: &mut Option<blake3::Hash>,
    ) -> Result<Option<Entry>, BackupError> {
        if item.directory {
            return Ok(Some(Entry {
                path: item.relative,
                kind: Kind::Directory,
                mode: item.mode,
                size: 0,
                digest: String::new(),
                chunks: Vec::new(),
            }));
        }
        (self.observe)(&item.relative);
        let file = match File::open(&item.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if let Some(filter) = self.filter.filter(|f| f.includes(&item.path)) {
            const MAX: u64 = 64 * 1024 * 1024;
            let mut bytes = Zeroizing::new(Vec::new());
            file.take(MAX + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX {
                return Err(BackupError::DamagedSource(
                    "A file needing privacy review exceeds 64 MiB".into(),
                ));
            }
            *original = Some(blake3::hash(&bytes));
            let edit = filter.edit(self.data, &item.path, &bytes, &self.active)?;
            let content = match &edit {
                FileEdit::Keep => bytes.as_slice(),
                FileEdit::Replace(data) => data.as_slice(),
                FileEdit::Remove => return Ok(None),
            };
            return self
                .entry(item.relative, Kind::File, item.mode, content)
                .map(Some);
        }
        self.entry(item.relative, Kind::File, item.mode, BufReader::new(file))
            .map(Some)
    }

    /// Store one world from a single checkpoint. Its server may supersede and
    /// prune that checkpoint meanwhile; then start over with the current one.
    fn world(&mut self, world: &source::World) -> Result<Vec<Entry>, BackupError> {
        let referenced = self.referenced.clone();
        let counted = self.counted;
        let mut last = BackupError::DamagedSource("world checkpoint".into());
        for _ in 0..WORLD_ATTEMPTS {
            match self.world_once(world) {
                Err(error @ BackupError::DamagedSource(_)) => last = error,
                Err(BackupError::Io(error)) if error.kind() == ErrorKind::NotFound => {
                    last = error.into();
                }
                done => return done,
            }
            self.referenced.clone_from(&referenced);
            // What was written stays and is found again. What was only counted
            // would be counted twice.
            self.counted = counted;
        }
        Err(last)
    }

    fn world_once(&mut self, world: &source::World) -> Result<Vec<Entry>, BackupError> {
        // Held until every file is read.
        let Some(source::Held { items, hold: _hold }) = source::world(world)? else {
            return Ok(Vec::new());
        };
        // Verify the original tree even for files that are redacted or
        // omitted. Never write the original private chunks to the repository.
        let current = items
            .iter()
            .find(|item| item.content.is_some())
            .ok_or_else(|| BackupError::DamagedSource("Missing checkpoint manifest".into()))?;
        let manifest = current.content.clone().unwrap_or_default();
        let current_path = current.relative.clone();
        let current_mode = current.mode;
        let world = current_path
            .strip_suffix("/.atoll/CURRENT")
            .ok_or_else(|| BackupError::DamagedSource("Invalid checkpoint path".into()))?;
        let digest = source::current_checkpoint(&manifest)
            .ok_or_else(|| BackupError::DamagedSource("Invalid checkpoint manifest".into()))?;
        let base = format!("{world}/.atoll/checkpoints/{digest}");
        let prefix = format!("{base}/");
        let mut before = source::TreeHash::default();
        let mut after = source::TreeHash::default();
        let mut entries = Vec::new();
        for item in items {
            let path = item.relative.clone();
            if item.content.is_some() {
                (self.observe)(&path);
                continue;
            }
            let mut original = None;
            let copied = self.item(item, &mut original)?;
            if copied.is_none() && original.is_none() {
                return Err(BackupError::DamagedSource(format!(
                    "{path} disappeared while it was read"
                )));
            }
            if let Some(inner) = path.strip_prefix(&prefix) {
                let hash = copied
                    .as_ref()
                    .filter(|e| e.kind == Kind::File)
                    .map(|e| blake3::Hash::from_hex(&e.digest))
                    .transpose()
                    .map_err(|_| BackupError::Crypto)?;
                before.add(inner, original.or(hash));
                if copied.is_some() {
                    after.add(inner, hash);
                }
            }
            entries.extend(copied);
        }
        if before.finish() != digest {
            return Err(BackupError::DamagedSource(format!(
                "{world}: the files do not match checkpoint {digest}"
            )));
        }
        let next = after.finish();
        if next != digest {
            for entry in &mut entries {
                if let Some(rest) = entry.path.strip_prefix(&base) {
                    entry.path = format!("{world}/.atoll/checkpoints/{next}{rest}");
                }
            }
        }
        let updated = manifest.replace(digest, &next);
        check_world(&entries, world, &updated).map_err(BackupError::DamagedSource)?;
        entries.push(self.entry(current_path, Kind::File, current_mode, updated.as_bytes())?);
        Ok(entries)
    }
}

impl Store {
    /// Install the local node's file owner on this handle and its clones.
    pub fn with_backup_filter(mut self, filter: impl FileFilter + 'static) -> Self {
        self.file_filter = Some(std::sync::Arc::new(filter));
        self
    }

    /// Refuse a data directory left halfway through an offline restore.
    pub fn check_restore(&self) -> crate::Result<()> {
        if self.data_dir().join(INCOMPLETE).try_exists()? {
            return Err(atoll_types::ApiError::new(atoll_types::ErrorCode::Unavailable,
                "Restore did not finish. Restore again into an empty directory before starting Atoll").into());
        }
        Ok(())
    }

    /// Write a new generation of this installation to `repo` while the
    /// installation keeps running. Writers are not blocked; blob collection
    /// waits until the generation is complete so that every blob the store
    /// snapshot references is still present when it is copied.
    pub fn backup(
        &self,
        repo: &Repository,
        options: &BackupOptions,
    ) -> Result<GenerationSummary, BackupError> {
        self.backup_observed(repo, options, &mut |_| ())
    }

    /// [`Self::backup`] that reports each path right before it reads the
    /// content. Tests change the source at an exact moment with it.
    #[doc(hidden)]
    pub fn backup_observed(
        &self,
        repo: &Repository,
        options: &BackupOptions,
        observe: &mut dyn FnMut(&str),
    ) -> Result<GenerationSummary, BackupError> {
        let _lock = repo.lock()?;
        let recipient = repo.recipient()?;
        self.check_restore()?;
        if self.read(|tx| Ok(!tx.scan(REPLAY)?.is_empty()))? {
            return Err(BackupError::ErasureList);
        }
        let erasure_key = self.erasure_key()?;
        let active = self.read(|tx| {
            let queued = tx.scan(FILE_ERASURES)?;
            FileErasures::verify(&erasure_key, queued.iter().map(|(_, row)| &row.value))
        })?;
        let filter = if active.is_empty() {
            None
        } else {
            Some(
                self.file_filter
                    .as_deref()
                    .ok_or(BackupError::ErasureList)?,
            )
        };
        self.sync_erasures_locked(repo, &erasure_key, &recipient)?;
        let created_at = options.created_at.unwrap_or_else(now);
        let mut suffix = [0u8; 4];
        getrandom::fill(&mut suffix).map_err(|_| BackupError::Random)?;
        let id = format!("{created_at:011}-{}", encode_hex(&suffix));
        let mut writer = Writer {
            repo,
            data: self.data_dir(),
            filter,
            erasure_key: &erasure_key,
            active,
            dedup: &options.dedup_key,
            created: Vec::new(),
            referenced: BTreeMap::new(),
            base: repo.usage()?,
            added: 0,
            counted: 0,
            limit: options.max_bytes,
            observe,
        };
        let result = self
            .blobs()
            .pinned(|| self.write_generation(&mut writer, &recipient, &id, created_at))
            .map_err(BackupError::from)
            .and_then(|result| result);
        match result {
            Ok(summary) => Ok(summary),
            Err(error) => {
                // Only objects this run created; existing generations keep theirs.
                for path in &writer.created {
                    let _ = fs::remove_file(path);
                }
                Err(error)
            }
        }
    }

    fn write_generation(
        &self,
        writer: &mut Writer<'_>,
        recipient: &Recipient,
        id: &str,
        created_at: u64,
    ) -> Result<GenerationSummary, BackupError> {
        let data = self.data_dir();
        let mut dump = tempfile::Builder::new()
            .prefix(".backup-dump-")
            .tempfile_in(data)
            // About the data directory, not about space in the repository.
            .map_err(|error| BackupError::Store(Box::new(error.into())))?;
        let store = self.export_filtered_snapshot(
            io::BufWriter::new(dump.as_file_mut()),
            super::erasures::generation_row,
        )?;
        let mut entries = vec![writer.entry(
            STORE_ENTRY.into(),
            Kind::Store,
            None,
            BufReader::new(dump.reopen()?),
        )?];
        drop(dump);
        let mut worlds = 0;
        for listed in source::collect(data)? {
            let item = match listed {
                source::Listed::Item(item) => item,
                source::Listed::World(world) => {
                    let copied = writer.world(&world)?;
                    worlds += usize::from(!copied.is_empty());
                    entries.extend(copied);
                    continue;
                }
            };
            // Removed between listing and reading, such as a stopped instance.
            let Some(entry) = writer.item(item, &mut None)? else {
                continue;
            };
            if let Some(name) = blob_name(&entry.path)
                && name != entry.digest
            {
                return Err(BackupError::DamagedSource(format!(
                    "blob {name} does not match its digest"
                )));
            }
            entries.push(entry);
        }
        let body = Body {
            entries,
            store,
            erasure_key: Some(writer.erasure_key.encode()),
            erasure_repository: writer.repo.erasure_repository()?,
        };
        let data_key = keys::random_key()?;
        let mut manifest = Manifest {
            format: FORMAT,
            id: id.into(),
            created_at,
            objects: writer
                .referenced
                .iter()
                .map(|(id, size)| ObjectRef {
                    id: id.clone(),
                    size: *size,
                })
                .collect(),
            worlds: Some(worlds),
            key: recipient.wrap(&data_key)?,
            body: String::new(),
        };
        let plain = Zeroizing::new(serde_json::to_vec(&body)?);
        manifest.body = encode_hex(&keys::seal(&data_key, NONCE, &manifest.aad(), &plain)?);
        let bytes = serde_json::to_vec(&manifest)?;
        writer.check_limit(bytes.len() as u64)?;
        write_atomic(
            &writer.repo.root.join("generations"),
            &format!("{id}.json"),
            &bytes,
        )?;
        Ok(manifest.summary())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Rewrite a generation with one world file under another name, as an
    /// older version could have mixed two checkpoints. Every object, every
    /// digest and the seal stay valid.
    fn mix(repo: &Repository, id: &str, key: &RecoveryKey) -> TestResult {
        let manifest = repo.read_manifest(id)?;
        let mut body = repo.open_body(&manifest, key)?;
        let entry = body
            .entries
            .iter_mut()
            .find(|entry| entry.path.ends_with("/level.dat"))
            .ok_or("no world file")?;
        entry.path = entry.path.replace("level.dat", "other.dat");
        reseal(repo, manifest, body)
    }

    fn reseal(repo: &Repository, mut manifest: Manifest, body: Body) -> TestResult {
        let id = &manifest.id;
        let data_key = keys::random_key()?;
        manifest.key = repo.recipient()?.wrap(&data_key)?;
        let plain = serde_json::to_vec(&body)?;
        manifest.body = encode_hex(&keys::seal(&data_key, NONCE, &manifest.aad(), &plain)?);
        write_atomic(
            &repo.root.join("generations"),
            &format!("{id}.json"),
            &serde_json::to_vec(&manifest)?,
        )?;
        Ok(())
    }

    #[test]
    fn the_edge_rebuilds_its_cache_even_when_an_old_backup_contains_one() -> TestResult {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("control");
        let store = Store::open(&data)?;
        let edge = data.join("proxy/sanctions");
        fs::create_dir_all(&edge)?;
        fs::write(edge.join("atoll.redb"), b"stale edge")?;
        fs::write(data.join("proxy/fixture"), b"legacy edge")?;
        let key = RecoveryKey::generate()?;
        let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
        let id = store
            .backup(
                &repo,
                &BackupOptions {
                    dedup_key: Zeroizing::new([7; KEY_LEN]),
                    max_bytes: None,
                    created_at: None,
                },
            )?
            .id;
        let manifest = repo.read_manifest(&id)?;
        let mut body = repo.open_body(&manifest, &key)?;
        assert!(
            !body
                .entries
                .iter()
                .any(|entry| source::edge_cache(&entry.path))
        );
        let fixture = body
            .entries
            .iter_mut()
            .find(|entry| entry.path == "proxy/fixture")
            .ok_or("missing fixture")?;
        fixture.path = "proxy/sanctions/atoll.redb".into();
        reseal(&repo, manifest, body)?;
        let target = dir.path().join("restored");
        repo.restore(None, &key, &target)?;
        assert!(!target.join("proxy/sanctions").exists());
        Ok(())
    }

    #[test]
    fn a_generation_with_files_of_another_checkpoint_is_refused() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("control"))?;
        let world = dir.path().join("control/node/survival/world");
        let staging = dir.path().join("staging");
        fs::create_dir_all(&staging)?;
        fs::write(staging.join("level.dat"), b"level")?;
        let digest = source::checkpoint_digest(&staging)?;
        fs::create_dir_all(world.join(".atoll/checkpoints"))?;
        fs::rename(&staging, world.join(".atoll/checkpoints").join(&digest))?;
        fs::write(
            world.join(".atoll/CURRENT"),
            format!("generation = 1\ndigest = \"{digest}\"\n"),
        )?;
        let key = RecoveryKey::generate()?;
        let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
        let options = BackupOptions {
            dedup_key: Zeroizing::new([7; KEY_LEN]),
            max_bytes: None,
            created_at: Some(1_000),
        };
        let id = store.backup(&repo, &options)?.id;
        assert!(repo.verify(&id, Some(&key))?.problems.is_empty());

        mix(&repo, &id, &key)?;
        // Without the key only the objects can be checked, and those are fine.
        assert!(repo.verify(&id, None)?.problems.is_empty());
        let report = repo.verify(&id, Some(&key))?;
        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        assert!(report.problems[0].contains("do not match checkpoint"));
        let target = dir.path().join("restored");
        let refused = repo.restore(None, &key, &target);
        assert!(
            matches!(&refused, Err(BackupError::Damaged(problems)) if *problems == report.problems)
        );
        // Refused before anything was written.
        assert_eq!(fs::read_dir(&target)?.count(), 0);
        Ok(())
    }
}
