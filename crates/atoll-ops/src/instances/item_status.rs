//! Read a single delivery result via the owning node. The fixed path and
//! typed output grant no general access to workspace files.

use atoll_control::LocateInstance;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId, OperationId};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Instances, Outcome, Task, failed};
use crate::{
    Context, Operation, ReadOperation, Risk,
    item_delivery::{DeliveryLog, DeliveryStatus, RECEIPTS},
};

pub(super) const NAME: &str = "item.delivery.get";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Lookup {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    generation: u64,
    request: OperationId,
}

impl Operation for Instances<Lookup> {
    type Input = Lookup;
    type Output = DeliveryStatus;
    const NAME: &'static str = NAME;
    const CAPABILITY: &'static str = "content.write";
    const SUMMARY: &'static str = "Check a queued item grant on the target server";
    const DESCRIPTION: &'static str = "Read the result by request and generation. Unknown means pending or no longer retained. Never reissue a grant on that basis.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Instances<Lookup> {
    async fn execute(&self, ctx: &Context, input: Lookup) -> Result<DeliveryStatus, ApiError> {
        if ctx.service::<atoll_kraken::distribution::Grant>().is_ok() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Restricted content view",
            ));
        }
        let target = LocateInstance {
            network_id: input.network_id,
            group_id: input.group_id,
            instance_id: input.instance_id,
            generation: Some(input.generation),
        };
        let outcome = self
            .locate(
                ctx,
                target,
                Task::ReadFile {
                    path: RECEIPTS.into(),
                },
            )
            .await?;
        match outcome {
            Outcome::Failed {
                code: ErrorCode::NotFound,
            } => Ok(DeliveryStatus::Unknown),
            Outcome::Content { content } if content.path == RECEIPTS && !content.truncated => {
                let log: DeliveryLog = content
                    .text
                    .as_deref()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::Unavailable, "Invalid delivery report")
                    })?;
                if log.instance_id != input.instance_id || log.generation != input.generation {
                    return Ok(DeliveryStatus::Unknown);
                }
                Ok(log
                    .results
                    .into_iter()
                    .find_map(|(id, status)| (id == input.request).then_some(status))
                    .unwrap_or(DeliveryStatus::Unknown))
            }
            other => Err(failed(other)),
        }
    }
}
