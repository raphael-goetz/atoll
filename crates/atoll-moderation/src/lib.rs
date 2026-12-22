//! Network-scoped sanction decisions and local enforcement.
//!
//! Management clients use the operation registry. Trusted edge adapters use
//! [feed] and [edge] to replicate player-facing restrictions without case notes.
//! [cases] holds reports, case timelines and preserved evidence.
//! [appeals] lets a sanctioned player contest a decision in its case.

pub mod appeals;
pub mod cases;
pub mod decisions;
pub mod edge;
pub mod feed;
pub mod observe;
pub mod policy;
pub use decisions::privacy;
