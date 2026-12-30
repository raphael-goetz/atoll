//! Project committed facts into a closed set of recipient-safe fields. Routing
//! metadata stays in the outbox and never enters the signed JSON envelope.

mod registry;

pub use registry::{EventDescriptor, publish_event};
pub(super) use registry::{EventPin, Subscriptions};

use atoll_kraken::{Kraken, ReleaseKind};
use atoll_moderation::{
    cases::{Priority, audit_reference},
    decisions::Change,
    notify::{self, AppealFact, CaseChange, CaseFact, OutcomeCategory},
};
use atoll_store::{Event, Store, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, AppealId, CaseId, NetworkId, OperationId, ReleaseId, Timestamp,
    moderation::{SanctionId, SanctionKind},
};
use atoll_world::{MapId, MapReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) const TEST: &str = "webhook.test";
const DECLARED: &str = "part.public";

// Each native projection defines its own safe body. The same Rust types
// produce the discovery schemas and the values in both delivery paths.
macro_rules! bodies {
    ($($body:ident { $($field:ident: $ty:ty),* } => [$($name:ident = $topic:literal),+];)*) => {
        $(
            #[derive(Serialize, JsonSchema)]
            #[serde(deny_unknown_fields)]
            struct $body { $($field: $ty),* }
            $(pub(super) const $name: &str = $topic;)+
        )*
        fn native() -> impl Iterator<Item = &'static EventDescriptor> {
            static BODIES: std::sync::LazyLock<Vec<EventDescriptor>> = std::sync::LazyLock::new(|| {
                vec![$($(EventDescriptor::native::<$body>($name),)+)*]
            });
            BODIES.iter()
        }
    };
}

bodies! {
    ContentBody { release: ReleaseId, generation: u64 } =>
        [KRAKEN = "kraken.release.published", ROLLBACK = "kraken.release.rolled_back"];
    MapBody { map: MapId, release: MapReleaseId } => [MAP = "map.release.published"];
    SanctionBody { reference: SanctionId, category: Category } => [SANCTION = "sanction.decided"];
    CaseBody { case: CaseId, reference: String, priority: Priority } =>
        [OPENED = "case.opened", ESCALATED = "case.escalated"];
    AppealBody { appeal: AppealId, case: CaseId, reference: String, outcome: Option<OutcomeCategory> } =>
        [FILED = "appeal.filed", DECIDED = "appeal.decided"];
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct Envelope {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    version: u32,
    pub(super) occurred_at: Timestamp,
    pub(super) environment: String,
    pub(super) payload: serde_json::Value,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Category {
    Warn,
    Kick,
    Mute,
    Ban,
    Confine,
    Revoke,
    Reduce,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Source {
    pub(super) pin: Option<EventPin>,
    pub(super) scope: String,
    pub(super) target: Option<OperationId>,
    pub(super) envelope: Envelope,
}

#[derive(Deserialize)]
struct Publication {
    network: NetworkId,
    release: ReleaseId,
}

#[derive(Serialize, Deserialize)]
struct MapPublished {
    scope: String,
    at: Timestamp,
    map: MapId,
    release: MapReleaseId,
}

#[derive(Serialize, Deserialize)]
struct SanctionDecided {
    network: NetworkId,
    at: Timestamp,
    event: OperationId,
    reference: SanctionId,
    category: Category,
}

#[derive(Serialize, Deserialize)]
struct TestSend {
    scope: String,
    at: Timestamp,
    event: OperationId,
    target: OperationId,
}

pub(crate) fn map_published(
    tx: &mut WriteTx,
    scope: &str,
    map: MapId,
    release: MapReleaseId,
) -> Result<(), ApiError> {
    tx.append(
        MAP,
        MapPublished {
            scope: scope.to_owned(),
            at: Timestamp::now(),
            map,
            release,
        },
    )?;
    Ok(())
}

pub(crate) fn sanction_decided(
    tx: &mut WriteTx,
    network: NetworkId,
    reference: SanctionId,
    change: Change<'_>,
    at: Timestamp,
) -> Result<(), ApiError> {
    // Never serialize the decision or the parameterized kind. Both can carry
    // sensitive input including address selectors and private channel names.
    let category = match change {
        Change::Issue(issue) => match &issue.kind {
            SanctionKind::Warn => Category::Warn,
            SanctionKind::Kick { .. } => Category::Kick,
            SanctionKind::Mute { .. } => Category::Mute,
            SanctionKind::Ban => Category::Ban,
            SanctionKind::Confine { .. } => Category::Confine,
        },
        Change::Revoke(_) => Category::Revoke,
        Change::Reduce(_) => Category::Reduce,
    };
    tx.append(
        SANCTION,
        SanctionDecided {
            network,
            at,
            event: OperationId::generate(),
            reference,
            category,
        },
    )?;
    Ok(())
}

pub(super) fn test(
    tx: &mut WriteTx,
    scope: &str,
    target: OperationId,
    at: Timestamp,
) -> Result<String, ApiError> {
    let event = OperationId::generate();
    tx.append(
        TEST,
        TestSend {
            scope: scope.to_owned(),
            at,
            event,
            target,
        },
    )?;
    Ok(event.to_string())
}

fn decode<T: DeserializeOwned>(event: &Event) -> Result<T, ApiError> {
    Ok(serde_json::from_value(event.payload.clone()).map_err(atoll_store::Error::from)?)
}

pub(super) fn project(store: &Store, event: &Event) -> Result<Option<Source>, ApiError> {
    if event.topic == DECLARED {
        let source: Source = decode(event)?;
        if source.pin.is_none() || source.target.is_some() || source.envelope.kind == TEST {
            return Err(super::internal());
        }
        return Ok(Some(source));
    }
    let mut target = None;
    let mut environment = "network".to_owned();
    let (scope, id, occurred_at, kind, payload) = match event.topic.as_str() {
        KRAKEN => {
            // Both reviewed restores and automatic canary recovery use the
            // original publication topic. The audit survives manifest GC.
            let Publication { network, release } = decode(event)?;
            let audit = Kraken::new(store.clone(), network).release_audit(release)?;
            environment = audit.environment;
            let kind = match audit.kind {
                ReleaseKind::Rollback(_) => ROLLBACK,
                ReleaseKind::Changes | ReleaseKind::Promotion(_) => KRAKEN,
            };
            (
                format!("network:{network}"),
                release.to_string(),
                audit.at,
                kind,
                crate::encode(ContentBody {
                    release,
                    generation: audit.generation,
                })?,
            )
        }
        MAP => {
            let MapPublished {
                scope,
                at,
                map,
                release,
            } = decode(event)?;
            (
                scope,
                release.to_string(),
                at,
                MAP,
                crate::encode(MapBody { map, release })?,
            )
        }
        SANCTION => {
            let SanctionDecided {
                network,
                at,
                event,
                reference,
                category,
            } = decode(event)?;
            (
                format!("network:{network}"),
                event.to_string(),
                at,
                SANCTION,
                crate::encode(SanctionBody {
                    reference,
                    category,
                })?,
            )
        }
        notify::CASE_TOPIC => {
            let fact: CaseFact = decode(event)?;
            let kind = match fact.change {
                CaseChange::Opened => OPENED,
                CaseChange::Escalated => ESCALATED,
            };
            (
                format!("network:{}", fact.network),
                format!("{}.{}", fact.case, event.seq),
                fact.at,
                kind,
                crate::encode(CaseBody {
                    case: fact.case,
                    reference: audit_reference(fact.case),
                    priority: fact.priority,
                })?,
            )
        }
        notify::APPEAL_TOPIC => {
            let fact: AppealFact = decode(event)?;
            let kind = if fact.outcome.is_some() {
                DECIDED
            } else {
                FILED
            };
            (
                format!("network:{}", fact.network),
                format!("{}.{}", fact.appeal, event.seq),
                fact.at,
                kind,
                crate::encode(AppealBody {
                    appeal: fact.appeal,
                    case: fact.case,
                    reference: atoll_moderation::appeals::audit_reference(fact.appeal),
                    outcome: fact.outcome,
                })?,
            )
        }
        TEST => {
            let request: TestSend = decode(event)?;
            target = Some(request.target);
            (
                request.scope,
                request.event.to_string(),
                request.at,
                TEST,
                serde_json::json!({}),
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(Source {
        pin: None,
        scope,
        target,
        envelope: Envelope {
            id,
            kind: kind.into(),
            version: 1,
            occurred_at,
            environment,
            payload,
        },
    }))
}

#[cfg(test)]
mod tests;
