//! Chat quotas on the trusted server clock.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A continuously replenished token bucket. Each attempt costs one token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bucket {
    /// Maximum accumulated tokens, at least one.
    pub burst: u16,
    /// Milliseconds to replenish one token, from 1 to 60,000.
    pub refill_ms: u32,
}

/// Quotas selected by the final canonical channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RateLimits {
    /// Each player carries their outstanding refill time across channels.
    pub player: Bucket,
    /// Shared by all senders on this channel.
    pub channel: Bucket,
    /// Maximum charged attempts by one player in a rolling second, from 1 to 32.
    pub flood_per_second: u16,
    /// Suppress repeated folded text by this player on this channel for 1 to
    /// 60,000 ms. A player can have up to 64 unexpired distinct fingerprints.
    pub duplicate_window_ms: u32,
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            player: Bucket {
                burst: 10,
                refill_ms: 500,
            },
            channel: Bucket {
                burst: 500,
                refill_ms: 5,
            },
            flood_per_second: 8,
            duplicate_window_ms: 5_000,
        }
    }
}

/// Redacted reason for suppressing an attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LimitReason {
    /// The sender has exhausted their token bucket.
    Player,
    /// The channel has exhausted its aggregate token bucket.
    Channel,
    /// Too many messages in a rolling second.
    Flood,
    /// This sender recently submitted equivalent text on this channel.
    Duplicate,
    /// The limiter cannot safely track another entry.
    Capacity,
    /// The server clock moved backwards or a deadline cannot be represented.
    Clock,
}
