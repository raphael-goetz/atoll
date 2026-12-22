//! Registry adapter. Network, linked participant and live investigation proof
//! are provided by authentication and the trusted host, never by query data.

use atoll_chat::{
    config,
    evidence::{History, Investigation},
    filter::CompiledFilter,
    privacy,
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp,
    chat::{
        Change, Configuration, Configure, DeliveryRecord, Evidence, MessageId, ParticipantView,
        Retention,
        filter::{Action, FilterSet},
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, encode,
};

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Chat access denied")
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(denied)
}

fn staff(ctx: &Context) -> Result<AccountId, ApiError> {
    if !matches!(
        ctx.principal.kind(),
        PrincipalKind::Staff | PrincipalKind::Api | PrincipalKind::Agent
    ) {
        return Err(denied());
    }
    ctx.principal.id.parse().map_err(|_| denied())
}

pub(super) fn audit_target(name: &str, input: &Value) -> Option<String> {
    if !name.starts_with("chat.evidence.") {
        return None;
    }
    let id = input.get("id")?.as_str()?.parse::<MessageId>().ok()?;
    let mut hash = blake3::Hasher::new();
    hash.update(&id.into_ulid().to_bytes());
    if name == "chat.evidence.investigate" {
        let case_id = input.get("case_id")?.as_str()?.parse::<CaseId>().ok()?;
        hash.update(&case_id.into_ulid().to_bytes());
    }
    Some(hash.finalize().to_hex().to_string())
}

struct Update;

impl Operation for Update {
    type Input = Configure;
    type Output = u64;
    const NAME: &'static str = "chat.config.update";
    const SUMMARY: &'static str = "Publish a chat filter, channel or retention change";
    const DESCRIPTION: &'static str = "Validate all routes and limits. Requires human confirmation and the current revision. Private capture also requires evidence authority.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "network.write";
    const IDEMPOTENT: bool = true;
}

fn capture(input: &Configure) -> bool {
    matches!(&input.change, Change::Channel(c) if matches!(c.retention, Retention::Private(Some(_))))
}

impl Mutation for Update {
    const HUMAN_CONFIRMATION: bool = true;

    fn normalized_input(input: &Configure, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn related_grants(
        input: &Configure,
        _: &impl ReadTransaction,
    ) -> Result<Vec<String>, ApiError> {
        Ok(if capture(input) {
            vec!["moderation.evidence".into()]
        } else {
            vec![]
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Configure,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        staff(ctx)?;
        if capture(input) && !ctx.principal.allows("moderation.evidence") {
            return Err(denied());
        }
        let next = config::propose(tx, network(ctx)?, input)?;
        Ok(Preview {
            observed: json!(input.expected_revision),
            impact: Impact {
                changes: json!({"revision":next.revision, "proposal":input.change}),
                resources: vec!["chat.configuration".into()],
                warnings: if capture(input) {
                    vec!["Private capture retains delivered variants and held text for scoped review.".into()]
                } else {
                    vec![]
                },
                recovery: vec!["Publish a corrective revision. Changing a buffer's limits clears its contents.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Configure, tx: &mut WriteTx) -> Result<u64, ApiError> {
        config::commit(tx, network(ctx)?, &input)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetConfig {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Version {
    name: String,
    revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Evaluate {
    profile: FilterSet,
    text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    #[schemars(range(min = 1, max = 100))]
    limit: u16,
}

/// The attached history, after dropping every player erased by now. The
/// listener does the same on its next refresh.
fn history(ctx: &Context, network: NetworkId) -> Result<&History, ApiError> {
    let history = ctx.service::<History>()?;
    let store = &ctx.service::<WriteServices>()?.store;
    let erased = store.read(|tx| Ok(privacy::erased(tx, network)?))?;
    history.forget(network, &erased)?;
    Ok(history)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Lookup {
    id: MessageId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaseLookup {
    id: MessageId,
    case_id: CaseId,
}

macro_rules! query {
    ($op:ident, $name:literal, $grant:literal, $summary:literal, $input:ty, $output:ty,
     |$ctx:ident, $network:ident, $args:ident| $body:block) => {
        struct $op;
        impl Operation for $op {
            type Input = $input;
            type Output = $output;
            const NAME: &'static str = $name;
            const CAPABILITY: &'static str = $grant;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }

        impl ReadOperation for $op {
            async fn execute(&self, ctx: &Context, $args: $input) -> Result<$output, ApiError> {
                // Refuse to release any result without the registry's audit path.
                ctx.service::<WriteServices>()?;
                let $network = network(ctx)?;
                let $ctx = ctx.clone();
                tokio::task::spawn_blocking(move || $body)
                    .await
                    .map_err(|_| ApiError::new(ErrorCode::Internal, "Chat worker stopped"))?
            }
        }
    };
}

query!(
    Get,
    "chat.config.get",
    "network.write",
    "Inspect active chat filters and channels",
    GetConfig,
    Configuration,
    |ctx, network, _input| {
        staff(&ctx)?;
        ctx.service::<WriteServices>()?
            .store
            .read(|tx| Ok(config::load(tx, network)?))
            .map_err(Into::into)
    }
);

query!(
    GetVersion,
    "chat.filter.get",
    "network.write",
    "Inspect an immutable filter revision referenced by a delivery record",
    Version,
    FilterSet,
    |ctx, network, input| {
        staff(&ctx)?;
        ctx.service::<WriteServices>()?
            .store
            .read(|tx| Ok(config::version(tx, network, input.name, input.revision)?))
            .map_err(Into::into)
    }
);

query!(
    DryRun,
    "chat.filter.evaluate",
    "network.write",
    "Evaluate a proposed filter without dispatch, capture or quota changes",
    Evaluate,
    Action,
    |ctx, _network, input| {
        staff(&ctx)?;
        CompiledFilter::compile(&input.profile)
            .and_then(|filter| filter.evaluate(&input.text))
            .map(|evaluation| evaluation.action)
            .map_err(|error| ApiError::new(ErrorCode::InvalidInput, error.to_string()))
    }
);

query!(
    Records,
    "chat.delivery.list",
    "moderation.evidence",
    "List recent public delivery outcomes without message bodies",
    List,
    Vec<DeliveryRecord>,
    |ctx, network, input| {
        staff(&ctx)?;
        history(&ctx, network)?.records(network, input.limit, Timestamp::now())
    }
);

query!(
    Public,
    "chat.evidence.public",
    "moderation.evidence",
    "Inspect a public message and confirmed delivery variants",
    Lookup,
    Evidence,
    |ctx, network, input| {
        staff(&ctx)?;
        history(&ctx, network)?.public(network, input.id, Timestamp::now())
    }
);

query!(
    Investigate,
    "chat.evidence.investigate",
    "moderation.evidence",
    "Read one private capture under a live case grant",
    CaseLookup,
    Evidence,
    |ctx, network, input| {
        if ctx.principal.kind() != PrincipalKind::Staff {
            return Err(denied());
        }
        let grant = ctx.service::<Investigation>().map_err(|_| denied())?;
        history(&ctx, network)?.investigate(
            network,
            staff(&ctx)?,
            input.case_id,
            input.id,
            grant,
            Timestamp::now(),
        )
    }
);

query!(
    Participant,
    "chat.evidence.mine",
    "privacy.export",
    "Read a private message as its authenticated participant",
    Lookup,
    ParticipantView,
    |ctx, network, input| {
        let principal = &ctx.principal;
        if principal.kind() != PrincipalKind::Local
            || principal.credential().is_none()
            || !principal.policy_revision().starts_with("link-v1/")
        {
            return Err(denied());
        }
        let participant = principal.id.parse().map_err(|_| denied())?;
        history(&ctx, network)?.participant(network, participant, input.id, Timestamp::now())
    }
);

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Update)?;
    registry.register_read(Get)?;
    registry.register_read(GetVersion)?;
    registry.register_read(DryRun)?;
    registry.register_read(Records)?;
    registry.register_read(Public)?;
    registry.register_read(Investigate)?;
    registry.register_read(Participant)
}
