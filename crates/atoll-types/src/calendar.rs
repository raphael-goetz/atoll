//! The time zone in which a network counts its days.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// Answer of `network.time_zone.get`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TimeZoneView {
    /// Name of the time zone, such as `Europe/Berlin`.
    pub zone: String,
    /// When the next day begins for this network.
    pub next_day: Timestamp,
    /// Every name that the network can choose.
    pub choices: Vec<String>,
}

/// Request of `network.time_zone.set`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetTimeZone {
    /// Name of a place, such as `Europe/Berlin`, or `UTC`.
    pub zone: String,
}

/// Answer of `network.time_zone.set`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TimeZoneSaved {
    /// Name of the time zone.
    pub zone: String,
    /// When the next day begins for this network.
    pub next_day: Timestamp,
}
