//! An ordered batch seals existing immutable plans. Each child keeps its own
//! approval, expiry, apply transaction, receipt and compensation instructions.

use std::collections::BTreeSet;

use super::*;

const BATCHES: Table<PlanId, Record> = Table::new("ops.batches", 1);
const MEMBERS: Table<PlanId, PlanId> = Table::new("ops.batch_members", 1);

#[derive(Serialize, Deserialize)]
struct Record {
    owner: String,
    capabilities: BTreeSet<String>,
    progress: Batch,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Order {
    /// Each listed plan depends on every preceding commit, in this order.
    #[schemars(length(min = 2, max = 32))]
    plans: Vec<PlanId>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct Batch {
    batch_id: PlanId,
    steps: Vec<Step>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct Step {
    plan_id: PlanId,
    digest: String,
    operation: String,
    depends_on: Option<PlanId>,
    expires_at: Timestamp,
    recovery: Vec<String>,
    receipt: Option<OperationId>,
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Seal)?;
    registry.register_read(Status)
}

struct Seal;

impl Operation for Seal {
    type Input = Order;
    type Output = Batch;
    const NAME: &'static str = "plan.batch";
    const SUMMARY: &'static str = "Seal the order of independently committed plans";
    const DESCRIPTION: &'static str = "Provide 2 to 32 pending plans in dependency order. Apply seals this sequence. Apply each child separately, with its own approval and atomic transaction.";
    const CAPABILITY: &'static str = "plans.batch";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

fn inspect(
    ctx: &Context,
    input: &Order,
    state: &impl ReadTransaction,
) -> Result<(Vec<Step>, BTreeSet<String>), ApiError> {
    if !(2..=32).contains(&input.plans.len())
        || input.plans.iter().collect::<BTreeSet<_>>().len() != input.plans.len()
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Supply 2 to 32 distinct plans in order",
        ));
    }
    let mut capabilities = BTreeSet::new();
    let mut steps = Vec::new();
    let mut depends_on = None;
    for &id in &input.plans {
        let review = load(ctx, state, id, false)?;
        if matches!(review.view.operation.as_str(), Seal::NAME | Approve::NAME)
            || state.get(MEMBERS, &id)?.is_some()
        {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Plan cannot join this batch",
            ));
        }
        let plan = review.view.plan;
        capabilities.insert(review.capability);
        capabilities.extend(review.related_grants);
        steps.push(Step {
            plan_id: id,
            digest: plan.digest,
            operation: review.view.operation,
            depends_on,
            expires_at: plan.expires_at,
            recovery: plan.impact.recovery,
            receipt: None,
        });
        depends_on = Some(id);
    }
    Ok((steps, capabilities))
}

impl Mutation for Seal {
    const PRIVATE_EVENTS: bool = true;

    fn review_rules(
        ctx: &Context,
        input: &Order,
        state: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        // A plan that the caller may not see must look like an unknown one,
        // and its grants must not be named.
        let (_, grants) = inspect(ctx, input, state)?;
        Ok(crate::ReviewRules {
            related_grants: grants.into_iter().collect(),
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Order,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (steps, grants) = inspect(ctx, input, state)?;
        Ok(Preview {
            observed: json!(grants),
            impact: Impact {
                changes: json!({"atomic_boundary":"per_step","steps":steps}),
                resources: input.plans.iter().map(ToString::to_string).collect(),
                warnings: vec!["Earlier commits remain in effect if a later step fails. Check job status separately for publication.".into()],
                recovery: vec!["Inspect batch.get before retrying. Follow completed steps' recovery instructions in reverse order.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Order, tx: &mut WriteTx) -> Result<Batch, ApiError> {
        let (steps, capabilities) = inspect(ctx, &input, tx)?;
        let (batch_id, _) = ctx.committing_plan().ok_or_else(missing)?;
        for id in input.plans {
            tx.put(MEMBERS, &id, &batch_id, Some(0))?;
        }
        let record = Record {
            owner: owner(&ctx.principal)?,
            capabilities,
            progress: Batch { batch_id, steps },
        };
        tx.put(BATCHES, &batch_id, &record, Some(0))?;
        Ok(record.progress)
    }
}

pub(crate) fn check_order(tx: &WriteTx, id: PlanId) -> Result<(), ApiError> {
    if let Some(batch) = tx.get(MEMBERS, &id)? {
        let record = tx.get(BATCHES, &batch.value)?.ok_or_else(missing)?.value;
        let next = record
            .progress
            .steps
            .iter()
            .find(|step| step.receipt.is_none());
        if next.is_none_or(|step| step.plan_id != id) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "Apply the preceding batch step first",
            ));
        }
    }
    Ok(())
}

pub(super) fn advance(tx: &mut WriteTx, id: PlanId, receipt: OperationId) -> Result<(), ApiError> {
    if let Some(batch) = tx.get(MEMBERS, &id)? {
        let mut row = tx.get(BATCHES, &batch.value)?.ok_or_else(missing)?;
        let step = row
            .value
            .progress
            .steps
            .iter_mut()
            .find(|step| step.plan_id == id)
            .ok_or_else(missing)?;
        step.receipt = Some(receipt);
        tx.put(BATCHES, &batch.value, &row.value, Some(row.version))?;
    }
    Ok(())
}

pub(super) fn tracked(tx: &WriteTx, id: PlanId) -> Result<bool, ApiError> {
    Ok(tx.get(MEMBERS, &id)?.is_some() || tx.get(BATCHES, &id)?.is_some())
}

pub(super) fn expire(tx: &mut WriteTx, id: PlanId) -> Result<(), ApiError> {
    tx.delete(MEMBERS, &id, None)?;
    tx.delete(BATCHES, &id, None)?;
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BatchRef {
    batch_id: PlanId,
}

struct Status;

impl Operation for Status {
    type Input = BatchRef;
    type Output = Batch;
    const NAME: &'static str = "batch.get";
    const SUMMARY: &'static str = "Inspect batch receipts and recovery instructions";
    const DESCRIPTION: &'static str = "Steps without receipts are pending. A committed job step tracks admission only. Check job.get for external progress.";
    const CAPABILITY: &'static str = "plans.batch";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Status {
    async fn execute(&self, ctx: &Context, input: BatchRef) -> Result<Batch, ApiError> {
        let store = ctx.service::<WriteServices>()?.store.clone();
        let principal = ctx.principal.clone();
        tokio::task::spawn_blocking(move || {
            let record = store
                .read(|state| state.get(BATCHES, &input.batch_id))?
                .ok_or_else(missing)?
                .value;
            if record.owner != owner(&principal)?
                || !record.capabilities.iter().all(|cap| principal.allows(cap))
            {
                return Err(missing());
            }
            Ok(record.progress)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Batch worker stopped"))?
    }
}
