use std::{fmt, str::FromStr, time::Duration};

use jiff::tz::Offset;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An instant serialized as an RFC 3339 string in UTC, for example
/// `2026-01-02T03:04:05.123Z`. Inputs may carry an explicit offset.
/// Fractional seconds retain up to nanosecond precision.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "jiff::Timestamp")]
#[schemars(with = "String", extend("format" = "date-time"))]
pub struct Timestamp(jiff::Timestamp);

/// The input cannot be represented as an RFC 3339 timestamp in UTC.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error,
)]
#[error("invalid timestamp or UTC year outside the RFC 3339 range")]
pub struct ParseTimestampError;

impl Timestamp {
    /// Read the current UTC time from the system or browser clock.
    pub fn now() -> Self {
        Self(jiff::Timestamp::now())
    }

    /// Access the underlying Jiff timestamp.
    pub const fn into_jiff(self) -> jiff::Timestamp {
        self.0
    }

    /// Add a fixed duration, returning `None` if the result is out of range.
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).ok().map(Self)
    }

    /// Subtract a fixed duration, returning `None` if the result is out of range.
    pub fn checked_sub(self, duration: Duration) -> Option<Self> {
        self.0.checked_sub(duration).ok()?.try_into().ok()
    }

    /// Return elapsed time, or `None` if `earlier` is later than this instant.
    pub fn duration_since(self, earlier: Self) -> Option<Duration> {
        self.0.duration_since(earlier.0).try_into().ok()
    }
}

impl TryFrom<jiff::Timestamp> for Timestamp {
    type Error = ParseTimestampError;

    fn try_from(value: jiff::Timestamp) -> Result<Self, Self::Error> {
        // Jiff also supports negative years, which need a signed, expanded date.
        if Offset::UTC.to_datetime(value).year() < 0 {
            return Err(ParseTimestampError);
        }
        Ok(Self(value))
    }
}

impl FromStr for Timestamp {
    type Err = ParseTimestampError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<jiff::Timestamp>()
            .map_err(|_| ParseTimestampError)?
            .try_into()
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
