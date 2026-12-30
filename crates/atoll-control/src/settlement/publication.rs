//! Outbox format shared by service consumers and the authorized event reader.
//! Never forward the stored payload itself. Only the envelope, checked body
//! and public schema version may cross the subscriber boundary.

use atoll_part::PublicEvent;
use atoll_store::{Event, Result};
use atoll_types::{ApiError, ErrorCode, EventEnvelope, NetworkId, OperationId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Internal topic. The public topic is the event's qualified name.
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
    /// Stable host ID, independent of any upstream delivery ID.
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

/// Project one outbox position. The adapter must check the current provider,
/// version, schema and subscriber grant on *every* send, including replay.
/// The adapter never receives an envelope for another network.
pub fn project(
    event: &Event,
    network: NetworkId,
    authorize: impl FnOnce(&Published) -> std::result::Result<(), ApiError>,
) -> Result<Option<PublicEvent>> {
    if event.topic != PUBLISHED {
        return Ok(None);
    }
    let row: Published = serde_json::from_value(event.payload.clone())?;
    if row.network != network {
        return Ok(None);
    }
    authorize(&row)?;
    Ok(Some(PublicEvent {
        envelope: EventEnvelope {
            id: row.id,
            cursor: event.seq,
            operation: row.consumer,
            topic: row.kind,
        },
        version: row.version,
        body: row.body,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_uses_the_same_cursor_but_needs_permission_again() -> Result<()> {
        let network = NetworkId::generate();
        let id = OperationId::generate();
        let row = Published {
            network,
            id,
            source: "demo.garden".into(),
            consumer: "demo.pick".into(),
            occurred_at: 20,
            kind: "demo.picked".into(),
            version: 2,
            body: json!({"count":1}),
            history: History::default()
                .including("demo.started")?
                .including("demo.picked")?,
        };
        let event = Event {
            seq: 42,
            topic: PUBLISHED.into(),
            payload: serde_json::to_value(row)?,
        };
        let allow = |row: &Published| {
            assert_eq!(row.source, "demo.garden");
            assert!(row.history.including("demo.started").is_err());
            Ok(())
        };
        for _ in 0..2 {
            let item = project(&event, network, allow)?.unwrap();
            assert_eq!(item.envelope.id, id);
            assert_eq!(item.envelope.cursor, 42);
            assert_eq!(item.envelope.topic, "demo.picked");
            assert_eq!(item.body, json!({"count":1}));
            assert!(!serde_json::to_string(&item)?.contains("demo.started"));
        }
        assert!(
            project(&event, network, |_| Err(ApiError::new(
                ErrorCode::Forbidden,
                "Access revoked"
            )))
            .is_err()
        );
        assert!(project(&event, NetworkId::generate(), |_| panic!("wrong network"))?.is_none());
        Ok(())
    }
}
