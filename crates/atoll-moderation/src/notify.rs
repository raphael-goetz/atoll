//! Outbox facts for optional notifications such as Discord.
//!
//! Every path that opens or escalates a case, files an appeal or decides one
//! appends one fact in the same transaction, whether the request came from
//! Studio, the API or the game. The facts carry only identifiers, category,
//! priority and outcome. Names, statements, reasons, notes and evidence never
//! enter the outbox. Delivery and redaction live in the webhook worker of
//! `atoll-ops`.

use atoll_store::WriteTransaction;
use atoll_types::{AppealId, CaseId, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    appeals::Outcome,
    cases::{Case, Priority},
};

/// Outbox topic of [CaseFact].
pub const CASE_TOPIC: &str = "moderation.case.notified";
/// Outbox topic of [AppealFact].
pub const APPEAL_TOPIC: &str = "moderation.appeal.notified";

/// Why a case fact was recorded.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseChange {
    /// The first report opened the case.
    Opened,
    /// Independent reports raised the priority.
    Escalated,
}

/// A case opened or escalated.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CaseFact {
    /// Network of the case.
    pub network: NetworkId,
    /// The case.
    pub case: CaseId,
    /// What happened.
    pub change: CaseChange,
    /// Priority after the change.
    pub priority: Priority,
    /// Commit time.
    pub at: Timestamp,
}

/// An appeal filed or decided.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AppealFact {
    /// Network of the appeal.
    pub network: NetworkId,
    /// The appeal.
    pub appeal: AppealId,
    /// Case holding the appeal.
    pub case: CaseId,
    /// Absent when filed, the decision otherwise.
    pub outcome: Option<OutcomeCategory>,
    /// Commit time.
    pub at: Timestamp,
}

/// Outcome without the new end date or the response text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeCategory {
    /// The sanction stays.
    Upheld,
    /// The sanction ends earlier.
    Reduced,
    /// The sanction is withdrawn.
    Lifted,
}

impl From<&Outcome> for OutcomeCategory {
    fn from(outcome: &Outcome) -> Self {
        match outcome {
            Outcome::Uphold => Self::Upheld,
            Outcome::Reduce { .. } => Self::Reduced,
            Outcome::Lift => Self::Lifted,
        }
    }
}

pub(crate) fn case(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    case: &Case,
    change: CaseChange,
    at: Timestamp,
) -> atoll_store::Result<()> {
    tx.append(
        CASE_TOPIC,
        CaseFact {
            network,
            case: case.id,
            change,
            priority: case.priority,
            at,
        },
    )?;
    Ok(())
}

pub(crate) fn appeal(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    appeal: AppealId,
    case: CaseId,
    outcome: Option<&Outcome>,
    at: Timestamp,
) -> atoll_store::Result<()> {
    tx.append(
        APPEAL_TOPIC,
        AppealFact {
            network,
            appeal,
            case,
            outcome: outcome.map(OutcomeCategory::from),
            at,
        },
    )?;
    Ok(())
}
