//! Numeric network dashboards and the separately authorized case index.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{CaseId, GroupId, Timestamp};

/// UTC calendar buckets, including the current partial hour or day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Range {
    /// Current hour and 23 preceding hours.
    #[default]
    #[serde(rename = "24h")]
    Hours24,
    /// Today and six preceding days.
    #[serde(rename = "7d")]
    Days7,
    /// Today and 29 preceding days.
    #[serde(rename = "30d")]
    Days30,
    /// Today and 89 preceding days.
    #[serde(rename = "90d")]
    Days90,
}

/// Percentiles of completed durations. Null means no observations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Timing {
    /// Number of completed observations.
    pub samples: u64,
    /// Upper bound of the bucket containing the middle observation.
    pub median_seconds: Option<u64>,
    /// Upper bound of the bucket containing the 90th percentile.
    pub p90_seconds: Option<u64>,
}

/// Concurrent players in one hour or day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlayerPoint {
    /// Inclusive UTC bucket start.
    pub start: Timestamp,
    /// Highest concurrent count in the bucket.
    pub peak: u64,
}

/// Distinct players online during one UTC day, including overnight stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DailyPlayers {
    /// Midnight UTC.
    pub start: Timestamp,
    /// Cardinality estimated from a fixed-size sketch.
    pub estimated: u64,
}

/// UTC interval covered by a dashboard, including the current partial bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Coverage {
    /// Start of collection for this network, even if older data has expired.
    pub counted_since: Timestamp,
    /// Beginning of the first calendar bucket requested.
    pub requested_from: Timestamp,
    /// First instant covered after collection and retention limits.
    pub from: Timestamp,
    /// Time of this snapshot.
    pub as_of: Timestamp,
}

/// Network workload. A group selection affects only players and queues.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Activity {
    /// Window for the historical series and totals.
    #[serde(flatten)]
    pub coverage: Coverage,
    /// Players connected now.
    pub online: u64,
    /// Highest concurrency across the selected buckets.
    pub peak: u64,
    /// Hourly or daily peaks, oldest first.
    pub players: Vec<PlayerPoint>,
    /// Daily estimates, today only for the hourly view.
    pub unique: Vec<DailyPlayers>,
    /// Groups with retained observations in this network.
    pub groups: Vec<GroupId>,
    /// Waits for admitted tickets.
    pub queue: Timing,
    /// Tickets abandoned before admission.
    pub abandoned: u64,
    /// Currently open or claimed cases across the network.
    pub unresolved: u64,
    /// Age of the oldest such case, or null when none are open.
    pub oldest_seconds: Option<u64>,
    /// Time to a first staff response.
    pub first_reply: Timing,
    /// Time until a support conversation ended.
    pub resolution: Timing,
}

/// Privileged counts in a network, without subjects or case material.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Oversight {
    /// Additional reports on an existing case.
    pub repeat_reports: u64,
    /// Appeals that left the sanction unchanged.
    pub upheld: u64,
    /// Appeals that reduced the sanction.
    pub reduced: u64,
    /// Appeals that lifted the sanction.
    pub lifted: u64,
    /// Reductions and revocations, including appeal outcomes.
    pub reversals: u64,
    /// Authorized filter overrides.
    pub filter_overrides: u64,
    /// Deliveries that exhausted retries.
    pub delivery_failures: u64,
    /// Authorized adjustments to the economy.
    pub economy_adjustments: u64,
}

/// Privileged dashboard with its own coverage, independent of activity access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OversightReport {
    /// Window for all counters.
    #[serde(flatten)]
    pub coverage: Coverage,
    /// Decisions and exceptions within the window.
    #[serde(flatten)]
    pub counts: Oversight,
}

/// One unresolved case, available only to case readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CaseRow {
    /// Use with moderation.case.get for the separately audited timeline.
    pub id: CaseId,
    /// Original opening time.
    pub opened: Timestamp,
    /// Whether a moderator owns the case.
    pub claimed: bool,
}
