//! What a part has lost or left out stays on its page until somebody has read
//! it or the part is updated.

use atoll_control::settlement::failures;
use atoll_store::{ReadTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use super::{
    active::load,
    network,
    view::{Target, missing, past},
};
use crate::{Context, Impact, Mutation, Operation, Preview, Risk};

pub(super) struct Dismiss;

#[derive(Serialize, JsonSchema)]
pub(super) struct Dismissed {
    id: String,
}

impl Operation for Dismiss {
    type Input = Target;
    type Output = Dismissed;
    const NAME: &'static str = "part.problem.dismiss";
    const SUMMARY: &'static str = "Take away a problem of a part that you have read";
    const DESCRIPTION: &'static str = "Forget the deliveries that Atoll gave up, what lists left out and a click that failed, for one part in the selected network. Whatever still waits for another try stays. A staff member must confirm this exact plan.";
    const CAPABILITY: &'static str = "parts.manage";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Dismiss {
    // Only a person can say that they have seen it.
    const HUMAN_CONFIRMATION: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        input: &Target,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = network(ctx)?;
        let (_, set) = load(tx, network)?;
        let part = set.parts.get(&input.id).ok_or_else(missing)?;
        let read = past(failures::health(tx, network, &input.id)?).ok_or_else(|| {
            ApiError::new(
                ErrorCode::Conflict,
                "This part has no problem that you can take away",
            )
        })?;
        Ok(Preview {
            observed: json!(network),
            impact: Impact {
                // Another number of lost deliveries needs another look.
                changes: json!({
                    "part":{"id":input.id,"version":part.version},
                    "problem":read,
                }),
                resources: vec![input.id.clone()],
                ..Default::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Target, tx: &mut WriteTx) -> Result<Dismissed, ApiError> {
        failures::forget(tx, network(ctx)?, &input.id)?;
        Ok(Dismissed { id: input.id })
    }
}
