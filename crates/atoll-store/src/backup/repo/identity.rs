//! A path is only a location. Reopen it for each lease and check both the
//! directory and the repository marker before using the pinned handles.

use std::{
    fs::File,
    io::ErrorKind,
    path::Path,
    sync::{Arc, OnceLock},
};

use super::{
    BackupError, CONFIG, Config, FORMAT, Recipient, Repository,
    directory::{self, Lease},
};

// Generation encoding stays unchanged. Readers that ignore the erasure
// inventory must refuse the repository before choosing any generation.
const REPLAY_FORMAT: u32 = 2;

fn config(folder: &File) -> Result<Config, BackupError> {
    let bytes = match directory::read(folder, CONFIG) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(BackupError::NotARepository);
        }
        Err(error) => return Err(error.into()),
    };
    let config: Config = serde_json::from_slice(&bytes)?;
    if config.format > REPLAY_FORMAT {
        return Err(BackupError::NewerFormat(config.format));
    }
    if config.format < FORMAT || config.id.as_ref().is_some_and(|s| !valid(s)) {
        return Err(BackupError::RepositoryMismatch);
    }
    Ok(config)
}

fn valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn lease(root: &Path, mode: Lease, create: bool) -> Result<File, BackupError> {
    let folder = directory::open_dir(root, create)?;
    mode.acquire(&folder, BackupError::Busy)?;
    // The mount may have changed while we waited on the old directory.
    if mode != Lease::Probe && !directory::same(&folder, &directory::open_dir(root, false)?)? {
        return Err(BackupError::RepositoryMismatch);
    }
    Ok(folder)
}

fn save(folder: &File, config: &Config) -> Result<(), BackupError> {
    directory::publish(folder, CONFIG, &serde_json::to_vec_pretty(config)?)
}

impl Repository {
    /// Reserve an unpredictable identity in a committed configuration before
    /// creating any repository files.
    pub fn new_id() -> Result<String, BackupError> {
        directory::random_id()
    }

    /// Check a new destination without making any changes.
    pub fn check_empty(path: &Path) -> Result<(), BackupError> {
        match directory::open_dir(path, false) {
            Ok(dir) if directory::names(&dir)?.is_empty() => Ok(()),
            Ok(_) => Err(BackupError::NotEmpty),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Check that this process may write to a destination, or create it, again
    /// without making any changes. A full disk or a quota shows only later.
    pub fn check_writable(path: &Path) -> Result<(), BackupError> {
        Ok(directory::check_writable(path)?)
    }

    /// Create a repository in an empty directory or use one with the same recipient.
    pub fn init(root: impl AsRef<Path>, recipient: &Recipient) -> Result<Self, BackupError> {
        Self::initialize(root.as_ref(), recipient, None)
    }

    /// Finish a committed creation. A retry may find its own marker already
    /// published, but must never adopt someone else's repository.
    pub fn create(root: &Path, recipient: &Recipient, id: &str) -> Result<Self, BackupError> {
        if !valid(id) {
            return Err(BackupError::RepositoryMismatch);
        }
        Self::initialize(root, recipient, Some(id))
    }

    fn initialize(
        root: &Path,
        recipient: &Recipient,
        expected: Option<&str>,
    ) -> Result<Self, BackupError> {
        let folder = lease(root, Lease::Exclusive, true)?;
        let marker = match config(&folder) {
            Ok(marker) => {
                if marker.recipient.parse::<Recipient>()? != *recipient {
                    return Err(BackupError::RecipientMismatch);
                }
                if expected.is_some() && marker.id.as_deref() != expected {
                    return Err(BackupError::RepositoryMismatch);
                }
                marker
            }
            Err(BackupError::NotARepository) => {
                let names = directory::names(&folder)?;
                let marker = Config {
                    format: FORMAT,
                    recipient: recipient.to_string(),
                    id: Some(match expected {
                        Some(id) => id.to_owned(),
                        None => Self::new_id()?,
                    }),
                    ..Config::default()
                };
                // The marker is the ownership claim. If a later mkdir fails
                // only that same configuration may resume initialization.
                let id = marker
                    .id
                    .as_deref()
                    .ok_or(BackupError::RepositoryMismatch)?;
                let pending = format!(".tmp-{id}");
                if expected.is_some() && names.len() == 1 && names[0] == pending.as_str() {
                    // This exact high-entropy name was reserved by the same
                    // committed setup. A killed writer may have left it short.
                    directory::open_file(&folder, pending.as_ref())?;
                    directory::remove(&folder, &pending)?;
                } else if !names.is_empty() {
                    return Err(BackupError::NotEmpty);
                }
                directory::publish_at(
                    &folder,
                    CONFIG,
                    &serde_json::to_vec_pretty(&marker)?,
                    &pending,
                    false,
                )?;
                marker
            }
            Err(error) => return Err(error),
        };
        directory::child(&folder, "objects", true)?;
        directory::child(&folder, "generations", true)?;
        folder.sync_all()?;
        File::unlock(&folder)?;
        Self::from_marker(root, folder, marker)
    }

    /// Open an existing repository. Legacy markers are upgraded only by a writer.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, BackupError> {
        let root = root.as_ref();
        let folder = match directory::open_dir(root, false) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(BackupError::NotARepository),
            result => result?,
        };
        let marker = config(&folder)?;
        Self::from_marker(root, folder, marker)
    }

    fn from_marker(root: &Path, folder: File, marker: Config) -> Result<Self, BackupError> {
        let id = OnceLock::new();
        if let Some(value) = marker.id {
            let _ = id.set(value);
        }
        Ok(Self {
            root: root.to_owned(),
            objects_dir: Arc::new(directory::child(&folder, "objects", false)?),
            generations_dir: Arc::new(directory::child(&folder, "generations", false)?),
            folder: Arc::new(folder),
            recipient: marker.recipient.parse()?,
            id: Arc::new(id),
        })
    }

    /// Stable repository identity, absent only on a legacy read-only open.
    pub fn id(&self) -> Option<&str> {
        self.id.get().map(String::as_str)
    }

    /// Check the repository against the installation's committed binding.
    pub fn check(&self, recipient: &Recipient, id: Option<&str>) -> Result<(), BackupError> {
        if self.recipient != *recipient {
            return Err(BackupError::RecipientMismatch);
        }
        if self.id() != id {
            return Err(BackupError::RepositoryMismatch);
        }
        Ok(())
    }

    /// Upgrade an unnumbered legacy repository under its write lease.
    pub fn identify(&self, id: &str) -> Result<(), BackupError> {
        if !valid(id) {
            return Err(BackupError::RepositoryMismatch);
        }
        let _lock = self.acquire(Lease::Exclusive, Some(id))?;
        self.check(&self.recipient, Some(id))
    }

    // The writer holds the exclusive lease. Once the first authenticated
    // list exists, losing it must never silently reinitialize the repository.
    pub(in crate::backup) fn initialize_erasures(
        &self,
        initialize: impl FnOnce(&str) -> Result<(), BackupError>,
    ) -> Result<(), BackupError> {
        let mut marker = config(&self.folder)?;
        self.check(&marker.recipient.parse()?, marker.id.as_deref())?;
        if !marker.erasures {
            initialize(self.id().ok_or(BackupError::RepositoryMismatch)?)?;
        }
        if !marker.erasures || marker.format < REPLAY_FORMAT {
            marker.erasures = true;
            marker.format = REPLAY_FORMAT;
            save(&self.folder, &marker)?;
        }
        Ok(())
    }

    /// The repository directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The public key every generation is sealed to.
    pub fn recipient(&self) -> Result<Recipient, BackupError> {
        Ok(self.recipient)
    }

    /// Recheck the mounted repository and hold a shared lease until the
    /// caller finishes recording a successful result.
    pub fn read_lock(&self) -> Result<File, BackupError> {
        self.acquire(Lease::Shared, None)
    }

    pub(super) fn try_read_lock(&self) -> Result<File, BackupError> {
        self.acquire(Lease::Probe, None)
    }

    pub(in crate::backup) fn lock(&self) -> Result<File, BackupError> {
        self.acquire(Lease::Exclusive, None)
    }

    fn acquire(&self, mode: Lease, assign: Option<&str>) -> Result<File, BackupError> {
        let folder = lease(&self.root, mode, false)?;
        if !directory::same(&folder, &self.folder)? {
            return Err(BackupError::RepositoryMismatch);
        }
        let mut marker = config(&folder)?;
        self.check(&marker.recipient.parse()?, marker.id.as_deref())?;
        if let (Some(expected), Some(found)) = (assign, self.id())
            && expected != found
        {
            return Err(BackupError::RepositoryMismatch);
        }
        if mode == Lease::Exclusive && marker.id.is_none() {
            let id = match assign {
                Some(id) => id.to_owned(),
                None => Self::new_id()?,
            };
            marker.id = Some(id.clone());
            marker.upgrading_shards = true;
            save(&folder, &marker)?;
            self.id
                .set(id)
                .map_err(|_| BackupError::RepositoryMismatch)?;
        }
        self.objects()?;
        self.manifests()?;
        if mode == Lease::Exclusive && marker.upgrading_shards {
            self.claim_legacy_shards()?;
            marker.upgrading_shards = false;
            save(&folder, &marker)?;
        }
        Ok(folder)
    }
}

impl Repository {
    // The writer holds the repository lease through sizing and publication.
    // Gaps after an interrupted publication are harmless. Never reuse a
    // reserved number after expiry, even if its manifest has since gone.
    pub(super) fn next_sequence(&self) -> Result<u64, BackupError> {
        let marker = config(&self.folder)?;
        self.check(&marker.recipient.parse()?, marker.id.as_deref())?;
        let last = if marker.sequence == 0 {
            self.readable()?.0.last().map_or(0, |m| m.sequence)
        } else {
            marker.sequence
        };
        last.checked_add(1).ok_or(BackupError::RepositoryMismatch)
    }

    pub(super) fn reserve(&self, sequence: u64) -> Result<(), BackupError> {
        let mut marker = config(&self.folder)?;
        self.check(&marker.recipient.parse()?, marker.id.as_deref())?;
        if marker.sequence >= sequence {
            return Err(BackupError::RepositoryMismatch);
        }
        marker.sequence = sequence;
        save(&self.folder, &marker)
    }
}
