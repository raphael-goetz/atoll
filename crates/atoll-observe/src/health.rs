use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Severity of an individual check or the service as a whole.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// Operating normally.
    #[default]
    Ok,
    /// Operating with reduced functionality.
    Degraded,
    /// Unable to provide the required functionality.
    Failed,
}

/// A point-in-time report with one status per named subsystem.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Health {
    /// Short subsystem names such as `storage` or `scheduler`.
    pub checks: BTreeMap<String, HealthStatus>,
}

impl Health {
    /// The worst current check. An empty set of checks is healthy.
    pub fn status(&self) -> HealthStatus {
        self.checks.values().copied().max().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_tracks_failures_and_recovery() -> Result<(), serde_json::Error> {
        let mut health = Health::default();
        assert_eq!(health.status(), HealthStatus::Ok);
        health
            .checks
            .insert("storage".into(), HealthStatus::Degraded);
        health
            .checks
            .insert("scheduler".into(), HealthStatus::Failed);
        assert_eq!(health.status(), HealthStatus::Failed);
        let json = serde_json::to_string(&health)?;
        assert_eq!(
            json,
            r#"{"checks":{"scheduler":"failed","storage":"degraded"}}"#
        );
        assert_eq!(serde_json::from_str::<Health>(&json)?, health);
        health.checks.insert("scheduler".into(), HealthStatus::Ok);
        assert_eq!(health.status(), HealthStatus::Degraded);
        Ok(())
    }
}
