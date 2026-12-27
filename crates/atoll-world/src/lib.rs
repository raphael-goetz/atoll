//! Immutable map revisions, bounded Java world imports and build workspaces.
//!
//! Stage a world before starting the catalog transaction. All edits to branch
//! heads use the same embedded store as the operation receipt and audit record.
//! File and database I/O is synchronous. Call from a blocking worker.

mod access;
mod allocation;
mod archive;
mod blocks;
mod catalog;
pub mod chunk;
mod comparison;
mod delivery;
pub mod manor;
mod metadata;
mod platform;
pub mod player_files;
pub mod privacy;
mod region;
mod release;
mod review;
mod snapshot;
mod tree;
mod validation;
mod workspace;

pub use access::*;
pub use allocation::*;
pub use archive::{SkipReason, Skipped};
pub use catalog::*;
pub use comparison::*;
pub use delivery::*;
pub use metadata::*;
pub use platform::{Cuboid, Platform};
pub use region::{ChunkObject, RegionIndex};
pub use release::*;
pub use review::*;
pub use snapshot::*;
pub use tree::{anvil_archive, nearly_full};
pub use validation::*;
pub use workspace::*;

use atoll_store::{BlobError, BlobId, Store};
use atoll_types::{ApiError, ErrorCode};
use std::io;

/// Shared embedded catalog and immutable object pool.
#[derive(Clone)]
pub struct MapStore {
    pub(crate) store: Store,
}

impl MapStore {
    /// Use the same handle as the registry's transactional write services.
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

/// A world operation can fail before or during a database transaction.
pub type Result<T> = std::result::Result<T, WorldError>;

/// Domain diagnostics contain relative world paths or logical field paths.
/// Keep untrusted path components and filesystem errors off public surfaces.
#[derive(Debug, thiserror::Error)]
pub enum WorldError {
    /// The project, world or a protected region denies this operation.
    #[error("map access denied")]
    Forbidden,
    /// The map, branch or upload is absent in this scope.
    #[error("map resource not found")]
    NotFound,
    /// Stale head, occupied lease, invalid generation or concurrent edit.
    #[error("map state changed or workspace is in use")]
    Conflict,
    /// The selected source needs an offline bake before the writer can use it.
    #[error("lobby lighting needs preparation")]
    LightingRequired,
    /// A build session holds the branch. Only that session may change it.
    #[error("branch \"{branch}\" is open in a build session")]
    InUse {
        /// The held branch.
        branch: String,
    },
    /// The last save of a build session has not finished, or failed.
    #[error("the last save of branch \"{branch}\" has not finished")]
    Unsaved {
        /// The held branch.
        branch: String,
    },
    /// The caller can read the branch, but edited an older manifest.
    #[error("map revision changed to {current}")]
    StaleRevision {
        /// Manifest on which the draft was based.
        expected: BlobId,
        /// Current manifest at the time the edit was rejected.
        current: BlobId,
    },
    /// A container, dependency or field broke an invariant.
    #[error("{path}: {reason}")]
    Invalid {
        /// Relative path to the failing input.
        path: String,
        /// Invariant that failed.
        reason: &'static str,
    },
    /// A released variant cannot be sent to the server of a match.
    #[error("map \"{map}\" cannot start from {variant}: {reason}")]
    Undeliverable {
        /// Name of the map.
        map: String,
        /// The release or channel that selected the variant.
        variant: String,
        /// What is wrong and what helps.
        reason: &'static str,
    },
    /// A named object is missing, too large or damaged.
    #[error("{path}: {source}")]
    Object {
        /// Object role, index or dependency.
        path: String,
        /// Verification failure.
        #[source]
        source: BlobError,
    },
    /// Malformed or unsupported Java NBT.
    #[error("{path}: {source}")]
    Nbt {
        /// File and, for regions, chunk coordinates.
        path: String,
        /// Field-level cause.
        #[source]
        source: chunk::ChunkError,
    },
    /// Invalid gameplay metadata.
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    /// Malformed archive.
    #[error("upload: invalid zip archive")]
    Zip(#[from] zip::result::ZipError),
    /// Local input or output failure.
    #[error("world I/O failed")]
    Io(#[from] io::Error),
    /// Failed to publish an immutable object.
    #[error(transparent)]
    Blob(#[from] BlobError),
    /// Catalog failure.
    #[error(transparent)]
    Store(atoll_store::Error),
    /// Damaged or unrepresentable manifest.
    #[error("invalid snapshot JSON")]
    Json(#[from] serde_json::Error),
}

/// Detail of a refusal that names the branch held by a build session.
const SESSION: &str = "build_session";
/// Detail that says that the session's last save has not finished.
const UNSAVED: &str = "unsaved";

impl WorldError {
    /// The chunk that a world file broke in, if the error is about one.
    pub fn chunk(&self) -> Option<[i32; 2]> {
        let (Self::Nbt { path, .. } | Self::Invalid { path, .. }) = self else {
            return None;
        };
        // The region reader labels every chunk as `region/r.0.0.mca[x,z]`.
        let (x, z) = path
            .strip_suffix(']')?
            .rsplit_once('[')?
            .1
            .split_once(',')?;
        Some([x.parse().ok()?, z.parse().ok()?])
    }
}

fn invalid(path: impl Into<String>, reason: &'static str) -> WorldError {
    WorldError::Invalid {
        path: path.into(),
        reason,
    }
}

impl From<atoll_store::Error> for WorldError {
    fn from(error: atoll_store::Error) -> Self {
        match &error {
            atoll_store::Error::Rejected(e) if e.code == ErrorCode::Forbidden => Self::Forbidden,
            atoll_store::Error::Rejected(e) if e.code == ErrorCode::Conflict => {
                // A failed standalone commit crossed the store's rollback boundary.
                if let Some(branch) = e.details[SESSION].as_str() {
                    let branch = branch.into();
                    return if e.details[UNSAVED] == true {
                        Self::Unsaved { branch }
                    } else {
                        Self::InUse { branch }
                    };
                }
                let revision = |name: &str| e.details[name].as_str()?.parse().ok();
                match (revision("expected_revision"), revision("current_revision")) {
                    (Some(expected), Some(current)) => Self::StaleRevision { expected, current },
                    _ => Self::Conflict,
                }
            }
            atoll_store::Error::Rejected(e) if e.code == ErrorCode::NotFound => Self::NotFound,
            atoll_store::Error::Conflict { .. } => Self::Conflict,
            _ => Self::Store(error),
        }
    }
}

impl From<WorldError> for ApiError {
    fn from(error: WorldError) -> Self {
        if let WorldError::Nbt { .. } = &error
            && let Some([x, z]) = error.chunk()
        {
            return Self::new(
                ErrorCode::InvalidInput,
                format!("The world cannot be read: chunk {x}, {z} is damaged or holds too much"),
            );
        }
        match error {
            WorldError::Forbidden => Self::new(ErrorCode::Forbidden, "Map access denied"),
            WorldError::NotFound => Self::new(ErrorCode::NotFound, "Map resource not found"),
            WorldError::Conflict => {
                Self::new(ErrorCode::Conflict, "Map changed or workspace is in use")
            }
            WorldError::LightingRequired => Self::new(
                ErrorCode::Conflict,
                "Lobby lighting needs preparation. Retry the operation.",
            ),
            WorldError::InUse { branch } => {
                let mut error = Self::new(
                    ErrorCode::Conflict,
                    format!(
                        "Branch \"{branch}\" is open in a build session. It can be changed when that session has been saved and closed, about a minute after the last builder or edit in it."
                    ),
                );
                error.details = serde_json::json!({ SESSION: branch });
                error
            }
            WorldError::Unsaved { branch } => {
                let mut error = Self::new(
                    ErrorCode::Conflict,
                    format!(
                        "The last save of branch \"{branch}\" in a build session has not finished. If it failed, build.abandon decides what happens to that work, and nothing else can change the branch before."
                    ),
                );
                error.details = serde_json::json!({ SESSION: branch, UNSAVED: true });
                error
            }
            WorldError::StaleRevision { expected, current } => {
                let mut error = Self::new(
                    ErrorCode::Conflict,
                    format!(
                        "The map branch has moved to revision {current}. Reload it before saving."
                    ),
                );
                error.details = serde_json::json!({
                    "expected_revision": expected,
                    "current_revision": current,
                });
                error
            }
            WorldError::Store(e) => e.into(),
            WorldError::Invalid { path, reason } => match path.strip_prefix("placements/") {
                Some(name) => Self::new(
                    ErrorCode::InvalidInput,
                    format!("Placed model \"{name}\": {reason}"),
                ),
                None => Self::new(ErrorCode::InvalidInput, reason),
            },
            error @ WorldError::Undeliverable { .. } => {
                // The text names no path, so it can start a sentence as it is.
                let text = error.to_string();
                Self::new(ErrorCode::InvalidInput, text.replacen("map", "Map", 1))
            }
            WorldError::Metadata(_) | WorldError::Nbt { .. } | WorldError::Zip(_) => {
                Self::new(ErrorCode::InvalidInput, "Invalid map input")
            }
            _ => Self::new(ErrorCode::Internal, "Map storage or verification failed"),
        }
    }
}

impl From<WorldError> for atoll_store::Error {
    fn from(error: WorldError) -> Self {
        match error {
            WorldError::Store(e) => e,
            other => Self::Rejected(other.into()),
        }
    }
}
