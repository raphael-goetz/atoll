//! Read-only Octopus scans, development draft staging and reconciliation.
//!
//! Only the control host supplies [Profiles]. Transport inputs can select an
//! alias and approve a [Summary], never a file, endpoint or credential.
//! See `docs/development/octopus-import.md` for the supported source contract.

mod mapping;
mod plan;
mod profiles;
mod report;
pub mod source;

use atoll_kraken::canonical_json;
use atoll_store::BlobId;
use atoll_types::{ApiError, ErrorCode};
use serde::Serialize;

pub use mapping::Mapping;
pub use profiles::{Profiles, Scan, valid_profile};
pub use report::{
    Action, Decision, Gap, Plan, Provenance, Reconciliation, Report, Summary, Target, provenance,
    report,
};

type Result<T> = std::result::Result<T, ApiError>;

fn invalid(reason: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, reason)
}

fn conflict() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Octopus import changed, review a fresh scan",
    )
}

fn digest(value: impl Serialize) -> Result<BlobId> {
    let value = serde_json::to_value(value).map_err(atoll_store::Error::from)?;
    Ok(BlobId::digest(
        &canonical_json(&value).map_err(atoll_store::Error::from)?,
    ))
}
