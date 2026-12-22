//! Read the private block registry and world pools of a published Java pack.

use std::collections::BTreeMap;

use atoll_content::{
    BlockPreview, BlockRegistry, CarrierFamily, CarrierState, CollisionClass, Key, PoolStatus,
    RegisteredBlock,
};
use atoll_pack::{compiler::carrier_state, host::PackHost};
use atoll_types::{ApiError, ContentId, ErrorCode, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, RegistrationError, Registry, Risk, packs};

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_read(Preview)?;
    registry.register_read(Allocations)?;
    registry.register_read(PoolStatusQuery)
}

async fn query<T: Send + 'static>(
    ctx: &Context,
    release: ReleaseId,
    read: impl FnOnce(&BlockRegistry) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    packs::query_registry(ctx, release, PackHost::block_registry, read).await
}

fn get(blocks: &BlockRegistry, id: ContentId) -> Result<&RegisteredBlock, ApiError> {
    blocks
        .get(id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown or retired block ID"))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    release: ReleaseId,
}

#[derive(Serialize, JsonSchema)]
struct BlockSummary {
    id: ContentId,
    key: Key,
    carrier: CarrierFamily,
    collision: CollisionClass,
}

struct List;

impl Operation for List {
    type Input = ListInput;
    type Output = Vec<BlockSummary>;
    const NAME: &'static str = "block.list";
    const SUMMARY: &'static str = "List custom blocks in the published pack of a content release";
    const DESCRIPTION: &'static str =
        "Return editable keys, carrier families and collision classes in permanent ID order.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListInput) -> Result<Self::Output, ApiError> {
        query(ctx, input.release, |blocks| {
            Ok(blocks
                .iter()
                .map(|entry| BlockSummary {
                    id: entry.id,
                    key: entry.key.clone(),
                    carrier: entry.block.carrier,
                    collision: entry.block.collision,
                })
                .collect())
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetInput {
    release: ReleaseId,
    id: ContentId,
}

struct Get;

impl Operation for Get {
    type Input = GetInput;
    type Output = RegisteredBlock;
    const NAME: &'static str = "block.get";
    const SUMMARY: &'static str = "Inspect one custom block by permanent ID";
    const DESCRIPTION: &'static str =
        "Return the published definition and its carrier assignments.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: GetInput) -> Result<Self::Output, ApiError> {
        query(ctx, input.release, move |blocks| {
            get(blocks, input.id).cloned()
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PreviewInput {
    release: ReleaseId,
    id: ContentId,
    /// Supply exactly one value for each property. Omit for a stateless block.
    #[serde(default)]
    properties: BTreeMap<String, String>,
}

struct Preview;

impl Operation for Preview {
    type Input = PreviewInput;
    type Output = BlockPreview;
    const NAME: &'static str = "block.preview";
    const SUMMARY: &'static str = "Resolve a custom block appearance";
    const DESCRIPTION: &'static str =
        "Return the model, textures, rotation and allocated carrier for a complete state.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Preview {
    async fn execute(&self, ctx: &Context, input: PreviewInput) -> Result<Self::Output, ApiError> {
        query(ctx, input.release, move |blocks| {
            get(blocks, input.id)?;
            blocks.preview(input.id, &input.properties).ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidInput,
                    "Supply one allowed value for every block property",
                )
            })
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PoolInput {
    release: ReleaseId,
    world: Key,
}

#[derive(Serialize, JsonSchema)]
struct WorldPools {
    world: Key,
    pools: Vec<PoolStatus>,
}

struct PoolStatusQuery;

impl Operation for PoolStatusQuery {
    type Input = PoolInput;
    type Output = WorldPools;
    const NAME: &'static str = "block.pool_status";
    const SUMMARY: &'static str = "Inspect carrier capacity for one world";
    const DESCRIPTION: &'static str =
        "Count active, retired and available slots in each carrier pool of the published world.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for PoolStatusQuery {
    async fn execute(&self, ctx: &Context, input: PoolInput) -> Result<Self::Output, ApiError> {
        query(ctx, input.release, move |blocks| {
            if blocks.world() != &input.world {
                return Err(ApiError::new(
                    ErrorCode::NotFound,
                    "World not in this content release",
                ));
            }
            Ok(WorldPools {
                world: input.world,
                pools: blocks.pool_status(),
            })
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AllocationsInput {
    release: ReleaseId,
}

/// The Java block state a carrier slot stands for. Display carriers have none.
#[derive(Serialize, JsonSchema)]
struct JavaState {
    /// Vanilla block resource location, such as `minecraft:note_block`.
    block: String,
    /// Complete property selector of the state, in the order clients use.
    properties: String,
}

impl JavaState {
    fn of(state: CarrierState) -> Option<Self> {
        carrier_state(state.family, state.slot).map(|(block, properties)| Self {
            block: block.to_owned(),
            properties,
        })
    }
}

#[derive(Serialize, JsonSchema)]
struct Allocation {
    /// Permanent block ID.
    id: ContentId,
    key: Key,
    /// Empty for the default appearance, otherwise the override's selector.
    when: BTreeMap<String, String>,
    carrier: CarrierState,
    /// State that clients with the release's pack render as the custom model.
    state: Option<JavaState>,
    /// Reserved state that genuine vanilla blocks in `state` are sent as to
    /// clients with the pack, so they keep their look. Absent when the slot
    /// displaces no vanilla visual.
    vanilla_shown_as: Option<JavaState>,
}

#[derive(Serialize, JsonSchema)]
struct BlockAllocations {
    world: Key,
    /// Active appearances in permanent ID order, default first.
    allocations: Vec<Allocation>,
    /// Capacity, including slots retained for retired blocks.
    pools: Vec<PoolStatus>,
}

struct Allocations;

impl Operation for Allocations {
    type Input = AllocationsInput;
    type Output = BlockAllocations;
    const NAME: &'static str = "block.allocations";
    const SUMMARY: &'static str =
        "Inspect block allocations in the published pack of a content release";
    const DESCRIPTION: &'static str = "Return every active custom block appearance with its \
        carrier slot, the Java block state servers substitute and pool capacity.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Allocations {
    async fn execute(
        &self,
        ctx: &Context,
        input: AllocationsInput,
    ) -> Result<Self::Output, ApiError> {
        query(ctx, input.release, |blocks| Ok(allocations(blocks))).await
    }
}

fn allocations(blocks: &BlockRegistry) -> BlockAllocations {
    let allocations = blocks
        .iter()
        .flat_map(|entry| {
            entry.assignments.iter().map(|assignment| {
                let carrier = assignment.state();
                Allocation {
                    id: entry.id,
                    key: entry.key.clone(),
                    when: assignment.when.clone(),
                    carrier,
                    state: JavaState::of(carrier),
                    vanilla_shown_as: Some(blocks.vanilla(carrier))
                        .filter(|shown| *shown != carrier)
                        .and_then(JavaState::of),
                }
            })
        })
        .collect();
    BlockAllocations {
        world: blocks.world().clone(),
        allocations,
        pools: blocks.pool_status(),
    }
}
