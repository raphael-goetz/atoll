//! Encrypted, deduplicated backup generations of one data directory.
//!
//! A repository holds content-addressed objects and one manifest per
//! generation:
//!
//! ```text
//! <repository>/atoll-backup.json        identity, sequence and public recipient key
//! <repository>/erasures.json            authenticated list of sealed decisions
//! <repository>/objects/ab/cdef…          sealed chunks, named by BLAKE3 of the ciphertext
//! <repository>/generations/<id>.json     one manifest per generation
//! ```
//!
//! A generation holds a logical store snapshot taken in one read transaction
//! (records, revisions, audit history, outbox), every file of the data
//! directory including all published blobs and node key material, and the
//! current checkpoint of each persistent world instead of its live files.
//!
//! Keys: each generation has a random data key that seals its manifest body;
//! the data key is sealed to the operator's [`Recipient`] (see [`keys`]).
//! The body lists, per chunk, the chunk's own key, derived from the chunk's
//! bytes and a host-local deduplication key, so unchanged chunks keep the
//! same object and generations share them. Object names are digests of
//! ciphertext, so integrity is checked without any key.
//!
//! Retention deletes a generation's manifest first and then only objects that
//! no surviving manifest lists. A retained backup can reclaim space once the
//! incoming snapshot is sized and a surviving copy has been checked. Rollback
//! removes only new objects and leaves them if the manifest might be visible.

mod erasures;
pub mod keys;
mod repo;
mod retention;
mod source;

use std::io;

pub(crate) use erasures::generation_row;
pub use erasures::{Erasure, ErasureKey, Publication, REPLAY};
pub use keys::{Recipient, RecoveryKey};
pub use repo::{
    BackupOptions, Expiry, GenerationSummary, Inventory, PrunePlan, PruneReport, Repository,
    RestoreReport, VerifyReport,
};
pub use retention::Retention;
#[doc(hidden)]
pub use source::checkpoint_digest;
pub(crate) use source::open_blob;

/// Failures of backup, verification, retention and restore.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackupError {
    /// There is no trustworthy account of deletions since this generation.
    #[error(
        "The backup erasure list is missing, unreadable or incomplete. Erased data could return. Repair the list or explicitly accept that risk with --allow-missing-erasures"
    )]
    ErasureList,
    /// An override restore may not manage the repository it recovered from.
    #[error(
        "The restore skipped erasure verification. Restore again with a verified list or configure a new repository. Check the original backup deadlines by hand"
    )]
    UnverifiedRestore,
    /// The operating system could not supply random bytes.
    #[error("no secure random source")]
    Random,
    /// A cipher operation failed.
    #[error("cipher operation failed")]
    Crypto,
    /// The recovery key text is malformed.
    #[error("the recovery key is malformed; expected one line starting with atoll-recovery-v1-")]
    InvalidRecoveryKey,
    /// The recipient key text is malformed.
    #[error("the recipient key is malformed; expected atoll-recipient-v1- and 64 hex digits")]
    InvalidRecipient,
    /// The recovery key does not open this generation.
    #[error(
        "the recovery key does not match this backup; without the matching key the backup cannot be restored"
    )]
    WrongRecoveryKey,
    /// The repository was set up for a different recipient.
    #[error("the repository belongs to a different recovery key")]
    RecipientMismatch,
    /// A mount no longer holds the repository selected by the operator.
    #[error("the backup repository changed. Check its mount and identity")]
    RepositoryMismatch,
    /// Initializing here could take ownership of unrelated files.
    #[error("choose an empty directory without links for the new backup repository")]
    NotEmpty,
    /// A concurrent restore is publishing to this target.
    #[error("another restore is using the target directory")]
    TargetBusy,
    /// Deletion would leave no verified recovery point.
    #[error("take a verified replacement backup before deleting the last usable generation")]
    NoReplacement,
    /// The directory is not a backup repository.
    #[error("not an Atoll backup repository (atoll-backup.json is missing)")]
    NotARepository,
    /// The repository uses a newer format.
    #[error("the backup repository format {0} is newer than this Atoll supports")]
    NewerFormat(u32),
    /// Another backup or prune holds the repository lock.
    #[error("another backup or prune is running on this repository")]
    Busy,
    /// An erasure is changing live saves and their published checkpoints.
    #[error("world cleanup is in progress. Drain active worlds and retry the backup")]
    WorldCleanup,
    /// The new generation would exceed the configured storage limit.
    #[error(
        "backup storage limit reached: {needed} bytes needed, {limit} bytes allowed; prune or raise the limit"
    )]
    LimitReached {
        /// Configured limit in bytes.
        limit: u64,
        /// Bytes the repository would hold with this whole generation.
        needed: u64,
    },
    /// No such generation.
    #[error("backup generation {0} not found")]
    UnknownGeneration(String),
    /// The repository holds no generation.
    #[error("the backup repository holds no generation")]
    Empty,
    /// Objects or files failed verification. Each item names one problem.
    #[error("backup verification failed: {}", .0.join("; "))]
    Damaged(Vec<String>),
    /// The manifest of the requested generation is damaged or cannot be read.
    #[error(
        "the manifest {manifest} cannot be read ({reason}). Choose another generation or repair the file"
    )]
    Unreadable {
        /// File name in the `generations` directory of the repository.
        manifest: String,
        /// What reading it reported.
        reason: String,
    },
    /// Data in the source directory failed its own digest check.
    #[error("source data is damaged: {0}")]
    DamagedSource(String),
    /// Plaintext must stay separate from the encrypted repository.
    #[error("choose a restore target outside the backup repository")]
    TargetInRepository,
    /// Restore needs an empty or absent target directory.
    #[error("the restore target must be an empty directory")]
    TargetNotEmpty,
    /// A filesystem operation failed, including a full disk.
    #[error("backup I/O failed: {0}")]
    Io(#[from] io::Error),
    /// The store snapshot failed.
    #[error("store snapshot failed: {0}")]
    Store(#[source] Box<crate::Error>),
    /// A manifest could not be encoded or decoded.
    #[error("backup manifest is invalid: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<crate::Error> for BackupError {
    fn from(error: crate::Error) -> Self {
        Self::Store(Box::new(error))
    }
}

impl From<crate::BlobError> for BackupError {
    fn from(error: crate::BlobError) -> Self {
        Self::Store(Box::new(error.into()))
    }
}

/// Set in restored installations until an operator reviews the destination.
pub const SUSPENDED: crate::Table<(), ()> = crate::Table::new("backup.suspended", 1);

/// Older hosts do not enforce the restore queue or its review period.
/// Record this compatibility barrier even for backups taken before upgrade.
pub const REPLAY_MIGRATION: crate::StoreMigration = crate::StoreMigration {
    id: "privacy.erasure-replay",
    summary: "Require a host that replays staged erasures before sign-in",
    reversibility: crate::Reversibility::RequiresRestore,
    batch: |_, _| Ok(None),
};

/// A restored installation still needs its first-start review window.
pub const REVIEW_PENDING: crate::Table<(), ()> = crate::Table::new("backup.review_pending", 1);

impl crate::Store {
    fn suspend_backups(&self) -> crate::Result<()> {
        use crate::{ReadTransaction, Storage, Table, WriteTransaction};

        const CONFIG: Table<(), serde_json::Value> = Table::new("backup.config", 1);
        // The entire restore is still private. Fence pre-replay binaries
        // before publication, independently of the first host startup.
        self.migration_batch(&REPLAY_MIGRATION)?;
        self.write(|tx| {
            tx.put(REVIEW_PENDING, &(), &(), None)?;
            if tx.get(CONFIG, &())?.is_some() {
                tx.put(SUSPENDED, &(), &(), None)?;
            }
            Ok(())
        })
    }
}
