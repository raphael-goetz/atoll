//! Moderation authority. Callers supply verified staff identities and live
//! capability checks. Operations use the same transaction for authorization,
//! [commit], audit, the outbox and the retry receipt. Propagate every error.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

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
use schemars::JsonSchema;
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

/// Rank of accounts that hold the live directory management grant. Explicit
/// directory entries always rank below it.
pub const MANAGER_RANK: u16 = 1000;
/// Rank of staff with a sanction grant but no directory entry.
pub const DEFAULT_RANK: u16 = 1;
/// Longest timed restriction of staff without a directory entry (30 days).
pub const DEFAULT_MAX_DURATION_SECS: u64 = 30 * 24 * 60 * 60;

/// Sanction kinds a directory entry can allow, without their parameters.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum KindName {
    /// A warning.
    Warn,
    /// A kick of one session.
    Kick,
    /// A ban in scope.
    Ban,
    /// A mute on named channels.
    Mute,
    /// A confinement to one destination.
    Confine,
}

impl KindName {
    /// The name of a sanction kind.
    pub fn of(kind: &SanctionKind) -> Self {
        match kind {
            SanctionKind::Warn => Self::Warn,
            SanctionKind::Kick { .. } => Self::Kick,
            SanctionKind::Ban => Self::Ban,
            SanctionKind::Mute { .. } => Self::Mute,
            SanctionKind::Confine { .. } => Self::Confine,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Kick => "kick",
            Self::Ban => "ban",
            Self::Mute => "mute",
            Self::Confine => "confine",
        }
    }
}

/// Most scopes one directory entry can name.
pub const MAX_SCOPES: usize = 64;

/// Additional limits on a staff role. These ceilings cannot grant a capability.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RoleLimits {
    /// Higher ranks can act on lower ranks. Ordinary players have rank zero.
    pub rank: u16,
    /// Maximum original length of a timed restriction.
    pub max_duration_secs: u64,
    /// Exact scopes, or network for all scopes. Empty protects a non-issuing role.
    pub scopes: Vec<SanctionScope>,
    /// Additional opt-in for decisions affecting other players by address.
    pub address_ranges: bool,
    /// Kinds this entry may issue. Absent allows every kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<BTreeSet<KindName>>,
}

impl RoleLimits {
    /// Network-wide authority over individual players, subject to live grants.
    pub fn network(rank: u16, max_duration_secs: u64) -> Self {
        Self {
            rank,
            max_duration_secs,
            scopes: vec![SanctionScope::Network],
            address_ranges: false,
            kinds: None,
        }
    }

    /// Limits of an account with a live sanction grant and no directory entry.
    pub fn role_default() -> Self {
        Self::network(DEFAULT_RANK, DEFAULT_MAX_DURATION_SECS)
    }

    /// Limits of an account with the live directory management grant. Address
    /// ranges stay off until the manager's own entry grants them.
    pub fn manager() -> Self {
        Self::network(MANAGER_RANK, u64::MAX)
    }

    fn allows_kind(&self, kind: KindName) -> bool {
        self.kinds
            .as_ref()
            .is_none_or(|kinds| kinds.contains(&kind))
    }

    fn covers_scope(&self, scope: &SanctionScope) -> bool {
        self.scopes.contains(&SanctionScope::Network) || self.scopes.contains(scope)
    }

    /// Whether these limits include every power of `other`, so an account
    /// with these limits may hand `other` to someone else.
    pub fn includes(&self, other: &Self) -> bool {
        other.max_duration_secs <= self.max_duration_secs
            && other.scopes.iter().all(|scope| self.covers_scope(scope))
            && (!other.address_ranges || self.address_ranges)
            && match &other.kinds {
                None => self.kinds.is_none(),
                Some(kinds) => kinds.iter().all(|kind| self.allows_kind(*kind)),
            }
    }
}

/// Who acts, and whether they hold the live directory management grant
/// (`moderation.staff`). Managers act with [`RoleLimits::manager`].
#[derive(Clone, Copy, Debug)]
pub struct Actor {
    /// Authenticated staff account.
    pub account: AccountId,
    /// Live `moderation.staff` grant in this network.
    pub manages: bool,
}

impl Actor {
    /// A staff member without the directory management grant.
    pub fn staff(account: AccountId) -> Self {
        Self {
            account,
            manages: false,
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

/// The directory of a network, empty when nobody configured one yet.
fn directory(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<Record<NetworkPolicy>, ApiError> {
    Ok(configuration(tx, network)?.unwrap_or(Record {
        value: NetworkPolicy::default(),
        version: 0,
    }))
}

/// Next step for a reviewer who is not independent.
pub const INDEPENDENT_ADVICE: &str =
    "Ask a staff member who took no part in the original decision.";

/// Refusal for a reviewer who took part in the original decision.
pub fn independent() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Independent reviewer required: you took part in the original decision. Another staff member with moderation.sanction in this network must plan and apply this change, or confirm your plan with plan.approve",
    )
    .with_guidance(INDEPENDENT_ADVICE)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Sanction outside staff authority")
}

fn outside(who: &str, why: String) -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        format!(
            "Sanction outside staff authority: {who} {why}. Ask a staff member whose moderation staff directory entry allows it, or ask a directory manager to change the entry with moderation.staff.set"
        ),
    )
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
    /// Effective limits: managers act with [`RoleLimits::manager`], other staff
    /// with their entry or [`RoleLimits::role_default`]. An entry never narrows
    /// a manager, but only an entry gives one authority over address ranges.
    pub fn limits(&self, actor: Actor) -> Cow<'_, RoleLimits> {
        if actor.manages {
            Cow::Owned(RoleLimits {
                address_ranges: self
                    .staff
                    .get(&actor.account)
                    .is_some_and(|entry| entry.address_ranges),
                ..RoleLimits::manager()
            })
        } else {
            self.staff
                .get(&actor.account)
                .map_or_else(|| Cow::Owned(RoleLimits::role_default()), Cow::Borrowed)
        }
    }

    fn rank(&self, account: &AccountId) -> Option<u16> {
        self.staff.get(account).map(|limits| limits.rank)
    }

    fn check(
        &self,
        actor: Actor,
        who: &str,
        terms: &Restriction,
        change: Change<'_>,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        let limits = self.limits(actor);
        if let Some(target) = self.bindings.get(&terms.subject)
            && (*target == actor.account
                || self.rank(target).is_none_or(|rank| rank >= limits.rank))
        {
            return Err(outside(
                who,
                "cannot act on a staff character of equal or higher rank".into(),
            ));
        }
        let kind = KindName::of(&terms.kind);
        if !limits.allows_kind(kind) {
            return Err(outside(who, format!("may not issue a {}", kind.label())));
        }
        if !limits.covers_scope(&terms.scope) {
            return Err(outside(who, "may not act in this scope".into()));
        }
        if terms.address.is_some() && !limits.address_ranges {
            return Err(outside(who, "may not act on address ranges".into()));
        }
        // A reduction from permanent to timed still needs a duration check.
        let expiry = match change {
            Change::Reduce(r) => Some(r.expires_at),
            _ => terms.expires_at,
        };
        if let Some(end) = expiry {
            // What a reduction decides about is the time that is left. A ban
            // may be older than any length this role could set.
            let start = match change {
                Change::Reduce(_) => now.max(terms.starts_at),
                _ => terms.starts_at,
            };
            let duration = end
                .duration_since(start)
                .ok_or_else(|| invalid("Invalid duration"))?;
            if duration > Duration::from_secs(limits.max_duration_secs) {
                return Err(outside(
                    who,
                    format!(
                        "may set restrictions of at most {} seconds",
                        limits.max_duration_secs
                    ),
                ));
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
    /// Opaque second target, bound to the review without exposing a name.
    pub ban_partner: Option<PlayerRef>,
    /// Policy version read in the same snapshot as the subject.
    pub policy_revision: u64,
    /// Current effective terms when amending an existing decision.
    pub before: Option<Restriction>,
    /// The requester and reviewer both need the permanent-action grant.
    pub permanent: bool,
    /// The original decision makers cannot review this reversal, unless
    /// [Assessment::takes_back] lets one of them.
    pub excluded_reviewers: Vec<AccountId>,
    /// An appeal against the decision is waiting for an independent reviewer.
    pub appealed: bool,
    terms: Restriction,
    original: Option<Sanction>,
}

/// A restriction that ends after this has no end for the player it hits, so it
/// needs the same grant from both parties as one that says so.
const LONGEST: Duration = Duration::from_secs(3653 * 24 * 60 * 60);

fn endless(expires_at: Option<Timestamp>, now: Timestamp) -> bool {
    expires_at.is_none_or(|end| end.duration_since(now).is_some_and(|left| left > LONGEST))
}

impl Assessment {
    /// Whether this change takes back a decision of `account` that nobody
    /// appealed. Only an account with [Managers::owner] may confirm it.
    pub fn takes_back(&self, account: AccountId) -> bool {
        !self.appealed && self.excluded_reviewers.contains(&account)
    }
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
    inspect_by(tx, network, Actor::staff(requester), change, now)
}

/// [inspect] for an actor whose live directory management grant is known.
pub fn inspect_by(
    tx: &impl ReadTransaction,
    network: NetworkId,
    requester: Actor,
    change: Change<'_>,
    now: Timestamp,
) -> Result<Assessment, ApiError> {
    let review = assess(tx, network, requester, change, now)?;
    if review.appealed && matches!(change, Change::Revoke(_)) {
        if review.excluded_reviewers.contains(&requester.account) {
            return Err(independent());
        }
        // Older versions could purge a shared case after its first verdict.
        // With no case to claim there is no way to decide the other appeal.
        // Keep the appeal flag so the issuer still cannot confirm the lift.
        if let Some(sanction) = &review.original
            && tx
                .get(crate::cases::CASES, &(network, sanction.case_id))?
                .is_none()
        {
            return Ok(review);
        }
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "To lift this sanction, decide the pending appeal",
        ));
    }
    Ok(review)
}

// Appeals also check authority to revoke, including for an uphold. Only the
// appeal writer can lift a contested sanction together with its verdict.
pub(crate) fn assess(
    tx: &impl ReadTransaction,
    network: NetworkId,
    requester: Actor,
    change: Change<'_>,
    now: Timestamp,
) -> Result<Assessment, ApiError> {
    let (subject, expected, reason) = change.fields();
    let policy = directory(tx, network)?;
    if reason.trim().is_empty() || reason.len() > 512 || reason.contains(char::is_control) {
        return Err(invalid("Supply a short staff reason"));
    }
    if expected != feed::revision(tx, network, subject)? {
        return Err(conflict());
    }
    let mut original = None;
    let mut before = None;
    let mut excluded_reviewers = vec![];
    let mut appealed = false;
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
            appealed = crate::appeals::undecided(tx, network, *id)?;
            original = Some(sanction);
            let mut visible = terms.clone();
            visible.address_exemptions.clear();
            before = Some(visible);
            terms
        }
    };
    policy.value.check(requester, "you", &terms, change, now)?;
    let ban_partner = if terms.kind == SanctionKind::Ban {
        feed::pairs::partner(tx, network, subject)?
    } else {
        None
    };
    if let Some(partner) = ban_partner {
        let mut linked = terms.clone();
        linked.subject = partner;
        policy.value.check(requester, "you", &linked, change, now)?;
    }
    let permanent = endless(terms.expires_at, now)
        && !matches!(terms.kind, SanctionKind::Warn | SanctionKind::Kick { .. });
    Ok(Assessment {
        ban_partner,
        policy_revision: policy.version,
        before,
        permanent,
        excluded_reviewers,
        appealed,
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
    commit_by(tx, network, confirmation, Managers::default(), change, now)
}

/// Which parties of a [Confirmation] hold the live directory management grant.
#[derive(Clone, Copy, Debug, Default)]
pub struct Managers {
    /// The requester holds `moderation.staff`.
    pub requester: bool,
    /// The reviewer holds `moderation.staff`.
    pub reviewer: bool,
    /// Both parties hold `moderation.staff` and `moderation.permanent`, which
    /// of the built-in roles only the owner has. One person who is both
    /// parties may then take back a decision of their own, except while an
    /// appeal against it waits.
    pub owner: bool,
}

/// [commit] with known directory management grants of both parties.
pub fn commit_by(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    managers: Managers,
    change: Change<'_>,
    now: Timestamp,
) -> Result<Receipt, ApiError> {
    commit_inner(tx, network, confirmation, managers, change, now, false)
}

pub(crate) fn commit_inner(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    confirmation: Confirmation,
    managers: Managers,
    change: Change<'_>,
    now: Timestamp,
    via_appeal: bool,
) -> Result<Receipt, ApiError> {
    let requester = Actor {
        account: confirmation.requester,
        manages: managers.requester,
    };
    let review = if via_appeal {
        assess(tx, network, requester, change, now)?
    } else {
        inspect_by(tx, network, requester, change, now)?
    };
    if review.permanent && !confirmation.permanent {
        return Err(denied());
    }
    let own_decision = review.excluded_reviewers.contains(&confirmation.reviewer);
    if own_decision
        && !(managers.owner
            && confirmation.requester == confirmation.reviewer
            && review.takes_back(confirmation.reviewer))
    {
        return Err(independent());
    }
    let reviewer = Actor {
        account: confirmation.reviewer,
        manages: managers.reviewer,
    };
    if let Some(partner) = review.ban_partner {
        let mut linked = review.terms.clone();
        linked.subject = partner;
        directory(tx, network)?.value.check(
            reviewer,
            "the confirming reviewer",
            &linked,
            change,
            now,
        )?;
    }
    directory(tx, network)?.value.check(
        reviewer,
        "the confirming reviewer",
        &review.terms,
        change,
        now,
    )?;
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
                own_decision,
            });
            tx.put(RECORDS, &(network, id), &sanction, None)?;
            atoll_store::insights::record(
                tx,
                network,
                (id, revision),
                now,
                atoll_store::insights::Fact::Reversal,
            )?;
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
        limits: None,
    })
}

/// What the staff directory lets `actor` decide for the whole network: the
/// actions, and the longest restriction with an end in seconds.
pub fn own_limits(
    tx: &impl ReadTransaction,
    network: NetworkId,
    actor: Actor,
) -> Result<(Vec<&'static str>, u64), ApiError> {
    let policy = directory(tx, network)?.value;
    let limits = policy.limits(actor);
    let kinds = [
        KindName::Warn,
        KindName::Kick,
        KindName::Mute,
        KindName::Ban,
        KindName::Confine,
    ];
    let actions = kinds
        .into_iter()
        .filter(|kind| limits.covers_scope(&SanctionScope::Network) && limits.allows_kind(*kind))
        .map(KindName::label)
        .collect();
    Ok((actions, limits.max_duration_secs))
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
    let terms = restrictions(tx, network, query.context.subject)?;
    Ok(policy::evaluate(
        &terms,
        &query.context,
        query.at.unwrap_or_else(Timestamp::now),
    ))
}

/// What [preview] evaluates for one player, address restrictions on other
/// players included. Read it once to check several destinations.
pub fn restrictions(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
) -> Result<Vec<Restriction>, ApiError> {
    feed::restrictions(tx, network, subject)
}

/// One explicit directory entry.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StaffEntry {
    /// Staff account.
    pub account: AccountId,
    /// Limits of this account in the network.
    pub limits: RoleLimits,
    /// Player characters bound to this account. Lower ranks cannot sanction them.
    pub characters: Vec<PlayerRef>,
}

/// The moderation staff directory of one network.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct StaffDirectory {
    /// Explicit entries, by account.
    pub entries: Vec<StaffEntry>,
    /// Limits of staff who hold `moderation.sanction` and have no entry.
    pub role_default: RoleLimits,
    /// Limits of accounts holding `moderation.staff`, which the directory cannot narrow.
    pub manager: RoleLimits,
    /// Directory revision. Every change invalidates pending sanction plans.
    pub revision: u64,
}

/// Read the directory with the implicit limits that apply without an entry.
pub fn staff(tx: &impl ReadTransaction, network: NetworkId) -> Result<StaffDirectory, ApiError> {
    let record = directory(tx, network)?;
    let policy = record.value;
    let entries = policy
        .staff
        .iter()
        .map(|(account, limits)| StaffEntry {
            account: *account,
            limits: limits.clone(),
            characters: policy
                .bindings
                .iter()
                .filter(|(_, bound)| *bound == account)
                .map(|(player, _)| *player)
                .collect(),
        })
        .collect();
    Ok(StaffDirectory {
        entries,
        role_default: RoleLimits::role_default(),
        manager: RoleLimits::manager(),
        revision: record.version,
    })
}

fn refused(why: &str) -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        format!("Staff directory change refused: {why}"),
    )
}

/// Check a directory change by `actor` on the entry of `account`. Only
/// managers change entries, never their own, and never beyond their limits.
fn manage(policy: &NetworkPolicy, actor: Actor, account: AccountId) -> Result<(), ApiError> {
    if !actor.manages {
        return Err(refused(
            "managing the directory needs the moderation.staff grant in this network (the built-in admin and owner roles carry it)",
        ));
    }
    if actor.account == account {
        return Err(refused(
            "nobody changes their own entry. Ask another directory manager",
        ));
    }
    let own = policy.limits(actor);
    if policy.rank(&account).is_some_and(|rank| rank >= own.rank) {
        return Err(refused(
            "the existing entry ranks as high as yours. Ask a higher-ranked manager",
        ));
    }
    Ok(())
}

/// Create or replace the entry of `account`. The new limits must stay below
/// the actor's rank and inside the actor's own limits. Returns the revision.
pub fn set_staff(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    actor: Actor,
    account: AccountId,
    limits: RoleLimits,
    expected: Option<u64>,
) -> Result<u64, ApiError> {
    let record = directory(tx, network)?;
    if expected.is_some_and(|expected| expected != record.version) {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The staff directory changed. Read it again with moderation.staff.list and retry",
        ));
    }
    let mut policy = record.value;
    manage(&policy, actor, account)?;
    let own = policy.limits(actor).into_owned();
    if limits.rank == 0 || limits.rank >= own.rank {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "limits.rank must be between 1 and {}, below your own rank",
                own.rank.saturating_sub(1)
            ),
        ));
    }
    // Address ranges are an explicit opt-in for someone else. Managers may
    // grant them without holding them, or nobody could ever give the first.
    let grantable = RoleLimits {
        address_ranges: true,
        ..own
    };
    if !grantable.includes(&limits) {
        return Err(refused(
            "the entry would allow more than your own limits (kinds, scopes or duration)",
        ));
    }
    if limits.kinds.as_ref().is_some_and(BTreeSet::is_empty) || limits.scopes.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "limits.kinds and limits.scopes must not be empty. Use moderation.staff.remove to withdraw an entry",
        ));
    }
    check_scopes(&limits.scopes)?;
    policy.staff.insert(account, limits);
    configure(tx, network, &policy, record.version)
}

/// Check the scope list of a directory entry: at most [MAX_SCOPES], each
/// once, channel names as sanctions accept them.
pub fn check_scopes(scopes: &[SanctionScope]) -> Result<(), ApiError> {
    if scopes.len() > MAX_SCOPES {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "limits.scopes: at most {MAX_SCOPES} scopes per entry. Use a group or network scope to cover more"
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    for scope in scopes {
        if let SanctionScope::Channel(name) = scope
            && !crate::policy::channel_valid(name)
        {
            return Err(invalid(
                "limits.scopes: a channel name has 1 to 64 characters, starts with a lowercase letter and continues with lowercase letters, digits or _ . - : /",
            ));
        }
        if !seen.insert(scope) {
            return Err(invalid("limits.scopes: name each scope only once"));
        }
    }
    Ok(())
}

/// Remove the entry of `account`, and its character bindings. The account
/// keeps the default limits while it holds a sanction grant.
pub fn remove_staff(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    actor: Actor,
    account: AccountId,
) -> Result<u64, ApiError> {
    let record = directory(tx, network)?;
    let mut policy = record.value;
    manage(&policy, actor, account)?;
    if policy.staff.remove(&account).is_none() {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "account_id has no entry in this network's staff directory. List entries with moderation.staff.list",
        ));
    }
    policy.bindings.retain(|_, bound| *bound != account);
    configure(tx, network, &policy, record.version)
}
