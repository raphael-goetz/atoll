//! Compiled, local routing decisions over an immutable directory capture.
//!
//! [CompiledPolicy::evaluate] is pure and can be replayed by the simulator.
//! [CompiledPolicy::route] additionally records bounded, redacted telemetry.
//! Selection never grants or reserves a seat.

mod decision;
pub mod matchmaking;
mod metrics;
mod model;
mod policy;
pub mod seats;

pub use decision::*;
pub use metrics::RoutingMetrics;
pub use model::*;
pub use policy::{CompiledPolicy, FieldError, ValidationErrors};
