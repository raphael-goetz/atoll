//! Read the placed furniture of a server via its owning node. The fixed paths
//! and the typed output grant no general access to workspace files.

use atoll_control::LocateInstance;
use atoll_types::{ApiError, ErrorCode, GroupId, InstanceId, NetworkId};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{Instances, Outcome, Task, failed};
use crate::{
    Context, Operation, ReadOperation, Risk,
    furniture_live::{FurniturePage, GRANT, LAST_PAGE, page_file},
};

pub(super) const NAME: &str = "furniture.list";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct List {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    /// Expected process lifetime from instance.list.
    generation: u64,
    /// Zero-based page.
    #[serde(default)]
    #[schemars(range(max = 99))]
    page: usize,
}

impl Operation for Instances<List> {
    type Input = List;
    type Output = FurniturePage;
    const NAME: &'static str = NAME;
    const CAPABILITY: &'static str = GRANT;
    const SUMMARY: &'static str = "List the furniture that players placed on a running instance";
    const DESCRIPTION: &'static str = "Each piece has its ID, its kind, its block in the overworld, the UUID of its owner and what is in progress. The server writes the list a few seconds after a change. Remove pieces with furniture.remove.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Instances<List> {
    async fn execute(&self, ctx: &Context, input: List) -> Result<FurniturePage, ApiError> {
        let unknown = || {
            ApiError::new(
                ErrorCode::NotFound,
                "This server has no such page of furniture",
            )
            .with_guidance(
                "Only a server with a writable world and a content release has furniture, and it writes the list a few seconds after its start.",
            )
        };
        if input.page > LAST_PAGE {
            return Err(unknown());
        }
        let target = LocateInstance {
            network_id: input.network_id,
            group_id: input.group_id,
            instance_id: input.instance_id,
            generation: Some(input.generation),
        };
        let path = page_file(input.page);
        let outcome = self
            .locate(ctx, target, Task::ReadFile { path: path.clone() })
            .await?;
        match outcome {
            Outcome::Failed {
                code: ErrorCode::NotFound,
            } => Err(unknown()),
            Outcome::Content { content } if content.path == path && !content.truncated => {
                let page: FurniturePage = content
                    .text
                    .as_deref()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .ok_or_else(|| {
                        ApiError::new(ErrorCode::Unavailable, "Invalid furniture report")
                    })?;
                // Files of an earlier process stay in the workspace.
                if page.instance_id != input.instance_id
                    || page.generation != input.generation
                    || input.page >= page.pages
                {
                    return Err(unknown());
                }
                Ok(page)
            }
            other => Err(failed(other)),
        }
    }
}
