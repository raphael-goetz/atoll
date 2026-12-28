//! Staff-facing sanction contracts. Only the enforcement projection in
//! [crate::moderation] is replicated to trusted edges.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AccountId, CaseId, Timestamp,
    moderation::{
        AddressRange, CheckContext, Explanation, Restriction, SanctionId, SanctionKind,
        SanctionScope,
    },
    players::PlayerRef,
};

/// The terms of a sanction in the authenticated network, with both times
/// fixed. `sanction.issue` also takes a length. It fixes the times at the
/// confirmation then, so the end moves with a delayed confirmation.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    /// Opaque, network-local reference.
    pub subject: PlayerRef,
    /// Last observed subject revision, initially zero.
    pub expected_revision: u64,
    /// Owning moderation case.
    pub case_id: CaseId,
    /// Staff rationale, never sent to players or the outbox.
    pub reason: String,
    /// Optional additional address or network prefix selector.
    pub address: Option<AddressRange>,
    /// Action and any session, channel or destination parameters.
    pub kind: SanctionKind,
    /// Where this action applies.
    pub scope: SanctionScope,
    /// Reviewed, localized snapshot.
    pub explanation: Explanation,
    /// Inclusive start.
    pub starts_at: Timestamp,
    /// Exclusive end. Omit for a one-shot or permanent action.
    pub expires_at: Option<Timestamp>,
}

/// Withdraw one decision without removing its record.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    /// Opaque player reference.
    pub subject: PlayerRef,
    /// Decision being withdrawn.
    pub id: SanctionId,
    /// Last observed subject revision.
    pub expected_revision: u64,
    /// Staff rationale for withdrawal.
    pub reason: String,
}

/// Shorten one restriction without changing its original terms.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reduce {
    /// Opaque player reference.
    pub subject: PlayerRef,
    /// Decision being shortened.
    pub id: SanctionId,
    /// Last observed subject revision.
    pub expected_revision: u64,
    /// New exclusive end, earlier than the current end if one exists.
    pub expires_at: Timestamp,
    /// Staff rationale for the reduction.
    pub reason: String,
}

/// The authority assigns the identities and time from the confirmed transaction.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    /// Staff principal, or the account that delegated the proposal.
    pub requested_by: AccountId,
    /// Staff member who personally confirmed this change.
    pub confirmed_by: AccountId,
    /// Transaction time.
    pub decided_at: Timestamp,
    /// Revision of the network's authority limits at that time.
    pub policy_revision: u64,
    /// Subject revision resulting from this decision.
    pub revision: u64,
    /// Staff rationale.
    pub reason: String,
}

/// A review never overwrites the original sanction or an earlier review.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Adjustment {
    /// Who reviewed the change and why.
    pub decision: Decision,
    /// A strictly shorter expiry, or null for a full revocation.
    pub expires_at: Option<Timestamp>,
    /// The person who confirmed this change had also made the original
    /// decision. Absent when somebody else confirmed it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_decision: bool,
}

/// Staff history of one sanction, including immutable terms at issue.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Sanction {
    /// Owning case.
    pub case_id: CaseId,
    /// Original terms, including the subject and player-facing copy.
    pub original: Restriction,
    /// The confirming staff member is the accountable issuer.
    pub issuance: Decision,
    /// Subsequent decisions in increasing subject revision order.
    pub adjustments: Vec<Adjustment>,
}

/// Small, non-sensitive receipt suitable for idempotent retry.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Receipt {
    /// Changed sanction.
    pub id: SanctionId,
    /// Subject revision after the operation.
    pub revision: u64,
}

/// Read a player's decisions in issue order.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Target in this network.
    pub subject: PlayerRef,
    /// Continue after the position returned by the preceding page.
    #[serde(default)]
    pub after: u64,
}

/// Search a bounded window of the network's issue index. Filters intersect.
#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// Filter by case.
    pub case_id: Option<CaseId>,
    /// Filter by original confirming staff member.
    pub issuer: Option<AccountId>,
    /// Match an exact scope.
    pub scope: Option<SanctionScope>,
    /// Include only decisions effective at this instant.
    pub active_at: Option<Timestamp>,
    /// Continue after the position returned by the preceding page.
    #[serde(default)]
    pub after: u64,
}

/// A bounded page. Continue even after an empty filtered page if a position remains.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SanctionPage {
    /// Decisions in issue order.
    pub items: Vec<Sanction>,
    /// Present for a single player's history, including an empty one.
    pub subject_revision: Option<u64>,
    /// Pass as `after` to scan the next window.
    pub next_after: Option<u64>,
    /// What the reader may decide themselves. Absent when they decide nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<OwnLimits>,
}

/// How far one account may go with decisions for the whole network, so that a
/// client offers nothing that the server refuses. Every decision is checked
/// again when it is made.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OwnLimits {
    /// The account that these limits belong to.
    pub account: AccountId,
    /// Actions it may take: `warn`, `kick`, `mute`, `ban`, `confine`.
    pub actions: Vec<String>,
    /// Longest restriction with an end, in seconds.
    pub max_duration_seconds: u64,
    /// Whether it may decide restrictions without an end.
    pub permanent: bool,
    /// Whether it may take back its own decisions, as an owner may.
    pub own_decisions: bool,
}

/// Inspect the original terms, every amendment and the current projection.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Explain {
    /// Sanction in the caller's network.
    pub id: SanctionId,
}

/// Reconstruction of a single sanction's current state.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct Details {
    /// Original decision and complete adjustment history.
    pub sanction: Sanction,
    /// Most recent terms, absent after revocation.
    pub current: Option<Restriction>,
    /// Latest subject revision for optimistic concurrency.
    pub subject_revision: u64,
}

/// Simulate final enforcement using the current projection without consuming kicks.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewPolicy {
    /// Final resolved action, session and destination.
    pub context: CheckContext,
    /// Evaluation instant. Defaults to now.
    pub at: Option<Timestamp>,
}
