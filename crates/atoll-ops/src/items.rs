//! Read the private item registry pinned to a published Java pack. Give plans
//! describe a proposed stack and recipient. They confer no inventory authority.

use atoll_content::{ItemPreview, ItemRegistry, ItemStack, Key, RegisteredItem, StackError};
use atoll_kraken::distribution::Grant;
use atoll_pack::{compiler::Target, host::PackHost};
use atoll_types::{ApiError, ContentId, ErrorCode, PlayerId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, RegistrationError, Registry, Risk, WriteServices};

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_read(Preview)?;
    registry.register_read(Give)?;
    registry.register_read(Lookup)
}

async fn query<T: Send + 'static>(
    ctx: &Context,
    release: ReleaseId,
    read: impl FnOnce(&ItemRegistry) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    // A projected Kraken consumer may only see selected fields. The compiled
    // registry contains complete definitions and cannot honor that projection.
    if ctx.service::<Grant>().is_ok() {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Restricted content view",
        ));
    }
    let host = PackHost::new(ctx.service::<WriteServices>()?.store.clone());
    let scope = ctx.principal.scope.clone();
    tokio::task::spawn_blocking(move || {
        let items = host.item_registry(&scope, release, Target::Java26_4_1)?;
        read(&items)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Item registry worker stopped"))?
}

fn rejection(reason: StackError) -> ApiError {
    let code = match reason {
        StackError::UnknownId => ErrorCode::NotFound,
        _ => ErrorCode::InvalidInput,
    };
    ApiError::new(code, reason.to_string())
}

fn get(items: &ItemRegistry, id: ContentId) -> Result<RegisteredItem, ApiError> {
    items
        .get(id)
        .cloned()
        .ok_or_else(|| rejection(StackError::UnknownId))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    release: ReleaseId,
}

#[derive(Serialize, JsonSchema)]
struct ItemSummary {
    id: ContentId,
    key: Key,
    material: Key,
    item_model: Key,
}

struct List;

impl Operation for List {
    type Input = ListInput;
    type Output = Vec<ItemSummary>;
    const NAME: &'static str = "item.list";
    const SUMMARY: &'static str = "List custom items in a published release";
    const DESCRIPTION: &'static str =
        "Return active IDs, editable keys, materials and model selectors in permanent ID order.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListInput) -> Result<Vec<ItemSummary>, ApiError> {
        query(ctx, input.release, |items| {
            Ok(items
                .iter()
                .map(|entry| ItemSummary {
                    id: entry.id,
                    key: entry.key.clone(),
                    material: entry.item.material.clone(),
                    item_model: entry.item_model.clone(),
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
    type Output = RegisteredItem;
    const NAME: &'static str = "item.get";
    const SUMMARY: &'static str = "Inspect one custom item by permanent ID";
    const DESCRIPTION: &'static str =
        "Return the published definition, allocated selector and compiled component patch.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: GetInput) -> Result<RegisteredItem, ApiError> {
        query(ctx, input.release, move |items| get(items, input.id)).await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PreviewInput {
    release: ReleaseId,
    id: ContentId,
    locale: String,
}

struct Preview;

impl Operation for Preview {
    type Input = PreviewInput;
    type Output = ItemPreview;
    const NAME: &'static str = "item.preview";
    const SUMMARY: &'static str = "Render an item tooltip in a viewer locale";
    const DESCRIPTION: &'static str =
        "Return display name and lore components together with the source model and selector.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Preview {
    async fn execute(&self, ctx: &Context, input: PreviewInput) -> Result<ItemPreview, ApiError> {
        query(ctx, input.release, move |items| {
            items.preview(input.id, &input.locale).map_err(rejection)
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GiveInput {
    release: ReleaseId,
    player: PlayerId,
    id: ContentId,
    #[schemars(range(min = 1, max = 99))]
    count: u8,
    locale: String,
}

#[derive(Serialize, JsonSchema)]
struct GivePlan {
    release: ReleaseId,
    player: PlayerId,
    locale: String,
    stack: ItemStack,
}

struct Give;

impl Operation for Give {
    type Input = GiveInput;
    type Output = GivePlan;
    const NAME: &'static str = "item.give";
    const SUMMARY: &'static str = "Plan a custom item grant without changing inventory";
    const DESCRIPTION: &'static str = "Validate the count and build one canonical stack for the specified recipient. No delivery occurs in any mode.";
    const CAPABILITY: &'static str = "content.write";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Give {
    async fn execute(&self, ctx: &Context, input: GiveInput) -> Result<GivePlan, ApiError> {
        if input.player.0.is_nil() {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Supply a recipient UUID",
            ));
        }
        query(ctx, input.release, move |items| {
            let stack = items
                .stack(input.id, input.count, &input.locale)
                .map_err(rejection)?;
            Ok(GivePlan {
                release: input.release,
                player: input.player,
                locale: input.locale,
                stack,
            })
        })
        .await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LookupInput {
    release: ReleaseId,
    locale: String,
    stack: ItemStack,
}

struct Lookup;

impl Operation for Lookup {
    type Input = LookupInput;
    type Output = RegisteredItem;
    const NAME: &'static str = "item.lookup";
    const SUMMARY: &'static str = "Validate a complete stack and identify its definition";
    const DESCRIPTION: &'static str = "Check the stack against the published release and locale before returning the registered item.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Lookup {
    async fn execute(&self, ctx: &Context, input: LookupInput) -> Result<RegisteredItem, ApiError> {
        query(ctx, input.release, move |items| {
            let stack = items
                .validate(&input.stack, &input.locale)
                .map_err(rejection)?;
            get(items, stack.custom_data.id)
        })
        .await
    }
}
