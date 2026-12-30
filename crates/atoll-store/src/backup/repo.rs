//! Repository layout, generation writing, verification, pruning and restore.

pub(in crate::backup) mod directory;
mod identity;
mod objects;
mod order;
mod restore;
mod space;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufReader, ErrorKind, Read, Seek},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{
    BackupError, Recipient, RecoveryKey, Retention,
    keys::{self, KEY_LEN, SecretKey, WrappedKey, decode_bytes, encode_hex},
    source,
};
use super::{ErasureKey, REPLAY};
use crate::{DumpSummary, ReadTransaction, Storage, Store};

const INCOMPLETE: &str = ".backup-restore-incomplete";
const CONFIG: &str = "atoll-backup.json";
const FORMAT: u32 = 1;
const CHUNK: usize = 4 * 1024 * 1024;
const STORE_ENTRY: &str = "store snapshot";
const CHUNK_AAD: &[u8] = b"atoll.backup.chunk.v1";
const CHUNK_CONTEXT: &[u8] = b"atoll backup v1 chunk key\0";
const NONCE: [u8; 12] = [0; 12];
/// Listings of one world per generation. A retry is needed only when its
/// server published and pruned checkpoints while the files were read.
const WORLD_ATTEMPTS: usize = 5;

#[derive(Default, Serialize, Deserialize)]
struct Config {
    format: u32,
    recipient: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    erasures: bool,
    #[serde(default)]
    sequence: u64,
    #[serde(default)]
    upgrading_shards: bool,
    #[serde(flatten)]
    extensions: BTreeMap<String, serde_json::Value>,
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
    #[serde(default)]
    sequence: u64,
    #[serde(default)]
    erasure_revision: u64,
    objects: Vec<ObjectRef>,
    /// Worlds whose files were matched to the checkpoint their manifest names
    /// before this generation was written. Absent in older generations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worlds: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oldest_checkpoint: Option<u64>,
    key: WrappedKey,
    body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checksum: Option<String>,
}

impl Manifest {
    // A public checksum detects accidental damage to the wrapped key and
    // encrypted file list during keyless inventory. Only keyed verification
    // can authenticate that list and check the contents it describes.
    fn encoded(&mut self) -> Result<Vec<u8>, BackupError> {
        self.checksum = None;
        self.checksum = Some(
            blake3::hash(&serde_json::to_vec(self)?)
                .to_hex()
                .to_string(),
        );
        Ok(serde_json::to_vec(self)?)
    }

    fn intact(&mut self) -> Result<bool, BackupError> {
        let Some(expected) = self.checksum.take() else {
            return Ok(self.sequence == 0
                && self.erasure_revision == 0
                && self
                    .id
                    .split_once('-')
                    .is_some_and(|(_, suffix)| suffix.len() == 8));
        };
        let valid = blake3::hash(&serde_json::to_vec(self)?).to_hex().as_str() == expected;
        self.checksum = Some(expected);
        Ok(valid)
    }

    fn aad(&self) -> Vec<u8> {
        let mut aad = format!(
            "atoll.backup.body.v1\0{}\0{}\0{}",
            self.id, self.created_at, self.format
        );
        if self.sequence != 0 {
            aad.push_str(&format!(
                "\0sequence:{}\0erasures:{}",
                self.sequence, self.erasure_revision
            ));
        }
        if let Some(at) = self.oldest_checkpoint {
            aad.push_str(&format!("\0oldest:{at}"));
        }
        for object in &self.objects {
            aad.push_str(&format!("\0{}:{}", object.id, object.size));
        }
        aad.into_bytes()
    }

    fn summary(&self) -> GenerationSummary {
        GenerationSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            sequence: self.sequence,
            oldest_checkpoint: self.oldest_checkpoint,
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
    /// Generation identifier.
    pub id: String,
    /// Creation time in Unix seconds.
    pub created_at: u64,
    /// Publication order. Legacy generations have sequence zero.
    #[serde(default)]
    pub sequence: u64,
    /// Oldest captured world checkpoint publication in Unix seconds, if known.
    #[serde(default)]
    pub oldest_checkpoint: Option<u64>,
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

/// High water mark of the erasures due for expiry. A generation whose
/// transaction preceded any of these decisions may still hold erased data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expiry {
    /// Revision of the newest decision due, independent of wall time.
    pub revision: u64,
}

impl Expiry {
    fn covers(self, erasure_revision: u64) -> bool {
        erasure_revision < self.revision
    }
}

struct Listed {
    erasure_revision: u64,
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
                .all(|g| expiry.covers(g.erasure_revision))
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
        self.plan_for(policy, expiry, None, &BTreeMap::new())
    }

    fn plan_for(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
        incoming: Option<u64>,
        pinned: &BTreeMap<String, u64>,
    ) -> PrunePlan {
        let pairs = self.generations.iter().map(|g| {
            (
                g.summary.id.as_str(),
                g.summary.created_at,
                g.erasure_revision,
            )
        });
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
        let mut held = objects(&kept);
        held.extend(pinned.clone());
        let manifests: u64 = removed.iter().map(|g| g.manifest).sum();
        let unused: u64 = objects(&removed)
            .iter()
            .filter(|(id, _)| self.unreadable.is_empty() && !held.contains_key(*id))
            .map(|(_, size)| size)
            .sum();
        let summaries = |list: Vec<&Listed>| list.into_iter().map(|g| g.summary.clone()).collect();
        PrunePlan {
            bytes_freed: manifests + unused,
            bytes_kept: held.values().sum::<u64>() + kept.iter().map(|g| g.manifest).sum::<u64>(),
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
    /// Bytes of retained readable manifests and distinct objects they use.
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
    pub(super) folder: std::sync::Arc<File>,
    objects_dir: std::sync::Arc<File>,
    generations_dir: std::sync::Arc<File>,
    recipient: Recipient,
    id: std::sync::Arc<std::sync::OnceLock<String>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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
    (entry.kind == Kind::File && !source::retained(&entry.path))
        .then(|| entry.path.strip_suffix("/.atoll/CURRENT"))
        .flatten()
}

/// Whether the entries of `world` are exactly the checkpoint `manifest`
/// names. See [`source::TreeHash`].
fn check_world(entries: &[Entry], world: &str, manifest: &str) -> Result<(), String> {
    let digest = source::current_checkpoint(manifest)
        .ok_or_else(|| "invalid checkpoint manifest".to_owned())?;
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
                return Err("the world includes files of another checkpoint".into());
            }
        };
        let content = match entry.kind {
            Kind::Directory => None,
            _ => Some(
                blake3::Hash::from_hex(&entry.digest)
                    .map_err(|_| "invalid checkpoint content digest".to_owned())?,
            ),
        };
        tree.add(inner, content);
    }
    if !present {
        return Err("the checkpoint files are missing".into());
    }
    if tree.finish() != digest {
        return Err("the files do not match checkpoint contents".into());
    }
    Ok(())
}

impl Repository {
    fn valid_id(id: &str) -> bool {
        let Some((time, suffix)) = id.split_once('-') else {
            return false;
        };
        (11..=20).contains(&time.len())
            && time.bytes().all(|b| b.is_ascii_digit())
            && matches!(suffix.len(), 8 | 32)
            && suffix
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }

    fn read_manifest(&self, id: &str) -> Result<Manifest, BackupError> {
        if !Self::valid_id(id) {
            return Err(BackupError::UnknownGeneration(id.into()));
        }
        let bytes = match directory::read(&self.manifests()?, &format!("{id}.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(BackupError::UnknownGeneration(id.into()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut manifest: Manifest = serde_json::from_slice(&bytes)?;
        if manifest.format > FORMAT {
            return Err(BackupError::NewerFormat(manifest.format));
        }
        if manifest.id != id
            || !manifest.intact()?
            || manifest.objects.iter().any(|o| !object_id(&o.id))
        {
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
                reason: "invalid or unavailable manifest".into(),
            },
        })
    }

    /// The readable manifests, oldest first, and the file names of the others.
    fn readable(&self) -> Result<(Vec<Manifest>, Vec<String>), BackupError> {
        let mut manifests = Vec::new();
        let mut unreadable = Vec::new();
        let dir = self.manifests()?;
        for name in directory::names(&dir)? {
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
                    if directory::open_file(&dir, name.as_ref())
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound) => {}
                Err(_) if Self::valid_id(id) => unreadable.push(name.to_owned()),
                Err(_) => unreadable.push("unrecognized manifest".into()),
            }
        }
        manifests.sort_by(|a, b| {
            a.sequence
                .cmp(&b.sequence)
                .then(a.created_at.cmp(&b.created_at))
                .then(a.id.cmp(&b.id))
        });
        unreadable.sort_unstable();
        Ok((manifests, unreadable))
    }

    /// Every generation that can be read, oldest first.
    /// [`Inventory::unreadable`] names the others.
    pub fn generations(&self) -> Result<Vec<GenerationSummary>, BackupError> {
        let _lease = self.read_lock()?;
        let (manifests, _) = self.readable()?;
        Ok(manifests.iter().map(Manifest::summary).collect())
    }

    fn check_object(&self, object: &ObjectRef) -> Result<Vec<u8>, String> {
        let bytes = match self.read_object(&object.id) {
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
        let _lease = self.read_lock()?;
        let manifest = self.requested(id)?;
        let (_, unreadable) = self.readable()?;
        self.verify_locked(manifest, key, unreadable)
    }

    /// Check the newest publication without silently substituting an older one.
    /// Keep the read lease while checking any fallback named in the report.
    pub fn verify_latest(&self, key: Option<&RecoveryKey>) -> Result<VerifyReport, BackupError> {
        let _lease = self.read_lock()?;
        let (mut manifests, unreadable) = self.readable()?;
        let Some(newest) = manifests.pop() else {
            if unreadable.is_empty() {
                return Err(BackupError::Empty);
            }
            return Err(BackupError::Damaged(
                unreadable
                    .into_iter()
                    .map(|name| format!("cannot read manifest {name}"))
                    .collect(),
            ));
        };
        if key.is_some_and(|key| key.recipient() != self.recipient) {
            return Err(BackupError::WrongRecoveryKey);
        }
        let generation = newest.id.clone();
        let objects = newest.objects.len();
        let mut report = self
            .verify_locked(newest, key, Vec::new())
            .unwrap_or_else(|error| VerifyReport {
                generation,
                objects,
                entries: None,
                worlds: None,
                problems: vec![error.to_string()],
                unreadable: Vec::new(),
            });
        report.unreadable = unreadable;
        let intact = report.problems.is_empty();
        // An unreadable manifest has no trustworthy publication sequence.
        for name in &report.unreadable {
            report.problems.push(format!(
                "Cannot establish the newest generation because manifest {name} is unreadable"
            ));
        }
        if report.problems.is_empty() {
            return Ok(report);
        }
        if intact {
            report.problems.push(format!(
                "Generation {} passed verification",
                report.generation
            ));
            return Ok(report);
        }
        report.problems.insert(
            0,
            format!("Generation {} failed verification", report.generation),
        );
        for candidate in manifests.into_iter().rev() {
            let id = candidate.id.clone();
            let reason = match self.verify_locked(candidate, key, Vec::new()) {
                Ok(older) if older.problems.is_empty() => {
                    report
                        .problems
                        .push(format!("Older generation {id} passed verification"));
                    break;
                }
                Ok(older) => older.problems.join(", "),
                Err(error) => error.to_string(),
            };
            report.problems.push(format!(
                "Older generation {id} failed verification. {reason}"
            ));
        }
        Ok(report)
    }

    fn verify_locked(
        &self,
        manifest: Manifest,
        key: Option<&RecoveryKey>,
        unreadable: Vec<String>,
    ) -> Result<VerifyReport, BackupError> {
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
        let _lease = self.read_lock()?;
        self.latest_locked().map(|(manifest, _)| manifest.summary())
    }

    fn latest_locked(&self) -> Result<(Manifest, Vec<String>), BackupError> {
        let (manifests, mut unreadable) = self.complete()?;
        for manifest in manifests.into_iter().rev() {
            if self.verified_survivor(&manifest) {
                return Ok((manifest, unreadable));
            }
            unreadable.push(format!("{}.json", manifest.id));
        }
        if unreadable.is_empty() {
            return Err(BackupError::Empty);
        }
        Err(BackupError::Damaged(
            unreadable
                .iter()
                .map(|name| format!("generation {name} is damaged or incomplete"))
                .collect(),
        ))
    }

    /// Authenticate all erasure decisions and count those for the requested
    /// generation, without staging them or changing the repository.
    pub fn verify_erasures(&self, id: &str, recovery: &RecoveryKey) -> Result<usize, BackupError> {
        let _lease = self.read_lock()?;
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

    /// Remove generations outside retention and collect unreferenced objects.
    /// Expiry excludes snapshots taken before the erasure decision from all
    /// retention slots. Deletion waits for a verified replacement.
    pub fn prune(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
    ) -> Result<PruneReport, BackupError> {
        let _lock = self.lock()?;
        self.delete_locked(policy, expiry, None, &BTreeMap::new(), None)
    }

    /// Read what is in the repository once, to plan retention from it.
    pub fn inventory(&self) -> Result<Inventory, BackupError> {
        let _lease = self.read_lock()?;
        self.inventory_locked()
    }

    /// Evaluate possible replacements for scheduled cleanup. Read object
    /// contents only if the policy would actually evict a generation.
    pub fn retention_inventory(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
    ) -> Result<Inventory, BackupError> {
        let _lease = self.read_lock()?;
        self.listed(self.candidates(policy, expiry, None, None)?)
    }

    /// A quick listing for display, without waiting for a writer or hashing
    /// the entire repository.
    /// Use inventory for retention planning.
    pub fn catalogue(&self) -> Result<Inventory, BackupError> {
        let _lease = self.try_read_lock()?;
        self.listed(self.complete()?)
    }

    fn inventory_locked(&self) -> Result<Inventory, BackupError> {
        self.listed(self.verified()?)
    }

    fn listed(
        &self,
        (manifests, unreadable): (Vec<Manifest>, Vec<String>),
    ) -> Result<Inventory, BackupError> {
        let dir = self.manifests()?;
        let generations = manifests
            .into_iter()
            .map(|manifest| Listed {
                manifest: directory::open_file(&dir, format!("{}.json", manifest.id).as_ref())
                    .and_then(|file| file.metadata())
                    .map_or(0, |m| m.len()),
                summary: manifest.summary(),
                erasure_revision: manifest.erasure_revision,
                objects: manifest.objects,
            })
            .collect();
        Ok(Inventory {
            generations,
            unreadable,
        })
    }

    /// Remove approved generations that are still outside retention.
    pub fn remove(
        &self,
        ids: &BTreeSet<String>,
        policy: &Retention,
    ) -> Result<PruneReport, BackupError> {
        self.remove_expiring(ids, policy, None)
    }

    /// Recheck the approved deletion against today's intact survivors. A
    /// damaged slot winner can make its predecessor necessary again.
    pub fn remove_expiring(
        &self,
        ids: &BTreeSet<String>,
        policy: &Retention,
        expiry: Option<Expiry>,
    ) -> Result<PruneReport, BackupError> {
        let _lock = self.lock()?;
        self.delete_locked(policy, expiry, None, &BTreeMap::new(), Some(ids))
    }

    fn delete_locked(
        &self,
        policy: &Retention,
        expiry: Option<Expiry>,
        incoming: Option<u64>,
        pinned: &BTreeMap<String, u64>,
        approved: Option<&BTreeSet<String>>,
    ) -> Result<PruneReport, BackupError> {
        let (manifests, unreadable) = self.candidates(policy, expiry, incoming, approved)?;
        let mut keep = slots(&manifests, policy, expiry, incoming);
        if !manifests.is_empty()
            && (keep.is_empty()
                || approved.is_some_and(|ids| manifests.iter().all(|m| ids.contains(&m.id))))
        {
            return Err(BackupError::NoReplacement);
        }
        // An approval is an upper bound on deletion. Other generations
        // stay even when they did not win a retention slot.
        if let Some(ids) = approved {
            keep.extend(
                manifests
                    .iter()
                    .filter(|m| !ids.contains(&m.id))
                    .map(|m| m.id.as_str()),
            );
        }
        let mut report = PruneReport {
            unreadable,
            ..PruneReport::default()
        };
        let mut referenced: BTreeSet<_> = pinned.keys().cloned().collect();
        for manifest in &manifests {
            if keep.contains(manifest.id.as_str()) {
                report.kept.push(manifest.id.clone());
                referenced.extend(manifest.objects.iter().map(|o| o.id.clone()));
            }
        }
        // Manifests go first, so an interruption leaves only unreferenced
        // objects behind, which the next prune removes.
        let generations = self.manifests()?;
        for manifest in &manifests {
            if !keep.contains(manifest.id.as_str()) {
                let name = format!("{}.json", manifest.id);
                report.bytes_freed += directory::open_file(&generations, name.as_ref())?
                    .metadata()?
                    .len();
                directory::remove(&generations, &name)?;
                report.removed.push(manifest.id.clone());
            }
        }
        generations.sync_all()?;
        self.collect_objects(&referenced, &mut report)?;
        report.bytes_held = self.usage()?;
        report.over_limit = policy.max_bytes.is_some_and(|max| report.bytes_held > max);
        Ok(report)
    }
}

fn slots<'a>(
    manifests: &'a [Manifest],
    policy: &Retention,
    expiry: Option<Expiry>,
    incoming: Option<u64>,
) -> BTreeSet<&'a str> {
    kept(
        manifests
            .iter()
            .map(|m| (m.id.as_str(), m.created_at, m.erasure_revision)),
        policy,
        expiry,
        incoming,
    )
}

/// The generations a policy keeps, given one more created at `incoming`.
/// `generations` are sorted, oldest first.
fn kept<'a>(
    generations: impl Iterator<Item = (&'a str, u64, u64)>,
    policy: &Retention,
    expiry: Option<Expiry>,
    incoming: Option<u64>,
) -> BTreeSet<&'a str> {
    // Generation IDs are never empty.
    const INCOMING: &str = "";
    let mut pairs: Vec<(&str, u64)> = generations
        .filter(|(_, _, revision)| !expiry.is_some_and(|e| e.covers(*revision)))
        .map(|(id, at, _)| (id, at))
        .collect();
    let newest = pairs.last().map(|(id, _)| *id);
    pairs.extend(incoming.map(|at| (INCOMING, at)));
    let mut keep = policy.keep(&pairs);
    keep.remove(INCOMING);
    keep.extend(newest);
    keep
}

fn object_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

struct Writer<'a> {
    repo: &'a Repository,
    erasure_key: &'a ErasureKey,
    dedup: &'a [u8; KEY_LEN],
    created: Vec<objects::Created>,
    publishing: bool,
    oldest_checkpoint: Option<u64>,
    data: &'a Path,
    policy: Option<&'a Retention>,
    spill: space::Spill,
    referenced: BTreeMap<String, u64>,
    base: u64,
    added: u64,
    /// Bytes still needed. After the first object that does not fit, measure
    /// the remainder and stage the ciphertext if retention can make room.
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
            let size = sealed.len() as u64;
            let intact = match self.repo.intact_object(&id, size) {
                Ok(true) => true,
                Ok(false) => {
                    return Err(BackupError::Damaged(vec![format!(
                        "object {id} is damaged"
                    )]));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            if !intact {
                self.write_or_count(&id, &sealed)?;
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

    /// A vanished source must never silently disappear from the generation.
    fn item(&mut self, item: source::Item) -> Result<Entry, BackupError> {
        if item.directory {
            return Ok(Entry {
                path: item.relative,
                kind: Kind::Directory,
                mode: item.mode,
                size: 0,
                digest: String::new(),
                chunks: Vec::new(),
            });
        }
        (self.observe)(&item.relative);
        if let Some(content) = item.content {
            return self.entry(item.relative, Kind::File, item.mode, content.as_bytes());
        }
        let file = item.open()?;
        let entry = self.entry(
            item.relative.clone(),
            Kind::File,
            item.mode,
            BufReader::new(&file),
        )?;
        item.check(&file)?;
        Ok(entry)
    }

    /// Store one world from a single checkpoint. Its server may supersede and
    /// prune that checkpoint meanwhile; then start over with the current one.
    fn world(&mut self, world: &source::World) -> Result<Vec<Entry>, BackupError> {
        let referenced = self.referenced.clone();
        let counted = self.counted;
        let staged = self.spill.position();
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
            self.spill.rollback(staged, counted)?;
        }
        Err(last)
    }

    fn world_once(&mut self, world: &source::World) -> Result<Vec<Entry>, BackupError> {
        // Held until every file is read.
        let source::Held {
            items,
            hold: _hold,
            published_at,
        } = source::world(world)?;
        let mut manifest = None;
        let mut entries = Vec::new();
        for item in items {
            if item.content.is_some() {
                manifest.clone_from(&item.content);
            }
            entries.push(self.item(item)?);
        }
        if !entries.iter().any(|entry| world_of(entry).is_some()) {
            return Err(BackupError::DamagedSource(
                "missing world checkpoint pointer".into(),
            ));
        }
        // Never write a generation whose world could not be restored.
        for entry in &entries {
            if let Some(world) = world_of(entry) {
                check_world(&entries, world, manifest.as_deref().unwrap_or_default())
                    .map_err(BackupError::DamagedSource)?;
            }
        }
        self.oldest_checkpoint = self
            .oldest_checkpoint
            .zip(published_at)
            .map(|(a, b)| a.min(b));
        Ok(entries)
    }
}

impl Store {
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

    /// Write under the retention policy. Make room only after sizing and
    /// pinning the complete incoming generation under the repository lease.
    pub fn backup_retained(
        &self,
        repo: &Repository,
        options: &BackupOptions,
        policy: &Retention,
    ) -> Result<GenerationSummary, BackupError> {
        self.backup_inner(repo, options, Some(policy), &mut |_| ())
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
        self.backup_inner(repo, options, None, observe)
    }

    fn backup_inner(
        &self,
        repo: &Repository,
        options: &BackupOptions,
        policy: Option<&Retention>,
        observe: &mut dyn FnMut(&str),
    ) -> Result<GenerationSummary, BackupError> {
        let _lock = repo.lock()?;
        let recipient = repo.recipient()?;
        self.check_restore()?;
        if self.read(|tx| Ok(!tx.scan(REPLAY)?.is_empty()))? {
            return Err(BackupError::ErasureList);
        }
        let erasure_key = self.erasure_key()?;
        let created_at = options.created_at.unwrap_or_else(now);
        let mut suffix = [0u8; 16];
        getrandom::fill(&mut suffix).map_err(|_| BackupError::Random)?;
        let id = format!("{created_at:011}-{}", encode_hex(&suffix));
        let mut writer = Writer {
            repo,
            erasure_key: &erasure_key,
            dedup: &options.dedup_key,
            created: Vec::new(),
            publishing: false,
            oldest_checkpoint: Some(u64::MAX),
            policy,
            data: self.data_dir(),
            spill: space::Spill::default(),
            referenced: BTreeMap::new(),
            base: 0,
            added: 0,
            counted: 0,
            limit: options.max_bytes,
            observe,
        };
        // A local rollout must not install a different world schema between
        // the assignment snapshot and the checkpoint read. The node holds a
        // shared lease during world preparation and, for restores, until
        // control has recorded the outcome of the restored writer.
        // Wait before pinning blobs or opening any store transaction.
        #[cfg(unix)]
        let _node = match directory::open_dir(&self.data_dir().join("node"), false) {
            Ok(node) => {
                node.lock()?;
                Some(node)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let result = self
            .blobs()
            .pinned(|| self.write_generation(&mut writer, &recipient, &id, created_at))
            .map_err(BackupError::from)
            .and_then(|result| result);
        match result {
            Ok(summary) => Ok(summary),
            // A failed directory sync does not tell us whether the manifest
            // became visible. Its objects stay for the next collection.
            Err(error) if writer.publishing => Err(error),
            Err(error) => {
                // Only objects this run created; existing generations keep theirs.
                for id in &writer.created {
                    let _ = repo.rollback_object(id);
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
        let mut dump = tempfile::tempfile_in(data)
            .map_err(|error| BackupError::Store(Box::new(error.into())))?;
        (writer.observe)(STORE_ENTRY);
        let (store, mut required) = self.backup_snapshot(io::BufWriter::new(&mut dump))?;
        // Before publishing any files, cover this ID with exactly the world
        // handoffs outstanding in the snapshot. A concurrent acknowledgment
        // cannot turn the captured checkpoint into a clean replacement.
        self.sync_erasures_locked(
            writer.repo,
            writer.erasure_key,
            recipient,
            Some((id, &required)),
        )?;
        writer.base = writer.repo.usage()?;
        // A result file can be omitted only if this exact snapshot holds it.
        // List under the existing collection pin after capturing all rows.
        let sources = source::collect(data, &required)?;
        dump.rewind()?;
        let mut entries =
            vec![writer.entry(STORE_ENTRY.into(), Kind::Store, None, BufReader::new(dump))?];
        let mut worlds = 0;
        for listed in sources {
            let item = match listed {
                source::Listed::Item(item) => item,
                source::Listed::World(world) => {
                    let copied = writer.world(&world)?;
                    worlds += usize::from(!copied.is_empty());
                    entries.extend(copied);
                    continue;
                }
            };
            let entry = writer.item(item)?;
            if let Some(name) = blob_name(&entry.path)
                && name != entry.digest
            {
                return Err(BackupError::DamagedSource(
                    "a blob does not match its digest".into(),
                ));
            }
            required.copied(&entry.path, &entry.digest, entry.size)?;
            entries.push(entry);
        }
        required.check()?;
        let body = Body {
            entries,
            store,
            erasure_key: Some(writer.erasure_key.encode()),
            erasure_repository: writer.repo.id().map(str::to_owned),
        };
        let data_key = keys::random_key()?;
        let mut manifest = Manifest {
            format: FORMAT,
            id: id.into(),
            created_at,
            sequence: writer.repo.next_sequence()?,
            erasure_revision: required.erasure_revision,
            objects: writer
                .referenced
                .iter()
                .map(|(id, size)| ObjectRef {
                    id: id.clone(),
                    size: *size,
                })
                .collect(),
            worlds: Some(worlds),
            oldest_checkpoint: writer.oldest_checkpoint.filter(|_| worlds > 0),
            key: recipient.wrap(&data_key)?,
            body: String::new(),
            checksum: None,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&body)?);
        manifest.body = encode_hex(&keys::seal(&data_key, NONCE, &manifest.aad(), &plain)?);
        let bytes = manifest.encoded()?;
        writer.finish_objects(created_at, bytes.len() as u64)?;
        writer.repo.reserve(manifest.sequence)?;
        writer.publishing = true;
        directory::publish_new(&writer.repo.manifests()?, &format!("{id}.json"), &bytes)?;
        Ok(manifest.summary())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn cleanup_reads_no_objects_without_a_deletion_and_reuses_daily_checks() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("control"))?;
        let key = RecoveryKey::generate()?;
        let path = dir.path().join("repo");
        let repo = Repository::init(&path, &key.recipient())?;
        let options = BackupOptions {
            dedup_key: [7; KEY_LEN].into(),
            max_bytes: None,
            created_at: Some(1_000),
        };
        let policy = Retention::default();
        let first = store.backup(&repo, &options)?;
        let second = store.backup(&repo, &options)?;
        objects::READS.set(0);
        assert_eq!(repo.prune(&policy, None)?.removed, [first.id]);
        assert_eq!(objects::READS.get(), 0, "fresh writes are already checked");

        // Force a cold cache, including on the scheduler's newly opened handle.
        let repo = Repository::open(&path)?;
        let manifest = repo.read_manifest(&second.id)?;
        repo.forget_checks(&manifest)?;
        assert_eq!(repo.retention_inventory(&policy, None)?.len(), 1);
        assert!(repo.prune(&policy, None)?.removed.is_empty());
        assert_eq!(objects::READS.get(), 0, "no eviction needs no object reads");

        let third = store.backup(&repo, &options)?;
        let third_manifest = repo.read_manifest(&third.id)?;
        repo.forget_checks(&third_manifest)?;
        objects::READS.set(0);
        let inventory = repo.retention_inventory(&policy, None)?;
        assert_eq!(
            inventory.plan(&policy, None).removed.as_slice(),
            std::slice::from_ref(&second)
        );
        assert_eq!(objects::READS.get(), third.objects);
        let repo = Repository::open(&path)?;
        assert_eq!(repo.prune(&policy, None)?.removed, [second.id]);
        assert_eq!(
            objects::READS.get(),
            third.objects,
            "reopen reuses the check"
        );
        assert!(repo.verify(&third.id, None)?.problems.is_empty());
        assert!(
            objects::READS.get() > third.objects,
            "explicit verification always reads"
        );
        Ok(())
    }

    #[test]
    fn a_legacy_manifest_still_opens_after_the_first_numbered_write() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("control"))?;
        let key = RecoveryKey::generate()?;
        let path = dir.path().join("repo");
        let repo = Repository::init(&path, &key.recipient())?;
        let options = BackupOptions {
            dedup_key: Zeroizing::new([7; KEY_LEN]),
            max_bytes: None,
            created_at: Some(1_000),
        };
        let first = store.backup(&repo, &options)?;
        let manifest = repo.read_manifest(&first.id)?;
        let plain = serde_json::to_vec(&repo.open_body(&manifest, &key)?)?;
        // Encode the previous format independently of the current writer.
        let id = "00000001000-00112233";
        let mut aad = format!("atoll.backup.body.v1\0{id}\0{}\0{}", 1000, FORMAT);
        for object in &manifest.objects {
            aad.push_str(&format!("\0{}:{}", object.id, object.size));
        }
        let data_key = keys::random_key()?;
        let legacy = serde_json::json!({
            "id": id, "format": FORMAT, "created_at": 1000, "objects": manifest.objects,
            "key": key.recipient().wrap(&data_key)?,
            "body": encode_hex(&keys::seal(&data_key, NONCE, aad.as_bytes(), &plain)?)
        });
        fs::remove_file(path.join("generations").join(format!("{}.json", first.id)))?;
        fs::write(
            path.join("generations").join(format!("{id}.json")),
            serde_json::to_vec(&legacy)?,
        )?;
        fs::write(
            path.join(CONFIG),
            serde_json::to_vec(&serde_json::json!({
                "format": FORMAT, "recipient": key.recipient().to_string()
            }))?,
        )?;
        for shard in fs::read_dir(path.join("objects"))? {
            fs::remove_file(shard?.path().join(".atoll-shard"))?;
        }
        fs::remove_file(path.join("erasures.json"))?;
        let repo = Repository::open(&path)?;
        assert_eq!(repo.latest()?.sequence, 0);
        assert_eq!(store.backup(&repo, &options)?.sequence, 1);
        assert!(repo.verify(id, Some(&key))?.problems.is_empty());
        let restored = dir.path().join("restored");
        assert!(matches!(
            repo.restore(Some(id), &key, &restored),
            Err(BackupError::ErasureList)
        ));
        repo.restore_with_options(Some(id), &key, &restored, true)?;
        Ok(())
    }

    #[test]
    fn a_visible_manifest_keeps_its_objects_when_the_directory_sync_fails() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("control"))?;
        let key = RecoveryKey::generate()?;
        let repo = Repository::init(dir.path().join("repo"), &key.recipient())?;
        let options = BackupOptions {
            dedup_key: Zeroizing::new([7; KEY_LEN]),
            max_bytes: None,
            created_at: Some(1_000),
        };
        directory::FAIL_MANIFEST_SYNC.set(true);
        assert!(matches!(
            store.backup(&repo, &options),
            Err(BackupError::Io(_))
        ));
        let manifests = repo.generations()?;
        assert_eq!(manifests.len(), 1);
        assert!(
            repo.verify(&manifests[0].id, Some(&key))?
                .problems
                .is_empty()
        );
        repo.prune(&Retention::default(), None)?;
        assert_eq!(repo.latest()?, manifests[0]);
        Ok(())
    }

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
        let id = manifest.id.clone();
        let data_key = keys::random_key()?;
        manifest.key = repo.recipient()?.wrap(&data_key)?;
        let plain = serde_json::to_vec(&body)?;
        manifest.body = encode_hex(&keys::seal(&data_key, NONCE, &manifest.aad(), &plain)?);
        directory::publish(
            &repo.manifests()?,
            &format!("{id}.json"),
            &manifest.encoded()?,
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
        fs::write(world.join(".atoll/generation"), "1")?;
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
        assert!(!target.try_exists()?);
        Ok(())
    }
}
