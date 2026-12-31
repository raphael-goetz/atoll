//! Registry wiring for Kraken. Authority always comes from the authenticated
//! context. The domain owns version checks, projection, review and publication.

use std::{
    collections::BTreeSet,
    marker::PhantomData,
    sync::{Arc, OnceLock},
};

use atoll_kraken::{
    Kraken, ProposedRelease, Verified,
    builtin::{NETWORK_SETTINGS, NetworkSettings},
    distribution::Grant,
    history::{Attribution, Reason},
    operations::{self as cms, Actor, Change, Prepared, Query},
};
use atoll_pack::host::PackHost;
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode};
use serde_json::Value;

use crate::{
    Context, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices,
};

pub(super) const READ: &str = "content.read";
#[cfg(unix)]
mod parts;
#[cfg(unix)]
pub use parts::PartContent;
pub(super) const EDIT: &str = "cms.write";
const REVIEW: &str = "cms.review";
const PUBLISH: &str = "content.publish";
const AUDIT: &str = "cms.audit";

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Kraken access denied")
}

fn unscoped() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "Select a network. This operation works on one network: send the scope \
         {\"network\":\"<network ID>\"} in the X-Atoll-Scope header, with --scope on \
         the command line, or choose the network in Studio. network.directory shows the IDs",
    )
    .with_guidance(crate::context::NETWORK_ADVICE)
}

pub(super) fn network(ctx: &Context) -> Result<atoll_types::NetworkId, ApiError> {
    let principal = &ctx.principal;
    let network = principal
        .scope
        .strip_prefix("network:")
        .ok_or_else(unscoped)?;
    if !matches!(
        principal.kind(),
        PrincipalKind::Agent | PrincipalKind::Staff | PrincipalKind::Api
    ) {
        return Err(denied());
    }
    network.parse().map_err(|_| denied())
}

/// Refuse a caller whose grant covers selected entries and fields only. An
/// answer about whole files, packs or games cannot honor such a grant.
pub(super) fn unrestricted(ctx: &Context) -> Result<(), ApiError> {
    if ctx.service::<Grant>().is_ok() {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Restricted content view",
        ));
    }
    Ok(())
}

pub(super) fn service(ctx: &Context) -> Result<Kraken, ApiError> {
    let network = network(ctx)?;
    let store = ctx.service::<WriteServices>()?.store.clone();
    let mut cms = Kraken::new(store.clone(), network)
        // Validation is a read, so it cannot assume the author's editing right.
        .with_binding_permissions(
            [EDIT, "rewards.settle"]
                .into_iter()
                .filter(|grant| ctx.principal.allows(grant)),
        );
    if let Ok(changes) = ctx.service::<crate::Changes>() {
        cms = cms.with_operations(changes.0.keys().map(ToString::to_string));
    }
    let ahead = ctx.service::<Ahead>().ok();
    if let Some(ahead) = ahead {
        cms = cms.with_verified(ahead.files.clone());
    }
    let packs = ahead.map(|ahead| ahead.packs.clone());
    Ok(cms.with_release_check(move |proposed| {
        check_routes(&store, network, proposed)?;
        crate::packs::review(&store, network, proposed, packs.as_deref())
    }))
}

/// What an operation found out before it took the only database writer. Every
/// other write waits for the writer, so nothing may compile a pack or hash the
/// files of a release while holding it. The preview that runs under the writer
/// gets the answers from here. A question that is not among them means that
/// somebody changed something in between, and the operation is refused.
#[derive(Clone, Default)]
struct Ahead {
    packs: Arc<crate::packs::Reviewed>,
    files: Arc<Verified>,
    failure: Option<ApiError>,
}

/// Run the preview of an operation outside the write transaction and keep its
/// answers for the one inside. Its preview must start with [ready].
pub(super) fn inspect_ahead<O: Mutation>(
    op: &O,
    ctx: &Context,
    input: &O::Input,
) -> Result<Context, ApiError> {
    let mut ahead = Ahead::default();
    let open = ctx.clone().with_service(ahead.clone());
    let store = &ctx.service::<WriteServices>()?.store;
    let result = store.read(|tx| Ok(op.preview(&open, input, tx).map(drop)?));
    // A repeated request gets its receipt although the change is done and can
    // not be previewed again. So the error waits for the preview.
    ahead.failure = result.err().map(ApiError::from);
    ahead.packs.close();
    ahead.files.close();
    Ok(ctx.clone().with_service(ahead))
}

/// The error of the preview before the write transaction, if it had one.
pub(super) fn ready(ctx: &Context) -> Result<(), ApiError> {
    match ctx.service::<Ahead>() {
        Ok(Ahead {
            failure: Some(error),
            ..
        }) => Err(error.clone()),
        _ => Ok(()),
    }
}

/// Refuse network settings that send players to a group that does not exist.
/// Only for routes that the draft adds or changes: a group can disappear after
/// the release, and that must not stop another edit or a restore.
fn check_routes(
    store: &atoll_store::Store,
    network: atoll_types::NetworkId,
    proposed: &ProposedRelease<'_>,
) -> Result<(), ApiError> {
    if proposed.restores.is_some() {
        return Ok(());
    }
    let settings: Vec<_> = proposed
        .content
        .values()
        .filter(|row| row.schema == NETWORK_SETTINGS)
        .collect();
    if settings.is_empty() {
        return Ok(());
    }
    let before = proposed
        .parent
        .map(|id| Kraken::new(store.clone(), network).release(id))
        .transpose()?;
    let groups = store.read(|tx| Ok(atoll_control::route_targets(tx, network)?))?;
    // The schema check reports a payload that does not decode.
    let routes = |digest| -> Result<_, ApiError> {
        let payload = store
            .blobs()
            .get(digest)
            .map_err(atoll_store::Error::from)?;
        Ok(serde_json::from_slice::<NetworkSettings>(&payload)
            .map(|settings| settings.routes)
            .unwrap_or_default())
    };
    for row in settings {
        let old = before
            .as_ref()
            .and_then(|release| release.content.get(&row.id));
        if old == Some(row) {
            continue;
        }
        let old = old.map(|old| routes(old.digest)).transpose()?;
        let old = old.unwrap_or_default();
        for (route, group) in &routes(row.digest)? {
            if old.get(route) != Some(group) && !groups.contains_key(group) {
                let mut error = ApiError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "{}: Route {route} names a group that does not exist in this network",
                        row.key
                    ),
                );
                error.details =
                    serde_json::json!({"id": row.id, "path": format!("/routes/{route}")});
                return Err(error);
            }
        }
    }
    Ok(())
}

pub(super) fn actor(ctx: &Context) -> Result<Actor, ApiError> {
    if ctx.service::<Grant>().is_ok() || !ctx.principal.allows(READ) {
        return Err(denied());
    }
    let p = &ctx.principal;
    Ok(Actor {
        account: p.id.parse().map_err(|_| denied())?,
        // Standalone MCP also accepts an API token. Never let a delegated
        // credential inherit the issuer's personal draft or solo review path.
        agent: if matches!(p.kind(), PrincipalKind::Agent | PrincipalKind::Api) {
            Some(p.credential().ok_or_else(denied)?)
        } else {
            None
        },
        staff: p.kind() == PrincipalKind::Staff,
    })
}

// A deployed server fetches its pinned release again at each start. A pack
// that was reused also needs the release it was built for, or restoring that
// content later would compile another one.
fn in_use(
    ctx: &Context,
    cms: Kraken,
    tx: &impl ReadTransaction,
    operation: &str,
) -> Result<Kraken, ApiError> {
    if operation == "kraken.consumer.list" {
        let servers =
            atoll_control::server_delivery(tx, network(ctx)?, atoll_types::Timestamp::now())?;
        return Ok(cms.with_server_delivery(servers));
    }
    if !matches!(
        operation,
        "kraken.retention.plan" | "kraken.retention.apply"
    ) {
        return Ok(cms);
    }
    let network = network(ctx)?;
    let used = atoll_control::used_releases(tx, network)?;
    let mut releases: BTreeSet<_> = used.into_keys().collect();
    releases.extend(crate::games::retained_releases(tx, network)?);
    // A record can outlive its part's active generation and all its servers.
    // Inspect these roots again under the writer when applying the plan.
    releases.extend(atoll_control::settlement::records::retained_releases(
        tx, network,
    )?);
    releases.extend(atoll_control::settlement::clock::retained_releases(
        tx, network,
    )?);
    let sources = PackHost::sources(tx, &ctx.principal.scope, &releases)?;
    releases.extend(sources);
    Ok(cms.with_releases_in_use(releases))
}

// A route is only an ID to its author. Name the group behind it, and warn when
// menus move nobody there, before a player finds out.
fn describe_routes(
    tx: &impl ReadTransaction,
    network: atoll_types::NetworkId,
    routes: &std::collections::BTreeMap<String, atoll_types::GroupId>,
    impact: &mut atoll_types::Impact,
) -> Result<(), ApiError> {
    if routes.is_empty() {
        return Ok(());
    }
    let groups = atoll_control::route_targets(tx, network)?;
    let mut rows = Vec::new();
    for (route, id) in routes {
        let target = groups.get(id);
        rows.push(serde_json::json!({"route": route, "group_id": id, "group": target}));
        match target {
            None => impact.warnings.push(format!(
                "Route {route} names a group that does not exist. Menus move nobody there."
            )),
            Some(group) if !atoll_control::takes_menu_transfers(group.kind) => {
                impact.warnings.push(format!(
                    "Route {route} leads to {}, a {:?} group. Menus move nobody there.",
                    group.name, group.kind
                ));
            }
            Some(group) => impact.warnings.push(format!(
                "Route {route} leads to {}, a {:?} group. Only servers in the environment {} can send players there.",
                group.name, group.kind, group.environment
            )),
        }
    }
    if let Some(changes) = impact.changes.as_object_mut() {
        changes.insert("routes".into(), rows.into());
    }
    Ok(())
}

struct Read<I>(PhantomData<fn() -> I>);
struct Write<I>(PhantomData<fn() -> I>);

impl<I: Query> ReadOperation for Read<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    async fn execute(&self, ctx: &Context, input: I) -> Result<I::Output, ApiError> {
        let cms = service(ctx)?;
        // The registry has checked the operation's own grant. The history
        // shows who changed what and when, but no content, so it needs no more.
        if Self::CAPABILITY != AUDIT && !ctx.principal.allows(READ) {
            return Err(denied());
        }
        let store = ctx.service::<WriteServices>()?.store.clone();
        let projection = ctx.service::<Grant>().ok().cloned();
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| {
                    let cms = in_use(&ctx, cms.clone(), tx, Self::NAME)?;
                    Ok(input.query(tx, &cms, projection.as_ref())?)
                })
                .map_err(Into::into)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Kraken reader stopped"))?
    }
}

// Use the exact state rechecked under the writer. New IDs and decision
// timestamps must not be generated a second time after consent is verified.
struct Decision<T>(OnceLock<Prepared<T>>);

impl<I: Change> Mutation for Write<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }
    fn related_grants(_: &I, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![READ.into()])
    }
    fn prepare(&self, ctx: &Context, input: &I) -> Result<Context, ApiError> {
        // Also protect the receipt fast path from a subsequently restricted view.
        actor(ctx)?;
        let ctx = if CHECKS_RELEASE.contains(&Self::NAME) {
            inspect_ahead(self, ctx, input)?
        } else {
            ctx.clone()
        };
        Ok(ctx.with_service(Decision::<I::Output>(OnceLock::new())))
    }
    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        ready(ctx)?;
        let cms = in_use(ctx, service(ctx)?, tx, Self::NAME)?;
        if let Some(candidate) = game_release::<I>(Self::NAME, input, &cms)? {
            crate::games::gate(ctx, tx, &cms, &candidate.manifest)?;
        }
        let mut prepared = input.preview(tx, &cms, actor(ctx)?)?;
        describe_routes(tx, network(ctx)?, &prepared.routes, &mut prepared.impact)?;
        let preview = Preview {
            observed: prepared.observed.clone(),
            impact: prepared.impact.clone(),
        };
        if let Ok(decision) = ctx.service::<Decision<I::Output>>() {
            decision
                .0
                .set(prepared)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Repeated Kraken preview"))?;
        }
        Ok(preview)
    }
    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<I::Output, ApiError> {
        let decision = ctx
            .service::<Decision<I::Output>>()?
            .0
            .get()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Missing Kraken preview"))?;
        let (plan, digest) = ctx.committing.as_ref().ok_or_else(denied)?;
        let actor = actor(ctx)?;
        let mut who = Attribution::account(actor.account);
        who.delegation = actor.agent;
        who.correlation = Some(ctx.request_id);
        who.reason = Reason::Plan(*plan);
        // Direct confirmations can be ephemeral. For durable approvals resolve
        // the proof against the same writer as the registry.
        let mut impact = decision.impact.clone();
        if matches!(Self::RISK, Risk::Destructive | Risk::Production) {
            impact.approvals.push("ops.production".into());
        }
        if !impact.approvals.is_empty() {
            let reviewer = match &ctx.approval {
                Some(approval) => approval.reviewer.id.clone(),
                None => {
                    crate::plans::verify_consent(ctx, tx, *plan, digest, Self::CAPABILITY, &impact)?
                        .ok_or_else(denied)?
                }
            };
            who.approvals
                .insert(reviewer.parse().map_err(|_| denied())?);
        }
        let cms = service(ctx)?;
        let output = decision.commit_audited(tx, &cms, Self::NAME, who)?;
        if Self::NAME == PUBLISH_DRAFT
            && let Some(candidate) = game_release::<I>(Self::NAME, &input, &cms)?
        {
            crate::games::note_publication(ctx, tx, &cms, &candidate.manifest)?;
        }
        Ok(output)
    }
}

const PUBLISH_DRAFT: &str = "kraken.release.publish";

/// Operations that compile a pack or compare the files of a release with their
/// digests.
const CHECKS_RELEASE: [&str; 6] = [
    "kraken.review.request",
    PUBLISH_DRAFT,
    "kraken.release.promote",
    "kraken.release.restore",
    "kraken.rollout.schedule",
    "kraken.rollout.finish",
];

/// The frozen candidate of an operation that brings one to players. Games in
/// it need a report for exactly their entries.
fn game_release<I: Change>(
    operation: &str,
    input: &I,
    cms: &Kraken,
) -> Result<Option<atoll_kraken::Candidate>, ApiError> {
    if !matches!(operation, PUBLISH_DRAFT | "kraken.rollout.schedule") {
        return Ok(None);
    }
    let Ok(digest) = serde_json::from_value(crate::encode(input)?["candidate"].clone()) else {
        return Ok(None);
    };
    // An unknown candidate is refused by the operation itself.
    Ok(cms.candidate(digest).ok())
}

macro_rules! contracts {
    ($($handler:ident, $register:ident, $domain:ident, $risk:ident {
        $($input:ident => $name:literal, $capability:ident, $summary:literal;)*
    })*) => {
        $($(
            impl Operation for $handler<cms::$input> {
                type Input = cms::$input;
                type Output = <cms::$input as $domain>::Output;
                const NAME: &'static str = concat!("kraken.", $name);
                const CAPABILITY: &'static str = $capability;
                const SUMMARY: &'static str = $summary;
                const DESCRIPTION: &'static str = concat!(
                    $summary,
                    ". Works on one network and needs its scope: X-Atoll-Scope header \
                     {\"network\":\"<ID from network.directory>\"}, or --scope with the same JSON on the command line."
                );
                const RISK: Risk = Risk::$risk;
                const IDEMPOTENT: bool = matches!(Self::RISK, Risk::Read);
            }
        )*)*
        pub(super) fn register(registry:&mut Registry)->Result<(),RegistrationError>{
            $($(registry.$register($handler::<cms::$input>(PhantomData))?;)*)*
            Ok(())
        }
    };
}

contracts! {
    Read, register_read, Query, Read {
        GetEnvironment => "environment.get", READ, "Inspect a deployment head, runtime profile and review policy";
        ListEnvironments => "environment.list", READ, "List the environments of a network with their review policies and current content releases";
        ListConsumers => "consumer.list", REVIEW, "Inspect the servers and proxies that follow an environment with the content release each one runs and its last rejection";
        ListDrafts => "draft.list", READ, "List proposals, authors, changed entries and review states in one environment";
        CheckSchema => "schema.check", READ, "Check a proposed definition against existing entries without registering it";
        ListSchemas => "schema.list", READ, "List schema IDs and versions in this network";
        GetSchema => "schema.get", READ, "Read an exact validation schema and editor metadata";
        DescribeSchema => "schema.describe", READ, "Describe editor fields, bindings, migrations and typed references";
        Search => "entry.search", READ, "Search visible entries by type, key, text and referenced ID";
        GetEntry => "entry.get", READ, "Read a visible entry by ID and optional exact revision";
        History => "entry.history", READ, "List an entry's revisions, newest first";
        GetDraft => "draft.get", READ, "Inspect attribution, assumptions, questions, target and review status";
        DraftEntry => "draft.entry", READ, "Inspect an entry and its dependencies in a proposed change";
        DraftDiff => "draft.diff", READ, "Page through changed keys, field paths and revision digests";
        PreviewDraft => "draft.preview", READ, "Render a proposed presentation for one locale and sample bindings";
        Submission => "draft.validate", READ, "Validate the draft graph, target and retained build outputs";
        Reviews => "review.list", READ, "Read comments and decisions across review rounds";
        GetRelease => "release.get", READ, "Read the authorized manifest of an immutable content release";
        ReleaseHistory => "release.history", READ, "List retained content releases of one environment, newest first";
        SemanticDiff => "release.diff", READ, "Compare a retained content release with another one or a draft, with bounded semantic detail";
        SemanticDiffSummary => "release.diff_summary", READ, "Count changes to fields, schemas, dependencies, assets and activation requirements";
        GetRollout => "rollout.get", READ, "Inspect a guarded rollout, its rejections and recovery, and when and why it ends by itself";
        AuditHistory => "history.audit", AUDIT, "Read redacted Kraken mutation evidence in reverse commit order";
        PlanRetention => "retention.plan", PUBLISH, "Inspect exact removals under a network retention policy";
    }
    Write, register_mutation, Change, Write {
        InstallBuiltins => "schema.install_builtins", REVIEW, "Install every missing built-in content type as staff. Installed types stay in place, and the answer names those that differ from this build";
        InstallPackSchemas => "schema.install_packs", REVIEW, "Install only the item, block, font, HUD, rig, mob, sound, scene and furniture types as staff. kraken.schema.install_builtins includes them";
        InstallInteractionSchemas => "schema.install_interactions", REVIEW, "Install only the menu, NPC and hologram types with the default action catalog as staff. kraken.schema.install_builtins includes them";
        InstallGameplaySchemas => "schema.install_gameplay", REVIEW, "Install only the game, map, kit, reward and network settings types as staff. kraken.schema.install_builtins includes them";
        RegisterSchema => "schema.register", REVIEW, "Register an immutable custom schema version as staff after checking all live entries";
        CreateDraft => "draft.create", EDIT, "Open an attributed draft with optional source, assumptions and questions";
        AddEntry => "draft.add", EDIT, "Stage a new entry against a registered schema and return its ID";
        PatchDraft => "draft.patch", EDIT, "Set or remove fields by JSON Pointer, or move an entry to a later schema version, and validate the resulting draft";
        RenameEntry => "draft.rename", EDIT, "Stage a key change while preserving the content ID";
        Tombstone => "draft.tombstone", EDIT, "Propose permanent retirement for confirmed publication";
        DiscardDraft => "draft.discard", EDIT, "Close your draft and retain the audit history";
        Restore => "entry.restore", EDIT, "Stage a prior payload as a forward revision in your draft";
        Submission => "review.request", EDIT, "Freeze the exact draft, dependencies and environment for review";
        Comment => "review.comment", REVIEW, "Append discussion on the current candidate without voting";
        Approve => "review.approve", REVIEW, "Record a staff vote on an exact submission";
        RequestChanges => "review.request_changes", REVIEW, "Block the submitted candidate and explain the required changes";
        ConfigureEnvironment => "environment.configure", PUBLISH, "Set how many approvals an environment needs before publication and whether authors may approve their own changes";
        Publish => "release.publish", PUBLISH, "Publish the approved candidate as a new content release as staff, with human confirmation for production or retirement";
        Promote => "release.promote", PUBLISH, "Submit a locked transfer for destination review as staff with confirmation for production";
        RestoreRelease => "release.restore", PUBLISH, "Submit retained pins for review as a new generation of the original environment";
        ScheduleRollout => "rollout.schedule", PUBLISH, "Gate an approved candidate and authorize automatic recovery to its verified parent";
        FinishRollout => "rollout.finish", PUBLISH, "Cancel an unpublished gate, withdraw a published release before its start time, or widen delivery of a successful or recovered release";
    }
    Write, register_mutation, Change, Destructive {
        ApplyRetention => "retention.apply", PUBLISH, "Reclaim the inspected history after rechecking all pins and consumer assignments";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Principal;

    #[test]
    fn every_operation_states_its_network_scope_and_a_call_without_it_explains_how()
    -> Result<(), RegistrationError> {
        let registry = Registry::standard()?;
        let mut seen = 0;
        for contract in registry.all_descriptors() {
            if contract.name.starts_with("kraken.") {
                seen += 1;
                assert!(
                    contract.description.contains("X-Atoll-Scope")
                        && contract.description.contains("--scope"),
                    "{}",
                    contract.name
                );
            }
        }
        assert!(seen > 40, "{seen}");
        let owner = Principal::new("owner", [READ]);
        let error = network(&Context::new(owner)).err();
        assert!(
            error.is_some_and(|e| e.message.starts_with("Select a network")
                && e.message.contains("X-Atoll-Scope")
                && e.message.contains("network.directory"))
        );
        Ok(())
    }
}
