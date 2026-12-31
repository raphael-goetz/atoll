//! Offline parts contract. Nothing here installs code, opens a network
//! connection, grants rights or executes a guest.
//!
//! Use [`parse`] and [`resolve`] on manifests for a proposed installation.
//! [`check`] also reads a folder and checks its files against a lock if present.
//! Page, list and recipe descriptions are portable JSON with generated schemas.

#[cfg(unix)]
mod active;
#[cfg(unix)]
pub use active::{ActivePart, ActiveSet};
#[cfg(unix)]
mod authority;
mod bundle;
pub use bundle::{BUNDLE_LIMIT, decode_folder, encode_folder};
mod catalogue;
mod commands;
mod documents;
#[cfg(unix)]
mod folder;
mod function;
mod manifest;
mod problems;
mod resolve;
use problems::Problems;

pub mod list;
pub mod page;
pub mod recipe;

pub use catalogue::{Catalogue, HostItem, HostKind, catalogue, reserved};
pub use commands::command_owner;
pub use documents::{About, Definition, Documents, Operation, Pace, PublicEvent, Rhythm, Risk};
#[cfg(unix)]
pub use folder::{
    Checked, Draft, Lock, Pin, check, check_draft, check_files, check_set, check_with, read_folder,
};
pub use function::{Cutoff, Fact, FactUse, Function, Key, KeyKind, Read, followed};
pub use manifest::{
    Contribution, Dependency, Git, Kind, Manifest, Replacement, StandIn, Word, parse,
};
pub use resolve::{Resolution, resolve};

use serde::Serialize;

/// Event of a click that carries a word and an entry.
pub const CLICK: &str = "atoll.interaction.accepted";

/// Event of a click on a character or a floating text, for the entries that
/// the player has taken up and that name it.
pub const FIGURE: &str = "atoll.figure.clicked";

/// An author can fix independent problems together. Paths are relative to the
/// part. Line one is used for a missing file or a binary.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, thiserror::Error)]
#[error("{file}:{line}: {message}")]
pub struct Problem {
    /// File within the folder.
    pub file: String,
    /// One-based line number.
    pub line: usize,
    /// What to change.
    pub message: String,
}

impl Problem {
    fn new(file: &str, line: usize, message: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            line: line.max(1),
            message: message.into(),
        }
    }

    fn manifest(line: usize, message: impl Into<String>) -> Self {
        Self::new("part.toml", line, message)
    }
}

fn name(s: &str) -> bool {
    // IDs appear in paths, bindings and diagnostics. Keep them portable.
    s.len() <= 96
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn qualified(s: &str) -> bool {
    s.len() <= 96 && s.contains('.') && s.split('.').all(name)
}

fn path(s: &str) -> bool {
    // Bound traversal depth and fit portable archive paths. Never clean up
    // an alias such as a/../b, since that changes the bytes named by a lock.
    s.len() <= 240
        && s.split('/').count() <= 12
        && s.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        })
}
