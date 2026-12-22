//! Project committed facts into a closed set of recipient-safe fields. Routing
//! metadata stays in the outbox and never enters the signed JSON envelope.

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

const KRAKEN: &str = "kraken.release.published";
const MAP: &str = "map.release.published";
const SANCTION: &str = "sanction.decided";
const TEST: &str = "webhook.test";

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
pub(super) enum EventType {
    #[serde(rename = "kraken.release.published")]
    KrakenPublished,
    #[serde(rename = "kraken.release.rolled_back")]
    KrakenRolledBack,
    #[serde(rename = "map.release.published")]
    MapPublished,
    #[serde(rename = "sanction.decided")]
    SanctionDecided,
    #[serde(rename = "case.opened")]
    CaseOpened,
    #[serde(rename = "case.escalated")]
    CaseEscalated,
    #[serde(rename = "appeal.filed")]
    AppealFiled,
    #[serde(rename = "appeal.decided")]
    AppealDecided,
    #[serde(rename = "webhook.test")]
    Test,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(super) struct Envelope {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: EventType,
    version: u8,
    pub(super) occurred_at: Timestamp,
    pub(super) environment: String,
    pub(super) payload: Payload,
}

/// Recipient-safe fields only. Moderation payloads carry an opaque digest
/// reference, the record ID a Studio link needs and closed categories.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Payload {
    Kraken {
        release: ReleaseId,
        generation: u64,
    },
    Map {
        map: MapId,
        release: MapReleaseId,
    },
    Sanction {
        reference: SanctionId,
        category: Category,
    },
    Case {
        case: CaseId,
        reference: String,
        priority: Priority,
    },
    Appeal {
        appeal: AppealId,
        case: CaseId,
        reference: String,
        outcome: Option<OutcomeCategory>,
    },
    Test {},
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

pub(super) struct Source {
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
                ReleaseKind::Rollback(_) => EventType::KrakenRolledBack,
                ReleaseKind::Changes | ReleaseKind::Promotion(_) => EventType::KrakenPublished,
            };
            (
                format!("network:{network}"),
                release.to_string(),
                audit.at,
                kind,
                Payload::Kraken {
                    release,
                    generation: audit.generation,
                },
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
                EventType::MapPublished,
                Payload::Map { map, release },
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
                EventType::SanctionDecided,
                Payload::Sanction {
                    reference,
                    category,
                },
            )
        }
        notify::CASE_TOPIC => {
            let fact: CaseFact = decode(event)?;
            let kind = match fact.change {
                CaseChange::Opened => EventType::CaseOpened,
                CaseChange::Escalated => EventType::CaseEscalated,
            };
            (
                format!("network:{}", fact.network),
                format!("{}.{}", fact.case, event.seq),
                fact.at,
                kind,
                Payload::Case {
                    case: fact.case,
                    reference: audit_reference(fact.case),
                    priority: fact.priority,
                },
            )
        }
        notify::APPEAL_TOPIC => {
            let fact: AppealFact = decode(event)?;
            let kind = if fact.outcome.is_some() {
                EventType::AppealDecided
            } else {
                EventType::AppealFiled
            };
            (
                format!("network:{}", fact.network),
                format!("{}.{}", fact.appeal, event.seq),
                fact.at,
                kind,
                Payload::Appeal {
                    appeal: fact.appeal,
                    case: fact.case,
                    reference: atoll_moderation::appeals::audit_reference(fact.appeal),
                    outcome: fact.outcome,
                },
            )
        }
        TEST => {
            let request: TestSend = decode(event)?;
            target = Some(request.target);
            (
                request.scope,
                request.event.to_string(),
                request.at,
                EventType::Test,
                Payload::Test {},
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(Source {
        scope,
        target,
        envelope: Envelope {
            id,
            kind,
            version: 1,
            occurred_at,
            environment,
            payload,
        },
    }))
}

#[cfg(test)]
mod tests;
