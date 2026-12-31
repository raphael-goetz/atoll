//! Events of parts as the recipes of a network see them. Never forward this
//! record: it names the consumer and the chain before it. Listeners outside
//! read the public record that the operation registry writes beside it.

use atoll_store::Result;
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Internal topic. No subscription can name it.
pub const PUBLISHED: &str = "parts.event.published";

/// Only event names, never the original caller, receipt or evidence.
/// Bound even a cycle that crosses several parts and survives a restart.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct History(Vec<String>);

impl History {
    /// Extend one branch before accepting the proposal.
    pub fn including(&self, kind: &str) -> Result<Self> {
        if self.0.len() >= 8 || self.0.iter().any(|name| name == kind) {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "A chain of part events must end within eight steps without repeating an event",
            )
            .into());
        }
        let mut next = self.clone();
        next.0.push(kind.into());
        Ok(next)
    }
}

/// A host-created publication, written with the producing delivery's receipt.
#[derive(Deserialize, Serialize)]
pub struct Published {
    /// Installation scope.
    pub network: NetworkId,
    /// Permanent ID of the provider.
    pub source: String,
    /// Qualified operation or recipe that accepted the proposal.
    pub consumer: String,
    /// Host ID of the occurrence, the same as in the public record.
    pub id: OperationId,
    /// UTC milliseconds at settlement.
    pub occurred_at: u64,
    /// Qualified name of the event.
    pub kind: String,
    /// Public schema version.
    pub version: u32,
    /// Only the checked public fields.
    pub body: Value,
    /// Internal cycle guard, including this event.
    pub history: History,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_ends_at_a_repeated_event_or_after_eight() -> Result<()> {
        let start = History::default().including("demo.started")?;
        let next = start.including("demo.picked")?;
        assert!(next.including("demo.started").is_err());
        // Another branch from the same event has a chain of its own.
        assert!(start.including("demo.picked").is_ok());
        let mut chain = History::default();
        for n in 0..8 {
            chain = chain.including(&format!("demo.step_{n}"))?;
        }
        assert!(chain.including("demo.last").is_err());
        Ok(())
    }
}
