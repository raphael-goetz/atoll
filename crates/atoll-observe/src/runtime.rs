use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Fixed-size observation of one game instance, suitable for bounded node history.
///
/// Tick measurements describe the last completed tick. Counters start from zero
/// with each process generation. Process measurements are shared by all engines
/// when several engines are embedded in one process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuntimeMetrics {
    /// Completed simulation ticks.
    pub tick_count: u64,
    /// Thousandths of a tick per second over the last 20 completion intervals.
    /// Zero until two ticks have completed or when the ticker has stalled.
    pub tps_milli: u32,
    /// Whole tick through the final callbacks, in nanoseconds.
    pub tick_ns: u64,
    /// Pre-tick command work in nanoseconds, including content work.
    pub command_ns: u64,
    /// Content callbacks within the command batch, in nanoseconds.
    pub content_ns: u64,
    /// Simulation work in nanoseconds.
    pub simulation_ns: u64,
    /// Tick-end callbacks in nanoseconds.
    pub end_event_ns: u64,
    /// Delay from the scheduled tick start in nanoseconds.
    pub scheduling_delay_ns: u64,
    /// Cumulative number of ticks that missed their deadline.
    pub missed_deadlines: u64,
    /// Commands waiting for the next tick.
    pub command_queue_depth: u32,
    /// Network players, excluding simulated players.
    pub players: u32,
    /// Non-spectating players from the same observation.
    pub participants: u32,
    /// Loaded non-player entities across dimensions.
    pub entities: u64,
    /// Loaded terrain chunks across dimensions.
    pub loaded_chunks: u64,
    /// Chunk deliveries waiting across players. Absent if a sender was busy.
    pub pending_chunks: Option<u64>,
    /// Queued Java payload bytes, including packets waiting on slow writers.
    pub outbound_queue_bytes: u64,
    /// Process resident memory in bytes. Zero if unavailable.
    pub rss_bytes: u64,
    /// Accumulated process CPU time across threads in milliseconds. Zero if unavailable.
    pub cpu_time_ms: u64,
}
