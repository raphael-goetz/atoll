use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Longest development capture, in wall-clock seconds.
pub const MAX_PROFILE_SECONDS: u32 = 60;
/// A sprinting server also stops after this many complete ticks.
pub const MAX_PROFILE_TICKS: u32 = MAX_PROFILE_SECONDS * 20;
/// Stable names of the four ticker phases and five measured world systems.
pub const PROFILE_SYSTEMS: [&str; 9] = [
    "commands",
    "content",
    "simulation",
    "end_event",
    "packets",
    "chunks",
    "players",
    "entities",
    "block_entities",
];

/// One timed system. World work is summed across all worlds in a tick, so
/// parallel work may exceed the wall-clock duration of simulation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileSystem {
    /// Fixed engine label. Content is a subset of command work.
    #[schemars(length(max = 32))]
    pub name: String,
    /// Arithmetic mean per tick in nanoseconds.
    pub mean_ns: u64,
    /// Highest time in any one tick, in nanoseconds.
    pub max_ns: u64,
}

/// One development capture. The last summary stays available until the next start.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TickProfile {
    /// More completed ticks can still contribute.
    pub active: bool,
    /// Number of completed ticks in the sample.
    #[schemars(range(max = 1200))]
    pub ticks: u32,
    /// Ticks in the sample that missed their deadline.
    pub missed: u32,
    /// Average whole tick duration in nanoseconds.
    pub mean_ns: u64,
    /// Longest whole tick in nanoseconds.
    pub max_ns: u64,
    /// Per-phase and per-system durations, highest average first.
    #[schemars(length(max = 9))]
    pub systems: Vec<ProfileSystem>,
}

impl TickProfile {
    /// Check the bounds and names before accepting a remote observation.
    pub fn valid(&self) -> bool {
        self.ticks <= MAX_PROFILE_TICKS
            && !(self.active && self.ticks == MAX_PROFILE_TICKS)
            && self.missed <= self.ticks
            && self.mean_ns <= self.max_ns
            && self.systems.len() <= PROFILE_SYSTEMS.len()
            && self.systems.iter().enumerate().all(|(index, system)| {
                PROFILE_SYSTEMS.contains(&system.name.as_str())
                    && system.mean_ns <= system.max_ns
                    && (index == 0 || self.systems[index - 1].mean_ns >= system.mean_ns)
                    && !self.systems[..index]
                        .iter()
                        .any(|other| other.name == system.name)
            })
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_profile_fits_one_kib_and_rejects_unbounded_observations() -> serde_json::Result<()> {
        let mut profile = TickProfile {
            active: false,
            ticks: MAX_PROFILE_TICKS,
            missed: MAX_PROFILE_TICKS,
            mean_ns: u64::MAX,
            max_ns: u64::MAX,
            systems: PROFILE_SYSTEMS
                .map(|name| ProfileSystem {
                    name: name.into(),
                    mean_ns: u64::MAX,
                    max_ns: u64::MAX,
                })
                .into(),
        };
        assert!(profile.valid());
        assert!(serde_json::to_vec(&profile)?.len() < 1024);
        profile.active = true;
        assert!(!profile.valid());
        profile.active = false;
        profile.ticks += 1;
        assert!(!profile.valid());
        profile.ticks = MAX_PROFILE_TICKS;
        profile.systems.push(profile.systems[0].clone());
        assert!(!profile.valid());
        profile.systems.pop();
        profile.systems[0].name = PROFILE_SYSTEMS[1].into();
        assert!(!profile.valid());
        profile.systems[0].name = "arbitrary".repeat(1024);
        assert!(!profile.valid());
        Ok(())
    }
}
