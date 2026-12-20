//! Moderation authority. Callers supply verified staff identities and live
//! capability checks. Operations use the same transaction for authorization,
//! [commit], audit, the outbox and the retry receipt. Propagate every error.

use std::{collections::BTreeMap, time::Duration};

use atoll_store::{ReadTransaction, Record, Table, WriteTransaction};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, Timestamp,
    moderation::{PolicyDecision, Restriction, SanctionId, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::{
        Adjustment, Decision, Details, Explain, Issue, List, PreviewPolicy, Receipt, Reduce,
        Revoke, Sanction, SanctionPage, Search,
    },
};
use serde::{Deserialize, Serialize};

use crate::{feed, policy};

pub mod privacy;

const POLICY: Table<NetworkId, NetworkPolicy> = Table::new("moderation.policy", 1);
const RECORDS: Table<(NetworkId, SanctionId), Sanction> = Table::new("moderation.sanctions", 1);
// One append-only issue index per network and per subject. Positions do not
// shift under concurrent decisions. Reductions and reversals never re-index.
type Index = (NetworkId, Option<PlayerRef>);
const COUNT: Table<Index, u64> = Table::new("moderation.count", 1);
// Some(id) has the original JSON representation. A deliberate null preserves
// the cursor position of a purged decision without hiding a missing row.
const INDEX: Table<(Index, u64), Option<SanctionId>> = Table::new("moderation.index", 1);

/// Additional limits on a staff role. These ceilings cannot grant a capability.
#[derive(Clone, Serialize, Deserialize)]
pub struct RoleLimits {
    /// Higher ranks can act on lower ranks. Ordinary players have rank zero.
    pub rank: u16,
    /// Maximum original length of a timed restriction.
    pub max_duration_secs: u64,
    /// Exact scopes, or network for all scopes. Empty protects a non-issuing role.
    pub scopes: Vec<SanctionScope>,
    /// Additional opt-in for decisions affecting other players by address.
    pub address_ranges: bool,
}

impl RoleLimits {
    /// Network-wide authority over individual players, subject to live grants.
    pub fn network(rank: u16, max_duration_secs: u64) -> Self {
        Self {
            rank,
            max_duration_secs,
            scopes: vec![SanctionScope::Network],
            address_ranges: false,
        }
    }
}

/// Trusted directory for a network. Bind *all* staff characters, including
/// those without sanction duties. Never derive rank from a game name or tag.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct NetworkPolicy {
    /// Moderation limits assigned to each authenticated staff account.
    pub staff: BTreeMap<AccountId, RoleLimits>,
    /// Verified player-to-staff account bindings.
    pub bindings: BTreeMap<PlayerRef, AccountId>,
}

/// Read the trusted host configuration and its revision for the next update.
pub fn configuration(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Option<Record<NetworkPolicy>>, ApiError> {
    Ok(tx.get(POLICY, &network)?)
}

/// Install trusted host configuration using the previous policy revision
/// (zero on bootstrap). Any edit invalidates all pending sanction plans.
pub fn configure(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    policy: &NetworkPolicy,
    expected: u64,
) -> Result<u64, ApiError> {
    if policy.staff.values().any(|limits| limits.rank == 0)
        || policy
            .bindings
            .values()
            .any(|account| !policy.staff.contains_key(account))
    {
        return Err(invalid("Invalid moderation rank or staff binding"));
    }
    Ok(tx.put(POLICY, &network, policy, Some(expected))?)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Sanction outside staff authority")
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown sanction")
}

fn conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "Sanction or subject revision changed")
}

fn next(value: u64) -> Result<u64, ApiError> {
    value
        .checked_add(1)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Revision exhausted"))
}

impl NetworkPolicy {
    fn check(
        &self,
        actor: AccountId,
        terms: &Restriction,
        change: Change<'_>,
    ) -> Result<(), ApiError> {
        let limits = self.staff.get(&actor).ok_or_else(denied)?;
        if let Some(target) = self.bindings.get(&terms.subject)
            && (*target == actor
                || self
                    .staff
                    .get(target)
                    .is_none_or(|role| role.rank >= limits.rank))
        {
            return Err(denied());
        }
        if !(limits.scopes.contains(&SanctionScope::Network)
            || limits.scopes.contains(&terms.scope))
            || (terms.address.is_some() && !limits.address_ranges)
        {
            return Err(denied());
        }
        // A reduction from permanent to timed still needs a duration check.
        let expiry = terms.expires_at.or(match change {
            Change::Reduce(r) => Some(r.expires_at),
            _ => None,
        });
        if let Some(end) = expiry {
            let duration = end
                .duration_since(terms.starts_at)
                .ok_or_else(|| invalid("Invalid duration"))?;
            if duration > Duration::from_secs(limits.max_duration_secs) {
                return Err(denied());
            }
        }
        Ok(())
    }
}

/// Typed change under review, borrowed from an operation input.
#[derive(Clone, Copy)]
pub enum Change<'a> {
    /// Create a new sanction.
    Issue(&'a Issue),
    /// Withdraw one existing sanction.
    Revoke(&'a Revoke),
    /// Set a strictly earlier end.
    Reduce(&'a Reduce),
}

impl<'a> Change<'a> {
    fn fields(self) -> (PlayerRef, u64, &'a str) {
        match self {
            Self::Issue(i) => (i.subject, i.expected_revision, &i.reason),
            Self::Revoke(r) => (r.subject, r.expected_revision, &r.reason),
            Self::Reduce(r) => (r.subject, r.expected_revision, &r.reason),
        }
    }

    /// The reference whose revision this action advances.
    pub fn subject(self) -> PlayerRef {
        self.fields().0
    }
}

/// Facts bound to the review. No caller-supplied rank, policy version, issuer
/// or approval identity is authoritative.
pub struct Assessment {
    /// Policy version read in the same snapshot as the subject.
    pub policy_revision: u64,
    /// Current effective terms when amending an existing decision.
    pub before: Option<Restriction>,
    /// The requester and reviewer both need the permanent-action grant.
    pub permanent: bool,
    /// The original decision makers cannot review this reversal.
    pub excluded_reviewers: Vec<AccountId>,
    terms: Restriction,
    original: Option<Sanction>,
}

fn current(sanction: &Sanction) -> Option<Restriction> {
    let mut terms = sanction.original.clone();
    if let Some(last) = sanction.adjustments.last() {
        terms.expires_at = Some(last.expires_at?);
    }
    Some(terms)
}

fn record(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: SanctionId,
) -> Result<Sanction, ApiError> {
    Ok(tx.get(RECORDS, &(network, id))?.ok_or_else(missing)?.value)
}

/// Resolve the plan against the authoritative network and subject. A proposed
/// issue gets a fresh internal ID, never included in the deterministic preview.
pub fn inspect(
    tx: &impl ReadTransaction,
    network: NetworkId,
    requester: AccountId,
    change: Change<'_>,
    now: Timestamp,
) -> Result<Assessment, ApiError> {
    let (subject, expected, reason) = change.fields();
    let policy = configuration(tx, network)?.ok_or_else(denied)?;
    if reason.trim().is_empty() || reason.len() > 512 || reason.contains(char::is_control) {
        return Err(invalid("Supply a short staff reason"));
    }
    if expected != feed::revision(tx, network, subject)? {
        return Err(conflict());
    }
    let mut original = None;
    let mut before = None;
    let mut excluded_reviewers = vec![];
    let terms = match change {
        Change::Issue(i) => {
            let terms = Restriction {
                id: SanctionId::generate(),
                subject,
                address: i.address,
                scope: i.scope.clone(),
                // A shared address must never bypass the staff hierarchy.
                address_exemptions: if i.address.is_some() {
                    policy.value.bindings.keys().copied().collect()
                } else {
                    Default::default()
                },
                kind: i.kind.clone(),
                starts_at: i.starts_at,
                expires_at: i.expires_at,
                explanation: i.explanation.clone(),
            };
            policy::validate(&terms)?;
            if terms.expires_at.is_some_and(|end| end <= now) {
                return Err(invalid("Sanction has already expired"));
            }
            terms
        }
        Change::Revoke(Revoke { id, .. }) | Change::Reduce(Reduce { id, .. }) => {
            let sanction = record(tx, network, *id)?;
            if sanction.original.subject != subject {
                return Err(missing());
            }
            let terms = current(&sanction).ok_or_else(conflict)?;
            if let Change::Reduce(r) = change
                && (matches!(terms.kind, SanctionKind::Warn | SanctionKind::Kick { .. })
                    || r.expires_at <= now.max(terms.starts_at)
                    || terms.expires_at.is_some_and(|end| r.expires_at >= end))
            {
                return Err(invalid(
                    "A reduction must shorten a restriction to a future expiry",
                ));
            }
            excluded_reviewers.push(sanction.issuance.requested_by);
            excluded_reviewers.push(sanction.issuance.confirmed_by);
            excluded_reviewers.dedup();
            original = Some(sanction);
            let mut visible = terms.clone();
            visible.address_exemptions.clear();
            before = Some(visible);
            terms
        }
    };
    policy.value.check(requester, &terms, change)?;
    let permanent = terms.expires_at.is_none()
        && !matches!(terms.kind, SanctionKind::Warn | SanctionKind::Kick { .. });
    Ok(Assessment {
        policy_revision: policy.version,
        before,
        permanent,
        excluded_reviewers,
        terms,
        original,
    })
}

/// Trusted identities verified by the operation registry inside this transaction.
pub struct Confirmation {
    /// Account behind the staff or delegated request.
    pub requester: AccountId,
    /// Staff account confirming this exact plan.
    pub reviewer: AccountId,
    /// Whether both parties passed the live permanent-action capability check.
    pub permanent: bool,
}

/// Stage the decision and replacement projection under a verified human
/// confirmation. The caller must stage the audit and receipt before committing.
pub fn commit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    change: Change<'_>,
    now: Timestamp,
) -> Result<Receipt, ApiError> {
    let review = inspect(tx, network, confirmation.requester, change, now)?;
    if (review.permanent && !confirmation.permanent)
        || review.excluded_reviewers.contains(&confirmation.reviewer)
    {
        return Err(denied());
    }
    let policy = configuration(tx, network)?.ok_or_else(denied)?.value;
    policy.check(confirmation.reviewer, &review.terms, change)?;
    let (subject, expected, reason) = change.fields();
    let revision = next(expected)?;
    let decision = Decision {
        requested_by: confirmation.requester,
        confirmed_by: confirmation.reviewer,
        decided_at: now,
        policy_revision: review.policy_revision,
        revision,
        reason: reason.into(),
    };
    let id = review.terms.id;
    let mut projection = feed::for_subject(tx, network, subject)?;
    // Keep expired terms in the case record, without copying them into each
    // subsequent journal entry for a repeat subject.
    projection.retain(|term| term.expires_at.is_none_or(|end| end > now));
    match change {
        Change::Issue(i) => {
            let sanction = Sanction {
                case_id: i.case_id,
                original: review.terms.clone(),
                issuance: decision,
                adjustments: vec![],
            };
            tx.put(RECORDS, &(network, id), &sanction, Some(0))?;
            for key in [(network, None), (network, Some(subject))] {
                let position = next(count(tx, key)?)?;
                tx.put(INDEX, &(key, position), &Some(id), Some(0))?;
                tx.put(COUNT, &key, &position, None)?;
            }
            projection.push(review.terms);
        }
        Change::Reduce(_) | Change::Revoke(_) => {
            let mut sanction = review.original.ok_or_else(conflict)?;
            let expires_at = match change {
                Change::Reduce(r) => Some(r.expires_at),
                _ => None,
            };
            sanction.adjustments.push(Adjustment {
                decision,
                expires_at,
            });
            tx.put(RECORDS, &(network, id), &sanction, None)?;
            projection.retain(|term| term.id != id);
            if let Some(terms) = current(&sanction) {
                projection.push(terms);
            }
        }
    }
    feed::publish(tx, network, subject, revision, projection)?;
    Ok(Receipt { id, revision })
}

fn count(tx: &impl ReadTransaction, key: Index) -> Result<u64, ApiError> {
    Ok(tx.get(COUNT, &key)?.map_or(0, |row| row.value))
}

fn page(
    tx: &impl ReadTransaction,
    key: Index,
    after: u64,
    matches: impl Fn(&Sanction) -> bool,
) -> Result<SanctionPage, ApiError> {
    let total = count(tx, key)?;
    let stop = after.saturating_add(32).min(total);
    let mut items = vec![];
    for offset in after..stop {
        let Some(id) = tx
            .get(INDEX, &(key, offset + 1))?
            .ok_or_else(missing)?
            .value
        else {
            continue;
        };
        let mut sanction = record(tx, key.0, id)?;
        if matches(&sanction) {
            // Secondary-match exemptions are enforcement metadata. A case
            // history must not disclose the network's staff character roster.
            sanction.original.address_exemptions.clear();
            items.push(sanction);
        }
    }
    Ok(SanctionPage {
        items,
        next_after: (stop < total).then_some(stop),
        subject_revision: key
            .1
            .map(|player| feed::revision(tx, key.0, player))
            .transpose()?,
    })
}

/// List a single player's sanction history and revision.
pub fn list(
    tx: &impl ReadTransaction,
    network: NetworkId,
    query: List,
) -> Result<SanctionPage, ApiError> {
    page(tx, (network, Some(query.subject)), query.after, |_| true)
}

/// Inspect up to 32 indexed decisions in the authenticated network.
pub fn search(
    tx: &impl ReadTransaction,
    network: NetworkId,
    query: Search,
) -> Result<SanctionPage, ApiError> {
    page(tx, (network, None), query.after, |s| {
        query.case_id.is_none_or(|id| id == s.case_id)
            && query.issuer.is_none_or(|id| id == s.issuance.confirmed_by)
            && query
                .scope
                .as_ref()
                .is_none_or(|scope| scope == &s.original.scope)
            && query.active_at.is_none_or(|at| active_at(s, at))
    })
}

fn active_at(sanction: &Sanction, at: Timestamp) -> bool {
    if sanction.issuance.decided_at > at || sanction.original.starts_at > at {
        return false;
    }
    match sanction
        .adjustments
        .iter()
        .rev()
        .find(|a| a.decision.decided_at <= at)
    {
        Some(adjustment) => adjustment.expires_at.is_some_and(|end| at < end),
        None => sanction.original.expires_at.is_none_or(|end| at < end),
    }
}

/// Explain one sanction without losing its original terms.
pub fn explain(
    tx: &impl ReadTransaction,
    network: NetworkId,
    query: Explain,
) -> Result<Details, ApiError> {
    let mut sanction = record(tx, network, query.id)?;
    sanction.original.address_exemptions.clear();
    Ok(Details {
        current: current(&sanction),
        subject_revision: feed::revision(tx, network, sanction.original.subject)?,
        sanction,
    })
}

/// A side-effect-free check including range restrictions on other subjects.
pub fn preview(
    tx: &impl ReadTransaction,
    network: NetworkId,
    query: PreviewPolicy,
) -> Result<PolicyDecision, ApiError> {
    let terms = feed::restrictions(tx, network, query.context.subject)?;
    Ok(policy::evaluate(
        &terms,
        &query.context,
        query.at.unwrap_or_else(Timestamp::now),
    ))
}
