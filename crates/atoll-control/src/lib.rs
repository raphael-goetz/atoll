//! Desired state, placement and the supervised-process contract.
//!
//! The registry authorizes each command before constructing a [Boundary].
//! [reconcile] is pure. A [Change] prepares the corresponding transactional
//! writes, which the registry commits alongside its receipt, audit and event.

mod access;
pub mod admission;
pub mod admission_privacy;
mod arena;
pub mod calendar;
mod commands;
mod content;
mod deploy;
mod dev;
pub mod handoff;
mod health;
mod limits;
mod live;
mod manifest;
mod maps;
mod model;
mod open;
mod planner;
mod queries;
pub mod queues;
mod repository;
mod results;
mod rollout;
mod routing;
mod runtime;
pub mod scaling;
mod secrets;
pub mod server_privacy;
pub mod settlement;

pub use access::*;
pub use arena::*;
pub use commands::*;
pub use content::*;
pub use deploy::*;
pub use dev::*;
pub use health::*;
pub use limits::*;
pub use live::*;
pub use manifest::*;
pub use maps::*;
pub use model::*;
pub use open::*;
pub use planner::*;
pub use queries::*;
pub use repository::{Boundary, Change, Prepared, Query, instance_groups, retained_blobs};
pub use results::*;
pub use rollout::*;
pub use routing::*;
pub use runtime::*;
pub use secrets::*;

use atoll_types::{ApiError, ErrorCode};
use serde_json::json;

fn invalid(path: impl Into<String>, message: &'static str) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message);
    error.details = json!({"path": path.into()});
    error
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

fn missing(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, message)
}

fn forbidden() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Resource outside the authorized boundary",
    )
}

// Stable names within a freshly minted network give plans reproducible IDs.
// Retain the parent's ULID time, domain-separate the remaining 80 bits.
fn child_id(parent: u128, kind: &str, name: &str) -> u128 {
    let digest = blake3::hash(format!("{parent}:{kind}:{name}").as_bytes());
    let mut bytes = parent.to_be_bytes();
    bytes[6..].copy_from_slice(&digest.as_bytes()[..10]);
    u128::from_be_bytes(bytes)
}
