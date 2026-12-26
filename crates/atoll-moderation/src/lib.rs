//! Network-scoped sanction decisions and local enforcement.
//!
//! Management clients use the operation registry. Trusted edge adapters use
//! [feed] and [edge] to replicate player-facing restrictions without case notes.
//! [cases] holds reports, case timelines and preserved evidence.
//! [appeals] lets a sanctioned player contest a decision in its case.
//! [notify] records outbox facts for optional notifications.
//! [stats] counts cases, appeals and conversations for the support dashboard.
//! [support] holds the conversations between players and staff.

pub mod appeals;
pub mod cases;
pub mod decisions;
pub mod edge;
pub mod feed;
pub mod insights;
pub mod notify;
pub mod observe;
pub mod policy;
pub mod stats;
pub mod support;
pub use decisions::privacy;
