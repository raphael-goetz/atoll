//! Durable review of public plan effects. No action inputs, private observations,
//! credential verifiers or bearer values belong in this index.

mod batch;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, OperationId, PlayerId, Scope, Timestamp, TokenId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Plan, PlanId, Preview, Principal, PrincipalKind,
    ReadOperation, RegistrationError, Registry, Risk, WriteServices, mutation::digest,
};

pub(crate) use batch::check_order;

/// Trusted host service to check a recorded staff decision against the live
/// session, including revocation, rotation, scope and current role grants.
pub trait ReviewerAuthority: Send + Sync + 'static {
    /// Resolve a non-secret credential reference inside the commit transaction.
    fn verify(
        &self,
        tx: &WriteTx,
        reviewer: &str,
        credential: TokenId,
        generation: &str,
        scope: &str,
        capability: &str,
    ) -> Result<(), ApiError>;

    /// The grants this caller's own credential would hold with the exact
    /// `scope` selected. Used to find plans that wait in another scope; it
    /// never grants anything.
    fn reaches(&self, _principal: &Principal, _scope: &str) -> BTreeSet<String> {
        BTreeSet::new()
    }
}

const REVIEWS: Table<PlanId, Review> = Table::new("ops.reviews", 1);
const CONSENTS: Table<PlanId, Consent> = Table::new("ops.consents", 1);
const INDEX: Table<str, Vec<(PlanId, Timestamp)>> = Table::new("ops.review_expiry", 1);

#[derive(Serialize, Deserialize)]
struct Review {
    view: View,
    owner: String,
    subject: String,
    capability: String,
    private: bool,
    related_grants: Vec<String>,
    #[serde(default)]
    excluded_reviewers: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct View {
    #[serde(flatten)]
    plan: Plan,
    operation: String,
    scope: String,
    risk: Risk,
    requester: PrincipalKind,
    approval: Decision,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Decision {
    NotRequired,
    Pending,
    Confirmed,
    Stale,
}

#[derive(Serialize, Deserialize)]
struct Consent {
    reviewer: String,
    credential: TokenId,
    generation: String,
    scope: String,
    digest: String,
    expires_at: Timestamp,
    separate_review: bool,
}

fn owner(principal: &Principal) -> Result<String, ApiError> {
    owner_in(principal, &principal.scope)
}

fn owner_in(principal: &Principal, scope: &str) -> Result<String, ApiError> {
    digest((
        &principal.id,
        scope,
        principal.kind(),
        principal.credential(),
        principal.generation(),
        principal.policy_revision(),
    ))
}

fn denied(next_step: &str) -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Staff approval required").with_guidance(next_step)
}

const REVIEW_AGAIN: &str = "Create a new plan, review it and confirm that one.";
const STAFF_ONLY: &str = "Only a staff session can confirm a plan. Ask a staff member to review it in the same scope and confirm it with plan.approve.";

/// The refusal of a protected change that nobody has confirmed. The next step
/// depends on who asks: staff confirm their own plan, everyone else needs one.
fn unconfirmed(ctx: &Context, plan_id: PlanId) -> ApiError {
    let mut error = denied(if ctx.principal.kind() == PrincipalKind::Staff {
        "Review the plan, then confirm it. REST: repeat the apply with the header X-Atoll-Confirm-Plan set to the plan's digest. CLI: use --review, or --apply <plan_id> --approve-plan <digest>. Studio: open the operation, plan it and confirm the plan there."
    } else {
        "This credential cannot confirm a plan. Ask a staff member to review it and confirm it with plan.approve (CLI: atoll ops call plan.approve --review) in the same scope. Then apply the same plan again."
    });
    error.details["plan_id"] = json!(plan_id);
    error
}

/// The refusal when the reviewer's session or a grant of it is gone. The
/// caller's own credential is fine, so this is never a 401.
fn lapsed(plan_id: PlanId) -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::Forbidden,
        "The confirmation of this plan is no longer valid",
    )
    .with_guidance(
        "The reviewer signed out or lost a needed role. Ask a staff member to confirm the plan again with plan.approve and to stay signed in until it is applied. Your own credential is still valid.",
    );
    error.details["plan_id"] = json!(plan_id);
    error
}

/// The canonical scope key of a principal as the value callers select.
fn selectable(key: &str) -> Option<Scope> {
    match key.split_once(':')? {
        ("network", id) => id.parse().ok().map(Scope::Network),
        ("group", id) => id.parse().ok().map(Scope::Group),
        ("namespace", name) => Some(Scope::Namespace(name.into())),
        _ => None,
    }
}

/// Tell a caller who may read this plan that it waits in another scope.
/// Everyone else learns nothing about it.
fn elsewhere(ctx: &Context, review: &Review) -> Option<ApiError> {
    let principal = &ctx.principal;
    let scope = review.view.scope.as_str();
    if scope == principal.scope || review.view.plan.expires_at <= Timestamp::now() {
        return None;
    }
    let authority = ctx.service::<Arc<dyn ReviewerAuthority>>().ok()?;
    let grants = authority.reaches(principal, scope);
    let allows = |grant: &str| grants.contains(grant);
    if !allows(Get::CAPABILITY)
        || !review.readable(&allows)
        || !(review.owner == owner_in(principal, scope).ok()?
            || review.confirmable(principal, &allows))
    {
        return None;
    }
    let (select, header) = match selectable(scope) {
        Some(target) => {
            let value = serde_json::to_string(&target).ok()?;
            let name = match target {
                Scope::Network(id) => format!("the network {id}"),
                Scope::Group(id) => format!("the group {id}"),
                Scope::Namespace(name) => format!("the namespace {name}"),
            };
            (
                format!("Select {name}"),
                format!(
                    "Repeat the request with the header X-Atoll-Scope: {value} (CLI: --scope '{value}')."
                ),
            )
        }
        None => (
            "It covers the whole installation; select no scope".into(),
            "Repeat the request without X-Atoll-Scope (CLI: without --scope).".into(),
        ),
    };
    let mut error = ApiError::new(
        ErrorCode::NotFound,
        format!("This plan belongs to another scope. {select}"),
    )
    .with_guidance(header);
    error.details["scope"] = json!(selectable(scope));
    Some(error)
}

impl Review {
    fn readable(&self, allows: &impl Fn(&str) -> bool) -> bool {
        allows(&self.capability) && self.related_grants.iter().all(|grant| allows(grant))
    }

    /// Whether this staff member may confirm the proposal. Exclusions for
    /// involvement in an earlier decision are reported separately.
    fn confirmable(&self, principal: &Principal, allows: &impl Fn(&str) -> bool) -> bool {
        let approvals = &self.view.plan.impact.approvals;
        principal.kind() == PrincipalKind::Staff
            && allows(Approve::CAPABILITY)
            && !approvals.is_empty()
            && approvals.iter().all(|rule| match rule.as_str() {
                "Human confirmation" => true,
                "ops.production" => allows(rule),
                _ => false,
            })
            && (!self.private || self.subject == principal.id)
    }
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Plan unavailable")
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
    registry.register_read(List)?;
    registry.register_mutation(Approve)?;
    batch::register(registry)
}

fn purge(tx: &mut WriteTx, id: PlanId) -> Result<(), ApiError> {
    tx.delete(REVIEWS, &id, None)?;
    tx.delete(CONSENTS, &id, None)?;
    crate::mutation::expire(tx, id)?;
    batch::expire(tx, id)
}

/// Forget a plan that its owner will not apply, so it no longer counts against
/// the limit of pending plans. An applied or unknown plan changes nothing.
pub fn discard_plan(ctx: &Context, id: PlanId) -> Result<(), ApiError> {
    Ok(ctx.service::<WriteServices>()?.store.write(|tx| {
        let Some(review) = tx.get(REVIEWS, &id)?.map(|row| row.value) else {
            return Ok(());
        };
        if review.owner != owner(&ctx.principal)? {
            return Err(missing().into());
        }
        purge(tx, id)?;
        let subject = ctx.principal.id.as_str();
        if let Some(mut index) = tx.get(INDEX, subject)? {
            index.value.retain(|(plan, _)| *plan != id);
            tx.put(INDEX, subject, &index.value, Some(index.version))?;
        }
        Ok(())
    })?)
}

pub(crate) struct Expired {
    plans: std::collections::BTreeSet<PlanId>,
    actors: Vec<String>,
}

impl Expired {
    pub(crate) fn len(&self) -> usize {
        self.plans.len()
    }

    pub(crate) fn prune(self, tx: &mut WriteTx) -> Result<usize, ApiError> {
        let count = self.len();
        for actor in self.actors {
            let Some(mut index) = tx.get(INDEX, &actor)? else {
                continue;
            };
            index.value.retain(|(id, _)| !self.plans.contains(id));
            if index.value.is_empty() {
                tx.delete(INDEX, &actor, Some(index.version))?;
            } else {
                tx.put(INDEX, &actor, &index.value, Some(index.version))?;
            }
        }
        for id in self.plans {
            purge(tx, id)?;
        }
        Ok(count)
    }
}

pub(crate) fn expired(tx: &impl ReadTransaction, now: Timestamp) -> Result<Expired, ApiError> {
    let mut plans = crate::mutation::expired_plans(tx, now)?;
    let mut actors = Vec::new();
    // Applied plans may still have live consents needed by a queued job.
    tx.visit(CONSENTS, |id, proof| {
        if proof.value.expires_at <= now {
            plans.insert(id);
        }
        Ok(())
    })?;
    tx.visit(INDEX, |actor, row| {
        let mut affected = row.value.is_empty();
        for (id, when) in row.value {
            if when <= now {
                plans.insert(id);
                affected = true;
            }
        }
        if affected {
            actors.push(actor);
        }
        Ok(())
    })?;
    Ok(Expired { plans, actors })
}

impl Review {
    fn references(
        &self,
        ids: &crate::privacy::Identities,
        (network, player): (NetworkId, PlayerId),
    ) -> bool {
        let impact = &self.view.plan.impact;
        if ids.matches(&self.subject)
            || impact.resources.iter().any(|key| ids.matches(key))
            || ids.referenced(&impact.changes)
            || self.excluded_reviewers.iter().any(|id| ids.matches(id))
        {
            return true;
        }
        // Older screen plans from an installation operator omitted the
        // network. Withdraw an ambiguous match until those plans expire.
        let scope = impact.changes["network_id"]
            .as_str()
            .or_else(|| self.view.scope.strip_prefix("network:"));
        scope.is_none_or(|id| id.parse::<NetworkId>().ok() == Some(network))
            && [
                &impact.changes["player"],
                &impact.changes["action"]["play"]["viewers"],
                &impact.changes["action"]["stop"]["viewers"],
            ]
            .into_iter()
            .flat_map(|value| match value {
                Value::Array(viewers) => viewers.as_slice(),
                one => std::slice::from_ref(one),
            })
            .filter_map(|id| id.as_str()?.parse::<PlayerId>().ok())
            .any(|id| id == player)
    }
}

pub(crate) fn has_activity(
    tx: &impl ReadTransaction,
    ids: &crate::privacy::Identities,
    game: (NetworkId, PlayerId),
) -> Result<bool, ApiError> {
    let mut found = false;
    tx.visit(REVIEWS, |_, row| {
        found |= row.value.references(ids, game);
        Ok(())
    })?;
    tx.visit(CONSENTS, |_, proof| {
        found |= ids.matches(&proof.value.reviewer);
        Ok(())
    })?;
    Ok(found)
}

pub(crate) fn erase_derived(
    tx: &mut WriteTx,
    ids: &crate::privacy::Identities,
    game: (NetworkId, PlayerId),
) -> Result<(), ApiError> {
    for actor in ids.actors() {
        if let Some(index) = tx.get(INDEX, actor)? {
            for (id, _) in index.value {
                purge(tx, id)?;
            }
            tx.delete(INDEX, actor, Some(index.version))?;
        }
    }

    // Staff may still have pending plans about the erased account. An
    // erased reviewer can also have approved another person's proposal.
    let mut plans = Vec::new();
    tx.visit(REVIEWS, |id, row| {
        if row.value.references(ids, game) {
            plans.push((id, row.value.subject));
        }
        Ok(())
    })?;
    for (id, actor) in plans {
        purge(tx, id)?;
        if let Some(mut index) = tx.get(INDEX, &actor)? {
            index.value.retain(|(plan, _)| *plan != id);
            tx.put(INDEX, &actor, &index.value, Some(index.version))?;
        }
    }
    let mut approvals = Vec::new();
    tx.visit(CONSENTS, |id, row| {
        if ids.matches(&row.value.reviewer) {
            approvals.push(id);
        }
        Ok(())
    })?;
    for id in approvals {
        tx.delete(CONSENTS, &id, None)?;
    }
    Ok(())
}

pub(super) fn remember(
    ctx: &Context,
    tx: &mut WriteTx,
    plan: &Plan,
    rules: crate::ReviewRules,
    identity: crate::mutation::action::Identity<'_>,
) -> Result<(), ApiError> {
    let crate::ReviewRules {
        related_grants,
        excluded_reviewers,
        ..
    } = rules;
    for grant in &related_grants {
        ctx.principal.authorize_related(grant, Some(tx))?;
    }
    // Limit unconsumed summaries per subject. Purge expired entries lazily,
    // including proofs retained for publication by an asynchronous worker.
    let key = ctx.principal.id.as_str();
    let mut index = tx.get(INDEX, key)?.map(|r| r.value).unwrap_or_default();
    let now = Timestamp::now();
    for &(id, expires) in &index {
        if expires <= now {
            purge(tx, id)?;
        }
    }
    index.retain(|(_, expires)| *expires > now);
    if index.len() >= 256 {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "Too many pending plans",
        ));
    }
    index.push((plan.plan_id, plan.expires_at));
    tx.put(INDEX, key, &index, None)?;
    let review = Review {
        owner: owner(&ctx.principal)?,
        subject: ctx.principal.id.clone(),
        capability: identity.capability.into(),
        private: identity.private_review,
        related_grants,
        excluded_reviewers,
        view: View {
            operation: identity.name.into(),
            risk: identity.risk,
            scope: ctx.principal.scope.clone(),
            requester: ctx.principal.kind(),
            approval: if plan.impact.approvals.is_empty() {
                Decision::NotRequired
            } else {
                Decision::Pending
            },
            plan: plan.clone(),
        },
    };
    tx.put(REVIEWS, &plan.plan_id, &review, Some(0))?;
    Ok(())
}

pub(super) fn completed(tx: &mut WriteTx, id: PlanId, ctx: &Context) -> Result<(), ApiError> {
    let indexed = tx.delete(REVIEWS, &id, None)?;
    batch::advance(tx, id, ctx.request_id)?;
    // Completed reports from all nodes sharing an issuer must not consume
    // its pending-plan quota. Keep expiry tracking for proofs and batches.
    if indexed && tx.get(CONSENTS, &id)?.is_none() && !batch::tracked(tx, id)? {
        let subject = ctx.principal.id.as_str();
        if let Some(mut index) = tx.get(INDEX, subject)? {
            index.value.retain(|(plan, _)| *plan != id);
            tx.put(INDEX, subject, &index.value, Some(index.version))?;
        }
    }
    Ok(())
}

// Staff reviewers can fetch a proposal only for confirmation in the same scope.
// Private effects stay with the original subject, including their staff session.
fn load(
    ctx: &Context,
    state: &impl ReadTransaction,
    id: PlanId,
    reviewer_allowed: bool,
) -> Result<Review, ApiError> {
    let mut review = state.get(REVIEWS, &id)?.ok_or_else(missing)?.value;
    let principal = &ctx.principal;
    if review.view.scope != principal.scope {
        return Err(elsewhere(ctx, &review).unwrap_or_else(missing));
    }
    let allows = |grant: &str| principal.allows(grant);
    if review.view.plan.expires_at <= Timestamp::now() || !review.readable(&allows) {
        return Err(missing());
    }
    if review.owner != owner(principal)?
        && !(reviewer_allowed && review.confirmable(principal, &allows))
    {
        return Err(missing());
    }
    if state.get(CONSENTS, &id)?.is_some() {
        review.view.approval = Decision::Confirmed;
    }
    Ok(review)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanRef {
    plan_id: PlanId,
}

struct Get;

impl Operation for Get {
    type Input = PlanRef;
    type Output = View;
    const NAME: &'static str = "plan.get";
    const SUMMARY: &'static str = "Read a pending plan and its approval status";
    const DESCRIPTION: &'static str = "Return the exact public effects, target, risk, expiry and digest after rechecking the operation grant.";
    const CAPABILITY: &'static str = "plans.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: PlanRef) -> Result<View, ApiError> {
        let ctx = ctx.clone();
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            // A recorded confirmation can have gone stale since review. Resolve
            // both parties in one transaction before reporting it as current.
            store.write(|tx| {
                let review = load(&ctx, tx, input.plan_id, true)?;
                let mut view = review.view;
                ctx.principal.authorize(&review.capability, Some(tx))?;
                if matches!(view.approval, Decision::Confirmed) {
                    match verify_consent(
                        &ctx,
                        tx,
                        input.plan_id,
                        &view.plan.digest,
                        &review.capability,
                        &view.plan.impact,
                    ) {
                        Err(e)
                            if matches!(e.code, ErrorCode::Unauthorized | ErrorCode::Forbidden) =>
                        {
                            view.approval = Decision::Stale;
                        }
                        Err(e) => return Err(e.into()),
                        Ok(_) => {}
                    }
                }
                Ok(view)
            })
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Review worker stopped"))?
        .map_err(Into::into)
    }
}

/// Longest answer of `plan.list`.
const LISTED: usize = 100;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Waiting {}

/// The newest plans that wait for a confirmation.
#[derive(Serialize, JsonSchema)]
struct Listing {
    plans: Vec<Entry>,
    /// Older plans wait too. Confirm or wait for some of these, or select
    /// one scope, to see them.
    more: bool,
}

/// A protected plan that waits for a confirmation. Read the exact effects and
/// the digest with `plan.get` in the plan's scope before confirming it.
#[derive(Serialize, JsonSchema)]
struct Entry {
    plan_id: PlanId,
    /// Operation the plan would run.
    operation: String,
    /// Scope to select for reading, confirming and applying the plan. Null
    /// for the whole installation.
    scope: Option<Scope>,
    risk: Risk,
    /// Opaque account that asked for the change.
    requested_by: String,
    /// Kind of credential that created the plan.
    requester: PrincipalKind,
    /// `pending`, or `stale` if an earlier confirmation is no longer valid.
    approval: Decision,
    expires_at: Timestamp,
    /// Confirmations the plan still needs.
    approvals: Vec<String>,
    /// References of the affected resources.
    resources: Vec<String>,
    affected_players: Option<u64>,
}

struct List;

impl Operation for List {
    type Input = Waiting;
    type Output = Listing;
    const NAME: &'static str = "plan.list";
    const SUMMARY: &'static str = "List protected plans that wait for a confirmation";
    const DESCRIPTION: &'static str = "Staff see the plans they may confirm, newest first and at most 100; without a selected scope, those of every scope their role reaches. Other credentials see their own waiting plans. A plan whose confirmation is no longer valid waits again. Read one with plan.get, then confirm it with plan.approve.";
    const CAPABILITY: &'static str = Get::CAPABILITY;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Waiting) -> Result<Listing, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || waiting(&ctx))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Review worker stopped"))?
    }
}

/// The newest entries by plan ID, which starts with the creation time. Holds
/// a bounded number, however many are offered.
struct Newest<T> {
    entries: BTreeMap<PlanId, T>,
    more: bool,
}

impl<T> Newest<T> {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            more: false,
        }
    }

    fn push(&mut self, id: PlanId, entry: T) {
        self.entries.insert(id, entry);
        if self.entries.len() > LISTED {
            self.entries.pop_first();
            self.more = true;
        }
    }
}

fn waiting(ctx: &Context) -> Result<Listing, ApiError> {
    let principal = &ctx.principal;
    let now = Timestamp::now();
    let global = selectable(&principal.scope).is_none();
    let staff = principal.kind() == PrincipalKind::Staff;
    let authority = ctx.service::<Arc<dyn ReviewerAuthority>>().ok();
    let store = &ctx.service::<WriteServices>()?.store;
    // Resolve the caller's grants once per scope, not once per plan.
    let mut grants: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut open = Newest::new();
    let mut confirmed = Vec::with_capacity(LISTED);
    store.read(|tx| {
        tx.visit(REVIEWS, |id, row| {
            let review: Review = row.value;
            let scope = review.view.scope.as_str();
            // Everything the row itself decides comes first.
            if review.view.plan.expires_at <= now
                || review.view.plan.impact.approvals.is_empty()
                // A reviewer confirms their own approval in the same step.
                || review.view.operation == Approve::NAME
                || !(global || scope == principal.scope)
                || (staff && review.excluded_reviewers.contains(&principal.id))
                || (!staff && review.subject != principal.id)
                || (!staff && review.owner != owner_in(principal, scope)?)
            {
                return Ok(());
            }
            let held = if scope == principal.scope {
                None
            } else {
                let reached = grants.entry(scope.to_owned()).or_insert_with(|| {
                    authority
                        .map(|authority| authority.reaches(principal, scope))
                        .unwrap_or_default()
                });
                Some(&*reached)
            };
            let allows = |grant: &str| match held {
                Some(held) => held.contains(grant),
                None => principal.allows(grant),
            };
            if !allows(Get::CAPABILITY)
                || !review.readable(&allows)
                || (staff && !review.confirmable(principal, &allows))
            {
                return Ok(());
            }
            let recorded = tx.get(CONSENTS, &id)?.is_some();
            // Keep the listed fields only. The effects can be large.
            let impact = review.view.plan.impact;
            let entry = Entry {
                plan_id: id,
                operation: review.view.operation,
                scope: selectable(&review.view.scope),
                risk: review.view.risk,
                requested_by: review.subject,
                requester: review.view.requester,
                approval: Decision::Pending,
                expires_at: review.view.plan.expires_at,
                approvals: impact.approvals,
                resources: impact.resources,
                affected_players: impact.affected_players,
            };
            if recorded {
                confirmed.push((entry, review.capability, review.related_grants));
                if confirmed.len() == LISTED {
                    include_stale(ctx, &mut confirmed, &mut open)?;
                }
            } else {
                open.push(id, entry);
            }
            Ok(())
        })
    })?;
    include_stale(ctx, &mut confirmed, &mut open)?;
    Ok(Listing {
        plans: open.entries.into_values().rev().collect(),
        more: open.more,
    })
}

// Check in bounded batches. Only plans that still need a reviewer count
// towards the list limit or its overflow flag.
fn include_stale(
    ctx: &Context,
    confirmed: &mut Vec<(Entry, String, Vec<String>)>,
    open: &mut Newest<Entry>,
) -> Result<(), ApiError> {
    if let Ok(authority) = ctx.service::<Arc<dyn ReviewerAuthority>>()
        && !confirmed.is_empty()
    {
        // The same check as before an apply, which needs the writer.
        ctx.check_deadline()?;
        let store = &ctx.service::<WriteServices>()?.store;
        store.preview_write(|tx| {
            for (mut entry, capability, related) in confirmed.drain(..) {
                let id = entry.plan_id;
                let Some(proof) = tx.get(CONSENTS, &id)? else {
                    continue;
                };
                match standing(
                    authority,
                    tx,
                    id,
                    &proof.value,
                    &capability,
                    &related,
                    &entry.approvals,
                ) {
                    Ok(()) => {}
                    Err(error) if error.code == ErrorCode::Forbidden => {
                        entry.approval = Decision::Stale;
                        open.push(id, entry);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(())
        })?;
    }
    confirmed.clear();
    Ok(())
}

fn record(
    tx: &mut WriteTx,
    reviewer: &Principal,
    id: PlanId,
    digest: &str,
    expires_at: Timestamp,
    separate_review: bool,
) -> Result<(), ApiError> {
    let staff_only = || denied(STAFF_ONLY);
    if reviewer.kind() != PrincipalKind::Staff {
        return Err(staff_only());
    }
    if expires_at <= Timestamp::now() {
        return Err(denied(REVIEW_AGAIN));
    }
    let consent = Consent {
        reviewer: reviewer.id.clone(),
        credential: reviewer.credential().ok_or_else(staff_only)?,
        generation: reviewer.generation().ok_or_else(staff_only)?,
        scope: reviewer.scope.clone(),
        digest: digest.into(),
        expires_at,
        separate_review,
    };
    tx.put(CONSENTS, &id, &consent, None)?;
    Ok(())
}

pub(super) fn record_direct(
    ctx: &Context,
    tx: &mut WriteTx,
    digest: &str,
    expires_at: Timestamp,
) -> Result<(), ApiError> {
    let approval = ctx.approval.as_ref().ok_or_else(|| denied(REVIEW_AGAIN))?;
    // Only durable work needs a proof after this transaction. Custom hosts
    // without rotation labels still support synchronous, in-person approval.
    if approval.reviewer.generation().is_some() && tx.get(REVIEWS, &approval.plan_id)?.is_some() {
        record(
            tx,
            &approval.reviewer,
            approval.plan_id,
            digest,
            expires_at,
            false,
        )?;
    }
    Ok(())
}

pub(crate) fn verify_consent(
    ctx: &Context,
    tx: &WriteTx,
    plan_id: PlanId,
    digest: &str,
    capability: &str,
    impact: &Impact,
) -> Result<Option<String>, ApiError> {
    if impact.approvals.is_empty() {
        return Ok(None);
    }
    let proof = tx
        .get(CONSENTS, &plan_id)?
        .ok_or_else(|| unconfirmed(ctx, plan_id))?
        .value;
    if proof.scope != ctx.principal.scope
        || proof.digest != digest
        || proof.expires_at <= Timestamp::now()
    {
        return Err(denied(
            "The recorded confirmation is expired or belongs to other effects. Create a new plan, review it and confirm that one.",
        ));
    }
    let authority = ctx.service::<Arc<dyn ReviewerAuthority>>()?;
    let related = tx
        .get(REVIEWS, &plan_id)?
        .map(|review| review.value.related_grants)
        .unwrap_or_default();
    standing(
        authority,
        tx,
        plan_id,
        &proof,
        capability,
        &related,
        &impact.approvals,
    )?;
    Ok(Some(proof.reviewer))
}

/// Check that a recorded confirmation still counts: its reviewer is signed in
/// and holds every grant the plan needs.
fn standing(
    authority: &Arc<dyn ReviewerAuthority>,
    tx: &WriteTx,
    plan_id: PlanId,
    proof: &Consent,
    capability: &str,
    related: &[String],
    approvals: &[String],
) -> Result<(), ApiError> {
    let check = |grant: &str| {
        authority
            .verify(
                tx,
                &proof.reviewer,
                proof.credential,
                &proof.generation,
                &proof.scope,
                grant,
            )
            .map_err(|error| match error.code {
                ErrorCode::Unauthorized | ErrorCode::Forbidden => lapsed(plan_id),
                _ => error,
            })
    };
    check(capability)?;
    for grant in related {
        check(grant)?;
    }
    if proof.separate_review {
        check(Approve::CAPABILITY)?;
    }
    for requirement in approvals {
        match requirement.as_str() {
            "ops.production" => check("ops.production")?,
            "Human confirmation" => (),
            _ => return Err(denied(REVIEW_AGAIN)),
        }
    }
    Ok(())
}

/// Whether the staff member who confirmed `plan_id` through `plan.approve`
/// still holds `grant` with the session they confirmed in.
pub(crate) fn consent_holds(ctx: &Context, tx: &WriteTx, plan_id: PlanId, grant: &str) -> bool {
    let Ok(Some(proof)) = tx.get(CONSENTS, &plan_id) else {
        return false;
    };
    let proof = proof.value;
    ctx.service::<Arc<dyn ReviewerAuthority>>()
        .is_ok_and(|authority| {
            authority
                .verify(
                    tx,
                    &proof.reviewer,
                    proof.credential,
                    &proof.generation,
                    &proof.scope,
                    grant,
                )
                .is_ok()
        })
}

struct Approve;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Confirm {
    plan_id: PlanId,
    digest: String,
}

impl Operation for Approve {
    type Input = Confirm;
    type Output = PlanId;
    const NAME: &'static str = "plan.approve";
    const SUMMARY: &'static str = "Confirm an exact protected plan in a staff session";
    const DESCRIPTION: &'static str = "Review the original target and effects interactively. Only the original requester can apply the confirmed plan.";
    const CAPABILITY: &'static str = "plans.approve";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl Mutation for Approve {
    const HUMAN_CONFIRMATION: bool = true;
    const PRIVATE_EVENTS: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Confirm,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        if ctx.principal.kind() != PrincipalKind::Staff {
            return Err(denied(STAFF_ONLY));
        }
        let review = load(ctx, state, input.plan_id, true)?;
        if review.excluded_reviewers.contains(&ctx.principal.id) {
            return Err(denied(
                "You took part in the original decision. Another staff member with the same grants must confirm this plan.",
            ));
        }
        let view = review.view;
        if view.plan.digest != input.digest {
            return Err(denied(
                "This is not the digest of the plan. Read it with plan.get, review its effects and confirm the digest shown there.",
            ));
        }
        if view.plan.impact.approvals.is_empty() || view.operation == Self::NAME {
            return Err(denied(
                "This plan needs no confirmation. The requester can apply it.",
            ));
        }
        let mut impact = view.plan.impact.clone();
        impact.changes = json!({"confirm":view});
        Ok(Preview {
            observed: json!([
                review.owner,
                review.capability,
                view.plan.digest,
                view.plan.expires_at
            ]),
            impact,
        })
    }

    fn apply(&self, ctx: &Context, input: Confirm, tx: &mut WriteTx) -> Result<PlanId, ApiError> {
        let review = load(ctx, tx, input.plan_id, true)?;
        ctx.principal.authorize(&review.capability, Some(tx))?;
        for grant in &review.related_grants {
            ctx.principal.authorize_related(grant, Some(tx))?;
        }
        let approval = ctx
            .approval
            .as_ref()
            .ok_or_else(|| unconfirmed(ctx, input.plan_id))?;
        if approval.reviewer.credential() != ctx.principal.credential() {
            return Err(denied(
                "Confirm the plan with the same staff session that reviewed it.",
            ));
        }
        record(
            tx,
            &ctx.principal,
            input.plan_id,
            &input.digest,
            review.view.plan.expires_at,
            true,
        )?;
        Ok(input.plan_id)
    }
}
