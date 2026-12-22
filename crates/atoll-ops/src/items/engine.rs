//! Resolve the running generation's exact published build. Delivery uses the
//! node's bounded console queue and shares the mutation's audit transaction.

use std::sync::OnceLock;

use atoll_control::{Change, ListInstances, Prepared, Query};
use atoll_kraken::distribution::Grant;
use atoll_pack::{compiler::Target, host::HostError};
use atoll_store::{BlobId, ReadTransaction, Storage, WriteTx};
use atoll_types::{
    GroupId, InstanceId, NetworkId, OperationId, Timestamp,
    instances::{ConsoleCommand, ConsoleReceipt},
};
use serde_json::json;

use super::*;
use crate::{
    Impact, Mutation, Preview, WriteServices, control::boundary, item_delivery::DeliveryCommand,
};

const JAVA: Target = Target::Java26_4_1;

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(EngineList)?;
    registry.register_read(EngineGet)?;
    registry.register_mutation(Deliver)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Deployment {
    network_id: NetworkId,
    group_id: GroupId,
    instance_id: InstanceId,
    #[schemars(range(min = 1))]
    generation: u64,
    release: ReleaseId,
}

fn unrestricted(ctx: &Context) -> Result<(), ApiError> {
    if ctx.service::<Grant>().is_ok() {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Restricted content view",
        ));
    }
    Ok(())
}

fn stale() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "The running generation does not confirm this item release. Refresh the instance",
    )
}

impl Deployment {
    fn pin(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<BlobId, ApiError> {
        unrestricted(ctx)?;
        if self.generation == 0 {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Supply a positive generation",
            ));
        }
        let instance = ListInstances {
            network_id: self.network_id,
            group_id: Some(self.group_id),
        }
        .query(tx, boundary(ctx)?)?
        .into_iter()
        .find(|instance| instance.assignment.id == self.instance_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown instance"))?;
        let runtime = instance
            .serving_runtime(Timestamp::now())
            .ok_or_else(stale)?;
        if instance.assignment.generation != self.generation
            || runtime.release != Some(self.release)
            || !runtime.capabilities.contains("items")
        {
            return Err(stale());
        }
        let (build, published) = PackHost::inspect(tx, &ctx.principal.scope, self.release, JAVA)?;
        if !published {
            return Err(HostError::NotFound.into());
        }
        if !runtime.capabilities.contains(&build.manifest.to_string()) {
            return Err(stale());
        }
        Ok(build.manifest)
    }

    fn registry(&self, ctx: &Context) -> Result<ItemRegistry, ApiError> {
        let host = PackHost::new(ctx.service::<WriteServices>()?.store.clone());
        Ok(host.item_registry(&ctx.principal.scope, self.release, JAVA)?)
    }

    fn current(&self, ctx: &Context) -> Result<BlobId, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        store.read(|tx| Ok(self.pin(ctx, tx)))?
    }

    async fn read<T: Send + 'static>(
        self,
        ctx: &Context,
        read: impl FnOnce(&ItemRegistry) -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            self.current(&ctx)?;
            read(&self.registry(&ctx)?)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Item registry worker stopped"))?
    }
}

struct EngineList;

impl Operation for EngineList {
    type Input = Deployment;
    type Output = Vec<ItemSummary>;
    const NAME: &'static str = "item.engine.list";
    const SUMMARY: &'static str = "List the custom items installed on a running instance";
    const DESCRIPTION: &'static str = "Return active items in permanent ID order after matching the engine's generation, release and manifest to the published Java pack.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for EngineList {
    async fn execute(
        &self,
        ctx: &Context,
        input: Deployment,
    ) -> Result<Vec<ItemSummary>, ApiError> {
        input.read(ctx, |items| Ok(summaries(items))).await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectInput {
    #[serde(flatten)]
    engine: Deployment,
    id: ContentId,
}

struct EngineGet;

impl Operation for EngineGet {
    type Input = InspectInput;
    type Output = RegisteredItem;
    const NAME: &'static str = "item.engine.get";
    const SUMMARY: &'static str = "Inspect one custom item installed on a running instance";
    const DESCRIPTION: &'static str = "Return the definition, model selector and compiled component patch confirmed by the running generation's manifest.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for EngineGet {
    async fn execute(
        &self,
        ctx: &Context,
        input: InspectInput,
    ) -> Result<RegisteredItem, ApiError> {
        input
            .engine
            .read(ctx, move |items| get(items, input.id))
            .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeliverInput {
    #[serde(flatten)]
    engine: Deployment,
    player: PlayerId,
    id: ContentId,
    #[schemars(range(min = 1, max = 99))]
    count: u8,
}

impl DeliverInput {
    fn check_stack(&self, ctx: &Context) -> Result<(), ApiError> {
        // Count and identity are locale independent. The server chooses the
        // actual locale when it builds the stack for the recipient.
        self.engine
            .registry(ctx)?
            .stack(self.id, self.count, "en")
            .map_err(rejection)?;
        Ok(())
    }
}

#[derive(Serialize, JsonSchema)]
struct QueueReceipt {
    /// Queue acceptance only. The runtime checks the recipient and available space.
    queued: ConsoleReceipt,
    request: OperationId,
}

struct Deliver;

impl Operation for Deliver {
    type Input = DeliverInput;
    type Output = QueueReceipt;
    const NAME: &'static str = "item.deliver";
    const SUMMARY: &'static str = "Queue one custom stack for an online player";
    const DESCRIPTION: &'static str = "Apply queues a grant for one running generation. Check item.delivery.get with the returned request ID. Delivery requires the player to be online with inventory space when the engine processes the request.";
    const CAPABILITY: &'static str = "content.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

// Keep validation failures until after the authorized retry receipt lookup.
// Only the immutable build ID crosses into the writer. Queue state is always
// recomputed under that writer and the exact reviewed decision is committed.
struct Decision {
    checked: Result<BlobId, ApiError>,
    command: OnceLock<(OperationId, Prepared<ConsoleReceipt>)>,
}

impl Mutation for Deliver {
    fn prepare(&self, ctx: &Context, input: &DeliverInput) -> Result<Context, ApiError> {
        unrestricted(ctx)?;
        let checked = input.engine.current(ctx).and_then(|pin| {
            input.check_stack(ctx)?;
            Ok(pin)
        });
        Ok(ctx.clone().with_service(Decision {
            checked,
            command: OnceLock::new(),
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &DeliverInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        if input.player.0.is_nil() || !(1..=99).contains(&input.count) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Supply a recipient UUID and a count from 1 to 99",
            ));
        }
        let target = &input.engine;
        let manifest = target.pin(ctx, tx)?;
        let decision = ctx.service::<Decision>().ok();
        if let Some(decision) = decision {
            if *decision.checked.as_ref().map_err(ApiError::clone)? != manifest {
                return Err(stale());
            }
        } else {
            input.check_stack(ctx)?;
        }
        // The caller's retry key can also be used by another principal.
        let request = OperationId::generate();
        let command = DeliveryCommand {
            release: target.release,
            manifest,
            player: input.player,
            id: input.id,
            count: input.count,
            request,
        };
        let prepared = ConsoleCommand {
            network_id: target.network_id,
            group_id: target.group_id,
            instance_id: target.instance_id,
            generation: target.generation,
            command: command.line(),
        }
        .preview(
            tx,
            &ctx.service::<WriteServices>()?.store,
            boundary(ctx)?,
            Timestamp::now(),
        )?;
        if let Some(decision) = decision {
            decision.command.set((request, prepared)).map_err(|_| {
                ApiError::new(ErrorCode::Internal, "Repeated item delivery decision")
            })?;
        }
        Ok(Preview {
            observed: json!({"manifest": manifest}),
            impact: Impact {
                resources: vec![target.instance_id.to_string(), input.id.to_string()],
                changes: json!({
                    "instance_id": target.instance_id, "generation": target.generation,
                    "release": target.release, "id": input.id, "count": input.count,
                }),
                warnings: vec![
                    "The engine checks online status and inventory space after queue acceptance."
                        .into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        _: DeliverInput,
        tx: &mut WriteTx,
    ) -> Result<QueueReceipt, ApiError> {
        let (request, command) =
            ctx.service::<Decision>()?.command.get().ok_or_else(|| {
                ApiError::new(ErrorCode::Internal, "Missing item delivery decision")
            })?;
        Ok(QueueReceipt {
            queued: command.commit(tx)?,
            request: *request,
        })
    }

    fn audit_target(output: &QueueReceipt, _: &Impact) -> String {
        format!("instance:{}", output.queued.instance_id)
    }
}
