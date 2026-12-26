//! A recovery decision is sealed separately from the snapshots it covers.
//! Only the installation can append to the list. The recovery key can open
//! it, including after the installation has been lost.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

use atoll_types::Timestamp;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{
    BackupError, Recipient, RecoveryKey, Repository,
    keys::{self, SecretKey, WrappedKey, decode_bytes, encode_hex},
    repo::directory,
};
use crate::{ReadTransaction, Storage, Store, Table, WriteTransaction};

const KEY: &str = ".backup-erasures.key";
const LIST: &str = "erasures.json";
const PENDING: &str = "erasures.pending";
const AAD: &[u8] = b"atoll.backup.erasure.v1";
// An operator override can recover files. An old store cannot establish
// whether a later transaction committed and must never reconcile its draft.
const QUARANTINE: Table<str, ()> = Table::new("backup.unverified", 1);
const EXPIRY: Table<str, Erasure> = Table::new("privacy.backup_expiry", 1);

/// Staged decisions. The host consumes each row together with its deletions.
pub const REPLAY: Table<str, Erasure> = Table::new("backup.replay", 1);

/// A deletion deadline and the privacy owner's opaque replay instructions.
/// Old deadlines without instructions still take part in backup expiry.
#[derive(Clone, Serialize, Deserialize)]
pub struct Erasure {
    /// Time of the original decision.
    pub erased_at: Timestamp,
    /// Last permitted instant for copies predating the decision.
    pub expire_at: Timestamp,
    /// Digest of the opaque directory reference, for deadline disclosure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<crate::BlobId>,
    /// Repository that must confirm expiry, even if the configured path changes.
    #[serde(default)]
    pub repository: Option<String>,
    /// Exact generations present at the commit fence, if known.
    #[serde(default)]
    pub generations: Option<BTreeSet<String>>,
    /// Keyed selectors, rules and retention exceptions, never raw identities.
    #[serde(default)]
    pub replay: Option<serde_json::Value>,
}

// Keep deadlines inside the snapshot. The separately sealed list carries
// the instructions for older snapshots and pending world handoffs.
pub(crate) fn generation_row(name: &str, value: String) -> crate::Result<Option<String>> {
    if name == EXPIRY.name {
        let mut deadline: Erasure = serde_json::from_str(&value)?;
        deadline.replay = None;
        return Ok(Some(serde_json::to_string(&deadline)?));
    }
    Ok(Some(value))
}

/// Host secret for matching opaque references and authenticating the list.
/// Its recovery copy is inside the sealed generation body.
#[derive(Clone)]
pub struct ErasureKey(SecretKey);

impl ErasureKey {
    /// Match only within one installation and one kind of reference.
    pub fn digest(&self, domain: &str, value: &impl fmt::Display) -> String {
        blake3::keyed_hash(
            &self.0,
            format!("atoll.erasure.v1\0{domain}\0{value}").as_bytes(),
        )
        .to_hex()
        .to_string()
    }

    pub(super) fn encode(&self) -> String {
        encode_hex(&self.0[..])
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        let bytes = Zeroizing::new(decode_bytes(text)?);
        Some(Self(Zeroizing::new(bytes.as_slice().try_into().ok()?)))
    }

    pub(super) fn install(&self, target: &Path) -> Result<(), BackupError> {
        directory::publish(&File::open(target)?, KEY, &self.0[..])?;
        Ok(())
    }
}

impl Store {
    /// Create the installation's private erasure key once, without replacing
    /// another caller's key. An invalid existing file is never regenerated.
    pub fn erasure_key(&self) -> crate::Result<ErasureKey> {
        let root = self.data_dir();
        let path = root.join(KEY);
        if !path.try_exists()? {
            let required = self.read(|tx| {
                Ok(!tx.scan(REPLAY)?.is_empty()
                    || tx
                        .scan(EXPIRY)?
                        .iter()
                        .any(|(_, row)| row.value.replay.is_some()))
            })?;
            if required {
                return Err(crate::Error::Corrupt("missing erasure key"));
            }
            let key =
                keys::random_key().map_err(|_| crate::Error::Corrupt("no secure randomness"))?;
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            tmp.write_all(&key[..])?;
            tmp.as_file().sync_all()?;
            if let Err(error) = tmp.persist_noclobber(&path)
                && error.error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error.error.into());
            }
            File::open(root)?.sync_all()?;
        }
        let metadata = path.symlink_metadata()?;
        let invalid = crate::Error::Corrupt("invalid erasure key");
        if !metadata.is_file() || metadata.len() != 32 {
            return Err(invalid);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(invalid);
            }
        }
        let bytes = Zeroizing::new(fs::read(path)?);
        Ok(ErasureKey(Zeroizing::new(
            bytes.as_slice().try_into().map_err(|_| invalid)?,
        )))
    }
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    // Exact snapshot membership is independent of clock drift and timestamp
    // resolution. A damaged manifest is included in case it is repaired.
    generations: BTreeSet<String>,
    key: WrappedKey,
    body: String,
}

#[derive(Default, Serialize, Deserialize)]
struct List {
    repository: String,
    // Authenticate the scope of a negative answer too. A separately kept
    // generation can outlive every entry that used to cover it.
    covered: BTreeSet<String>,
    entries: BTreeMap<String, Sealed>,
    // Tag of a decision prepared for the commit of a store transaction.
    pending: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Signed {
    list: List,
    mac: String,
}

impl List {
    fn mac(&self, key: &ErasureKey) -> Result<blake3::Hash, BackupError> {
        let mut hasher = blake3::Hasher::new_keyed(&key.0);
        hasher.update(b"atoll.backup.erasure-list.v1\0");
        serde_json::to_writer(&mut hasher, self)?;
        Ok(hasher.finalize())
    }

    fn read(root: &File, file: &str, key: &ErasureKey) -> Result<Self, BackupError> {
        let Signed { list, mac } = serde_json::from_slice(&directory::read(root, file)?)?;
        if blake3::Hash::from_hex(mac).ok() != Some(list.mac(key)?) {
            return Err(BackupError::ErasureList);
        }
        Ok(list)
    }

    fn write(self, root: &File, file: &str, key: &ErasureKey) -> Result<(), BackupError> {
        let mac = self.mac(key)?.to_hex().to_string();
        directory::publish(
            root,
            file,
            &serde_json::to_vec(&Signed { list: self, mac })?,
        )?;
        Ok(())
    }

    fn append(
        &mut self,
        key: &ErasureKey,
        recipient: &Recipient,
        generations: &BTreeSet<String>,
        id: &str,
        decision: &Erasure,
    ) -> Result<(), BackupError> {
        let tag = key.digest("job", &id);
        if decision.replay.is_none()
            || self.entries.contains_key(&tag)
            || decision.repository.as_ref() != Some(&self.repository)
        {
            return Ok(());
        }
        let secret = keys::random_key()?;
        let plain = Zeroizing::new(serde_json::to_vec(&(id, decision))?);
        let sealed = Sealed {
            generations: decision.generations.as_ref().unwrap_or(generations).clone(),
            key: recipient.wrap(&secret)?,
            body: encode_hex(&keys::seal(&secret, [0; 12], AAD, &plain)?),
        };
        self.entries.insert(tag, sealed);
        Ok(())
    }
}

fn publish_pending(root: &File) -> io::Result<()> {
    rustix::fs::renameat(root, PENDING, root, LIST)?;
    Ok(())
}

impl Repository {
    fn quarantine_key(&self) -> Result<String, BackupError> {
        Ok(match self.id().map(str::to_owned) {
            Some(id) => id,
            None => format!("legacy/{}", self.recipient()?),
        })
    }

    fn check_writer(&self, tx: &impl ReadTransaction) -> Result<(), BackupError> {
        if tx.get(QUARANTINE, &self.quarantine_key()?)?.is_some() {
            return Err(BackupError::UnverifiedRestore);
        }
        Ok(())
    }

    fn generation_ids(&self) -> Result<BTreeSet<String>, BackupError> {
        let mut ids = BTreeSet::new();
        for name in directory::names(&self.manifests()?)? {
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && !id.starts_with('.')
            {
                ids.insert(id.to_owned());
            }
        }
        Ok(ids)
    }

    // Only the live store can decide which side of a crash committed.
    fn current(
        &self,
        tx: &impl ReadTransaction,
        key: &ErasureKey,
        generations: &BTreeSet<String>,
    ) -> Result<List, BackupError> {
        let root = &self.folder;
        self.check_writer(tx)?;
        let repository = self.id().ok_or(BackupError::RepositoryMismatch)?.to_owned();
        self.initialize_erasures(|id| {
            List {
                repository: id.to_owned(),
                ..List::default()
            }
            .write(root, LIST, key)
        })?;
        if directory::names(root)?.iter().any(|name| name == PENDING) {
            let draft = List::read(root, PENDING, key).map_err(|_| BackupError::ErasureList)?;
            if draft.repository != repository {
                return Err(BackupError::ErasureList);
            }
            let tag = draft.pending.as_ref().ok_or(BackupError::ErasureList)?;
            let mut committed = false;
            tx.visit(EXPIRY, |id, _| {
                committed |= key.digest("job", &id) == *tag;
                Ok(())
            })?;
            if committed {
                publish_pending(root)?;
            } else {
                directory::remove(root, PENDING)?;
            }
            root.sync_all()?;
        }
        if generations.is_empty() && !directory::names(root)?.iter().any(|name| name == LIST) {
            return Ok(List {
                repository,
                ..List::default()
            });
        }
        let list = List::read(root, LIST, key).map_err(|_| BackupError::ErasureList)?;
        if list.repository != repository {
            return Err(BackupError::ErasureList);
        }
        Ok(list)
    }

    pub(super) fn decisions(
        &self,
        generation: &str,
        recovery: &RecoveryKey,
        key: &ErasureKey,
        repository: Option<&str>,
        published_only: bool,
    ) -> Result<Vec<(String, Erasure)>, BackupError> {
        if !published_only
            && directory::names(&self.folder)?
                .iter()
                .any(|name| name == PENDING)
        {
            return Err(BackupError::ErasureList);
        }
        let list = List::read(&self.folder, LIST, key)?;
        if repository != Some(list.repository.as_str()) || self.id() != repository {
            return Err(BackupError::ErasureList);
        }
        if !published_only && !list.covered.contains(generation) {
            return Err(BackupError::ErasureList);
        }
        let mut result = Vec::new();
        for (tag, entry) in list.entries {
            let secret = recovery.unwrap_key(&entry.key)?;
            let sealed = decode_bytes(&entry.body).ok_or(BackupError::ErasureList)?;
            let plain = keys::open(&secret, [0; 12], AAD, sealed)?;
            let (id, decision): (String, Erasure) = serde_json::from_slice(&plain)?;
            if key.digest("job", &id) != tag
                || decision.replay.is_none()
                || decision.repository.as_ref() != Some(&list.repository)
                || decision.generations.as_ref() != Some(&entry.generations)
            {
                return Err(BackupError::ErasureList);
            }
            if entry.generations.contains(generation) {
                result.push((id, decision));
            }
        }
        Ok(result)
    }
}

impl Store {
    pub(super) fn quarantine_repository(&self, repo: &Repository) -> Result<(), BackupError> {
        let id = repo.quarantine_key()?;
        self.write(|tx| tx.put(QUARANTINE, &id, &(), None))?;
        Ok(())
    }

    /// Check before mutating a repository. A restore with an unverified list
    /// cannot safely prune the original or decide what happened to a draft.
    pub fn check_repository(&self, repo: &Repository) -> Result<(), BackupError> {
        self.read(|tx| Ok(repo.check_writer(tx)))?
    }

    // Caller holds the repository lock across this snapshot and publication
    // of the generation. Erasure takes the very same lock through commit.
    pub(super) fn sync_erasures_locked(
        &self,
        repo: &Repository,
        key: &ErasureKey,
        recipient: &Recipient,
        incoming: Option<(&str, &crate::dump::Required)>,
    ) -> Result<(), BackupError> {
        let generations = repo.generation_ids()?;
        let mut list = self.read(|tx| Ok(repo.current(tx, key, &generations)))??;
        let active = self.read(|tx| tx.scan(EXPIRY))?;
        for (id, row) in &active {
            list.append(key, recipient, &generations, id, &row.value)?;
        }
        list.entries
            .retain(|_, entry| !entry.generations.is_disjoint(&generations));
        // Never re-admit a generation copied back after its decisions
        // were collected. Only the writer may introduce a fresh random ID.
        list.covered.retain(|id| generations.contains(id));
        if let Some((id, required)) = incoming {
            for (job, decision) in &required.pending_world {
                if decision.replay.is_none() {
                    return Err(BackupError::ErasureList);
                }
                // Reseal the exact union. The live receipt knows the original
                // generations, while the list also knows later dirty copies.
                let mut covered = list
                    .entries
                    .remove(&key.digest("job", &job))
                    .map(|entry| entry.generations)
                    .unwrap_or_default();
                covered.retain(|generation| generations.contains(generation));
                covered.insert(id.to_owned());
                let mut decision = decision.clone();
                decision.repository = Some(list.repository.clone());
                decision.generations = Some(covered);
                list.append(key, recipient, &generations, job, &decision)?;
            }
            list.covered.insert(id.to_owned());
        }
        list.pending = None;
        list.write(&repo.folder, LIST, key)
    }

    /// Reconcile an interrupted erasure and collect decisions after expiry.
    pub fn sync_erasures(&self, repo: &Repository) -> Result<(), BackupError> {
        let _lock = repo.lock()?;
        self.sync_erasures_locked(repo, &self.erasure_key()?, &repo.recipient()?, None)
    }
}

/// Durable draft under an exclusive repository lock. Keep it through the
/// store commit. On interruption the next writer checks the expiry receipt.
pub struct Publication {
    _lock: File,
    repo: Repository,
}

impl Store {
    /// Seal and sync a draft before entering the final store transaction.
    pub fn prepare_erasure(
        &self,
        repo: Repository,
        recipient: Recipient,
        key: &ErasureKey,
        id: &str,
        decision: &mut Erasure,
    ) -> Result<Publication, BackupError> {
        let lock = repo.lock()?;
        if repo.recipient()? != recipient {
            return Err(BackupError::RecipientMismatch);
        }
        let generations = repo.generation_ids()?;
        let mut list = self.read(|tx| Ok(repo.current(tx, key, &generations)))??;
        decision.repository = Some(list.repository.clone());
        decision.generations = Some(generations.clone());
        list.append(key, &recipient, &generations, id, decision)?;
        list.pending = Some(key.digest("job", &id));
        list.write(&repo.folder, PENDING, key)?;
        Ok(Publication { _lock: lock, repo })
    }
}

impl Publication {
    /// Publish only after committing the matching expiry receipt.
    pub fn finish(&self) -> crate::Result<()> {
        let root = &self.repo.folder;
        publish_pending(root)?;
        root.sync_all()?;
        Ok(())
    }
}
