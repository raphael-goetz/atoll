//! Network-scoped sanction decisions and local enforcement.
//!
//! Management clients use the operation registry. Trusted edge adapters use
//! [feed] and [edge] to replicate player-facing restrictions without case notes.

pub mod decisions;
pub mod edge;
pub mod feed;
pub mod policy;
pub use decisions::privacy;
