//! Durable review of public plan effects. No action inputs, private observations,
//! credential verifiers or bearer values belong in this index.

mod batch;

use std::sync::Arc;

use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, OperationId, Timestamp, TokenId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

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
    digest((
        &principal.id,
        &principal.scope,
        principal.kind(),
        principal.credential(),
        principal.generation(),
        principal.policy_revision(),
    ))
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Staff approval required")
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Plan unavailable")
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Get)?;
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

pub(crate) fn erase_derived(
    tx: &mut WriteTx,
    ids: &crate::privacy::Identities,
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
        let impact = row.value.view.plan.impact;
        if impact.resources.iter().any(|key| ids.matches(key))
            || ids.referenced(&impact.changes)
            || row
                .value
                .excluded_reviewers
                .iter()
                .any(|id| ids.matches(id))
        {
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

pub(super) fn remember<O: Mutation>(
    ctx: &Context,
    tx: &mut WriteTx,
    plan: &Plan,
    rules: crate::ReviewRules,
) -> Result<(), ApiError> {
    let crate::ReviewRules {
        related_grants,
        excluded_reviewers,
    } = rules;
    for grant in &related_grants {
        ctx.principal.authorize(grant, Some(tx))?;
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
        capability: O::CAPABILITY.into(),
        private: O::PRIVATE_REVIEW,
        related_grants,
        excluded_reviewers,
        view: View {
            operation: O::NAME.into(),
            risk: O::RISK,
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
    let view = &mut review.view;
    if view.scope != principal.scope
        || view.plan.expires_at <= Timestamp::now()
        || !principal.allows(&review.capability)
        || !review
            .related_grants
            .iter()
            .all(|grant| principal.allows(grant))
    {
        return Err(missing());
    }
    if review.owner != owner(principal)?
        && !(reviewer_allowed
            && principal.kind() == PrincipalKind::Staff
            && principal.allows(Approve::CAPABILITY)
            && !view.plan.impact.approvals.is_empty()
            && view
                .plan
                .impact
                .approvals
                .iter()
                .all(|rule| match rule.as_str() {
                    "Human confirmation" => true,
                    "ops.production" => principal.allows(rule),
                    _ => false,
                })
            && (!review.private || review.subject == principal.id))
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

fn record(
    tx: &mut WriteTx,
    reviewer: &Principal,
    id: PlanId,
    digest: &str,
    expires_at: Timestamp,
    separate_review: bool,
) -> Result<(), ApiError> {
    if reviewer.kind() != PrincipalKind::Staff || expires_at <= Timestamp::now() {
        return Err(denied());
    }
    let consent = Consent {
        reviewer: reviewer.id.clone(),
        credential: reviewer.credential().ok_or_else(denied)?,
        generation: reviewer.generation().ok_or_else(denied)?,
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
    let approval = ctx.approval.as_ref().ok_or_else(denied)?;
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
    let proof = tx.get(CONSENTS, &plan_id)?.ok_or_else(denied)?.value;
    if proof.scope != ctx.principal.scope
        || proof.digest != digest
        || proof.expires_at <= Timestamp::now()
    {
        return Err(denied());
    }
    let authority = ctx.service::<Arc<dyn ReviewerAuthority>>()?;
    let check = |grant: &str| {
        authority.verify(
            tx,
            &proof.reviewer,
            proof.credential,
            &proof.generation,
            &proof.scope,
            grant,
        )
    };
    check(capability)?;
    if let Some(review) = tx.get(REVIEWS, &plan_id)? {
        for grant in &review.value.related_grants {
            check(grant)?;
        }
    }
    if proof.separate_review {
        check(Approve::CAPABILITY)?;
    }
    for requirement in &impact.approvals {
        match requirement.as_str() {
            "ops.production" => check("ops.production")?,
            "Human confirmation" => (),
            _ => return Err(denied()),
        }
    }
    Ok(Some(proof.reviewer))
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
            return Err(denied());
        }
        let review = load(ctx, state, input.plan_id, true)?;
        if review.excluded_reviewers.contains(&ctx.principal.id) {
            return Err(denied());
        }
        let view = review.view;
        if view.plan.digest != input.digest
            || view.plan.impact.approvals.is_empty()
            || view.operation == Self::NAME
        {
            return Err(denied());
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
            ctx.principal.authorize(grant, Some(tx))?;
        }
        let approval = ctx.approval.as_ref().ok_or_else(denied)?;
        if approval.reviewer.credential() != ctx.principal.credential() {
            return Err(denied());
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
