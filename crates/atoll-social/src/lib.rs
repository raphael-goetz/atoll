//! Network-scoped social authority. Use the operation registry for linked
//! player and staff requests. Only trusted session owners and admission code
//! should call the in-process edge contracts. Every write joins its caller's
//! transaction. Always propagate errors to roll back the entire change.

mod changes;
mod party;
pub mod policy;
pub mod privacy;
mod queries;
mod repository;
mod sessions;

pub use changes::{Change, commit, preview};
pub use queries::{
    admission_allowed, audience, concealed, follow, invite_delivery, lookup, overview,
    remains_solo, reservation_roster, roster, waiting_allowed, waiting_groups, waiting_party,
};
pub use repository::{TOPIC, maintain, revision, subscribe};
pub use sessions::{bind_peer, session};

use atoll_types::{ApiError, ErrorCode};

/// Deliberately identical for missing, hidden, restricted and blocked contacts.
pub fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Social action unavailable")
}

fn conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Social state changed")
}

fn internal() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Social state unavailable")
}
