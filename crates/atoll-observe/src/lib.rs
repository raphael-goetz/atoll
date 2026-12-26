//! Local tracing, metrics and health checks for Atoll services.
//!
//! Each process keeps its own [`Registry`]. Static names and fixed histogram
//! bounds are enough for the initial signals. A small registry avoids a global
//! recorder, a separate exporter dependency and per-request metric labels.
//! Keep identifiers on spans and exclude sensitive data at the call site.
//!
//! ```
//! use atoll_observe::{Registry, LATENCY_BUCKETS_SECONDS};
//!
//! let mut registry = Registry::default();
//! let ticks = registry.counter("atoll_ticks_total")?;
//! let durations = registry.histogram("atoll_tick_seconds", LATENCY_BUCKETS_SECONDS)?;
//! ticks.increment(1);
//! durations.observe(0.035)?;
//! assert!(registry.render_prometheus().contains("atoll_ticks_total 1\n"));
//! # Ok::<(), atoll_observe::MetricError>(())
//! ```

mod health;
mod logging;
mod metrics;
mod runtime;

pub use health::{Health, HealthStatus};
pub use logging::{Guard, InitError, LogFormat, ObserveConfig, init, try_init};
pub use metrics::{Counter, Gauge, Histogram, LATENCY_BUCKETS_SECONDS, MetricError, Registry};
pub use runtime::{
    MAX_PROFILE_SECONDS, MAX_PROFILE_TICKS, PROFILE_SYSTEMS, ProfileSystem, RuntimeMetrics,
    TickProfile,
};
