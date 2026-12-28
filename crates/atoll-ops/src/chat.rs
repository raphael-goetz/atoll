//! Chat operations. Network, linked participant and live investigation proof
//! are provided by authentication and the trusted host, never by query data.

use atoll_chat::{
    config,
    evidence::{History, Investigation},
    filter::CompiledFilter,
    privacy,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, InstanceId, NetworkId, Timestamp,
    chat::{
        Change, Configuration, Configure, DeliveryRecord, Evidence, MessageId, ParticipantView,
        Retention,
        filter::{Action, FilterSet, Matcher},
    },
    players::PlayerRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, context::needs_network, encode, social,
};

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Chat access denied")
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| needs_network(denied(), &ctx.principal))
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

fn private_allowed(tx: &impl ReadTransaction) -> Result<bool, ApiError> {
    Ok(tx
        .get(crate::privacy::POLICY, &())?
        .is_none_or(|row| row.value.private_messages != 0))
}

fn check_capture(tx: &impl ReadTransaction, input: &Configure) -> Result<(), ApiError> {
    if capture(input) && !private_allowed(tx)? {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Private capture is disabled in retention settings",
        ));
    }
    Ok(())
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
        check_capture(tx, input)?;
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
        check_capture(tx, &input)?;
        let network = network(ctx)?;
        let before = match &input.change {
            Change::Filter { name, rules } if rules.iter().any(|r| r.action == Action::Allow) => {
                config::load(tx, network)?.filters.into_iter().find(|f| {
                    f.name == *name
                        && f.rules != *rules
                        && f.rules.iter().any(|r| r.action != Action::Allow)
                })
            }
            _ => None,
        };
        let revision = config::commit(tx, network, &input)?;
        if let Some(old) = before {
            // The commit just validated and stored this successor.
            let new = config::version(tx, network, old.name.clone(), old.revision + 1)?;
            if overrides_filter(&old, &new) {
                atoll_store::insights::record(
                    tx,
                    network,
                    (Self::NAME, revision),
                    Timestamp::now(),
                    atoll_store::insights::Fact::FilterOverride,
                )?;
            }
        }
        Ok(revision)
    }
}

// Count a publication only when an explicit exception demonstrates a change.
// Each valid matcher matches its own literal after folding. Running that text
// through the new filter therefore cannot return the no-match default. Earlier
// rules still win, and a comparison over budget proves nothing.
fn overrides_filter(old: &FilterSet, new: &FilterSet) -> bool {
    let (Ok(before), Ok(after)) = (CompiledFilter::compile(old), CompiledFilter::compile(new))
    else {
        return false;
    };
    new.rules
        .iter()
        .filter(|rule| rule.action == Action::Allow)
        .any(|rule| {
            let text = match &rule.matcher {
                Matcher::Exact(text) | Matcher::Pattern(text) | Matcher::Fuzzy { text, .. } => text,
            };
            before
                .evaluate(text)
                .is_ok_and(|r| r.action != Action::Allow)
                && after
                    .evaluate(text)
                    .is_ok_and(|r| r.action == Action::Allow)
        })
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

fn private_history(ctx: &Context, network: NetworkId) -> Result<&History, ApiError> {
    let history = history(ctx, network)?;
    let store = &ctx.service::<WriteServices>()?.store;
    // A listener can miss both a disable and a later opt-in. Do not serve
    // its old buffer until it has applied the newer revision.
    let revision = history.revision(network)?;
    if !store
        .read(|tx| Ok(private_allowed(tx)? && config::load(tx, network)?.revision == revision))?
    {
        return Err(denied());
    }
    Ok(history)
}

// A disable, erasure or expiry can race with the first snapshot. Check the
// current listener and message again before release.
fn current_private<'a>(
    ctx: &'a Context,
    tx: &impl ReadTransaction,
) -> Result<(NetworkId, &'a History), ApiError> {
    let network = network(ctx)?;
    let history = ctx.service::<History>()?;
    if !private_allowed(tx)? || config::load(tx, network)?.revision != history.revision(network)? {
        return Err(denied());
    }
    history.forget(network, &privacy::erased(tx, network)?)?;
    Ok((network, history))
}

fn investigation_check(selected: &Evidence) -> crate::ReadCheck {
    let record = selected.dispatch.record.clone();
    let displayed = selected.dispatch.displayed.clone();
    std::sync::Arc::new(move |ctx, tx| {
        let (network, history) = current_private(ctx, tx)?;
        let grant = ctx.service::<Investigation>().map_err(|_| denied())?;
        let live = history.investigate(
            network,
            staff(ctx)?,
            grant.case_id,
            record.id,
            grant,
            Timestamp::now(),
        )?;
        if live.dispatch.record != record || live.dispatch.displayed != displayed {
            return Err(denied());
        }
        Ok(())
    })
}

fn participant_check(selected: &ParticipantView) -> crate::ReadCheck {
    let id = selected.id;
    let displays = selected.displays.clone();
    std::sync::Arc::new(move |ctx, tx| {
        let (network, history) = current_private(ctx, tx)?;
        let participant = ctx.principal.id.parse().map_err(|_| denied())?;
        let live = history.participant(network, participant, id, Timestamp::now())?;
        if live.displays != displays {
            return Err(denied());
        }
        Ok(())
    })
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
     |$ctx:ident, $network:ident, $args:ident| $body:block $(, $check:ident)?) => {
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
            $(
                fn read_check(output: &Self::Output) -> Option<crate::ReadCheck> {
                    Some($check(output))
                }
            )?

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
        let mut evidence = history(&ctx, network)?.public(network, input.id, Timestamp::now())?;
        // The count of deliveries and every sealed copy stay complete.
        if !social::acts(&ctx) {
            let store = &ctx.service::<WriteServices>()?.store;
            let hidden = store.read(|tx| Ok(hidden(tx, network, &evidence)?))?;
            for shown in &mut evidence.dispatch.displayed {
                shown.recipients.retain(|player| !hidden.contains(player));
            }
        }
        Ok(evidence)
    },
    recipients_check
);

fn hidden(
    tx: &impl ReadTransaction,
    network: NetworkId,
    evidence: &Evidence,
) -> Result<BTreeSet<PlayerRef>, ApiError> {
    let mut hidden = BTreeSet::new();
    for player in evidence
        .dispatch
        .displayed
        .iter()
        .flat_map(|shown| &shown.recipients)
    {
        if atoll_social::concealed(tx, network, *player)? {
            hidden.insert(*player);
        }
    }
    Ok(hidden)
}

/// Refuse an answer if somebody in it was hidden after it was read.
fn recipients_check(evidence: &Evidence) -> crate::ReadCheck {
    let evidence = evidence.clone();
    Arc::new(move |ctx, tx| {
        let acts = social::ACTING
            .iter()
            .any(|grant| ctx.principal.allows_in(grant, tx));
        if acts || hidden(tx, network(ctx)?, &evidence)?.is_empty() {
            return Ok(());
        }
        Err(ApiError::new(
            ErrorCode::Conflict,
            "A recipient was hidden meanwhile. Read the message again.",
        ))
    })
}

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
        private_history(&ctx, network)?.investigate(
            network,
            staff(&ctx)?,
            input.case_id,
            input.id,
            grant,
            Timestamp::now(),
        )
    },
    investigation_check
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
        private_history(&ctx, network)?.participant(
            network,
            participant,
            input.id,
            Timestamp::now(),
        )
    },
    participant_check
);

/// Capability for reading the live public chat stream.
pub const STREAM_GRANT: &str = "moderation.chat";
/// Operation name of the staff chat stream, also its live subscription.
pub const STREAM: &str = "chat.stream";

/// Where a sender currently plays. The identity host implements it from the
/// session authority, so the stream can filter and label by server.
pub trait Locator: Send + Sync + 'static {
    /// Current backend of the player's live session, if any.
    fn backend(
        tx: &impl ReadTransaction,
        network: NetworkId,
        player: PlayerRef,
    ) -> Result<Option<InstanceId>, ApiError>;
}

/// Staff stream query. Resume with the previous page's `next`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StreamQuery {
    /// Exclusive cursor. Zero starts at the oldest retained message.
    #[serde(default)]
    pub after: u64,
    /// Page size.
    #[schemars(range(min = 1, max = 100))]
    pub limit: u16,
    /// Only this channel. It must be a channel with public retention.
    #[serde(default)]
    pub channel: Option<String>,
    /// Only senders whose live session is on this server.
    #[serde(default)]
    pub server: Option<InstanceId>,
    /// Only this sender.
    #[serde(default)]
    pub player: Option<PlayerRef>,
}

/// One approved public message.
#[derive(Serialize, JsonSchema)]
pub struct StreamMessage {
    /// Resume after this cursor.
    pub cursor: u64,
    /// Source reference for evidence and reports.
    pub id: MessageId,
    /// Capture time.
    pub at: Timestamp,
    /// Opaque sender reference.
    pub sender: PlayerRef,
    /// Canonical channel.
    pub channel: String,
    /// Distinct approved texts as delivered. Never held or withheld text.
    pub texts: Vec<String>,
    /// Sender's current server at read time, if online.
    pub server: Option<InstanceId>,
}

/// A page of the stream.
#[derive(Serialize, JsonSchema)]
pub struct StreamPage {
    /// Matching messages, oldest first.
    pub messages: Vec<StreamMessage>,
    /// Cursor for the next request, also past skipped messages. Lower than
    /// the requested one when the history started over.
    pub next: u64,
    /// Messages after the requested cursor are missing: they expired, or the
    /// host restarted and this page starts at the oldest message it has.
    pub gap: bool,
}

struct Stream<L>(std::marker::PhantomData<L>);

impl<L: Locator> Operation for Stream<L> {
    type Input = StreamQuery;
    type Output = StreamPage;
    const NAME: &'static str = STREAM;
    const SUMMARY: &'static str = "Follow approved public chat with a resumable cursor";
    const DESCRIPTION: &'static str = "Approved public messages after a cursor, filtered by channel, server and sender. Access is checked on every page and every live delivery; a revoked grant cannot resume from a saved cursor. The audit records the read, never the bodies.";
    const CAPABILITY: &'static str = STREAM_GRANT;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl<L: Locator> ReadOperation for Stream<L> {
    async fn execute(&self, ctx: &Context, input: StreamQuery) -> Result<StreamPage, ApiError> {
        if ctx.principal.kind() != PrincipalKind::Staff {
            return Err(denied());
        }
        let store = ctx.service::<WriteServices>()?.store.clone();
        let history = ctx.service::<History>()?.clone();
        let network = network(ctx)?;
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(stream::<L>(tx, &history, network, input)?))
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Chat worker stopped"))?
    }
}

fn stream<L: Locator>(
    tx: &impl ReadTransaction,
    history: &History,
    network: NetworkId,
    input: StreamQuery,
) -> Result<StreamPage, ApiError> {
    if !(1..=100).contains(&input.limit) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Supply a limit from 1 to 100",
        ));
    }
    // Per-channel check on the server: only channels with public retention
    // reach this stream. Private captures stay behind a case grant.
    let config = config::load(tx, network)?;
    let public: BTreeSet<String> = config
        .channels
        .iter()
        .filter(|c| c.retention == Retention::Public)
        .map(|c| c.name.clone())
        .collect();
    if let Some(channel) = &input.channel
        && !public.contains(channel)
    {
        return Err(denied());
    }
    let mut located = BTreeMap::new();
    let mut locate = |sender: PlayerRef| -> Result<Option<InstanceId>, ApiError> {
        if let Some(found) = located.get(&sender) {
            return Ok(*found);
        }
        let found = L::backend(tx, network, sender)?;
        located.insert(sender, found);
        Ok(found)
    };
    let mut failure = None;
    history.forget(network, &privacy::erased(tx, network)?)?;
    let page = history.public_since(
        network,
        input.after,
        usize::from(input.limit),
        |record| {
            if !public.contains(&record.channel)
                || input.channel.as_ref().is_some_and(|c| *c != record.channel)
                || input.player.is_some_and(|p| p != record.sender)
            {
                return false;
            }
            match input.server {
                None => true,
                Some(server) => match locate(record.sender) {
                    Ok(found) => found == Some(server),
                    Err(error) => {
                        failure.get_or_insert(error);
                        false
                    }
                },
            }
        },
        Timestamp::now(),
    )?;
    if let Some(error) = failure {
        return Err(error);
    }
    let messages = page
        .items
        .into_iter()
        .map(|item| {
            Ok(StreamMessage {
                cursor: item.cursor,
                id: item.record.id,
                at: item.record.at,
                sender: item.record.sender,
                server: locate(item.record.sender)?,
                channel: item.record.channel,
                texts: item.texts,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(StreamPage {
        messages,
        next: page.next,
        gap: page.gap,
    })
}

/// Install the staff chat stream with the host's session locator.
pub fn register_stream<L: Locator>(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Stream::<L>(std::marker::PhantomData))
}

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
