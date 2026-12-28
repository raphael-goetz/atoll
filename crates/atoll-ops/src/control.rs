//! Management operations and scoped node contracts. Hosts install
//! these alongside the identity catalog, using the existing [WriteServices].

mod join;

pub use join::{Friends, JavaListener};

use std::{collections::BTreeMap, marker::PhantomData, sync::OnceLock};

use atoll_control::{self as domain, Boundary, Change, Prepared, Query};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{ApiError, ErrorCode, GroupId, Timestamp};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use crate::actors::{self, Request as Actor};
use crate::{
    Call, Context, Mode, Mutation, Operation, Plan, Preview, PrincipalKind, ReadOperation,
    RegistrationError, Registry, Risk, WriteServices,
};

/// Node polling operation and grant.
pub const NODE_ASSIGNMENTS: &str = "node.assignments";
/// Node reporting operation and grant.
pub const NODE_REPORT: &str = "node.report";
/// Node telemetry operation, protected by the reporting grant.
pub const NODE_HEARTBEAT: &str = "node.heartbeat";
/// One-time activation using the pre-authorized bootstrap credential.
pub const NODE_ENROLL: &str = "node.enroll";
/// Fetch an assignment's verified direct artifact pin.
pub const NODE_ARTIFACT: &str = "node.artifact";
/// Fetch only the named credentials of a preparing generation.
pub const NODE_SECRETS: &str = "node.secrets";

/// Submit sealed game round records of an assignment, protected by the reporting grant.
pub const NODE_RESULTS: &str = "node.results";

/// Approve an operation for menu clicks. The registry hands it the facts about
/// every registered change.
pub const MENU_ACTIONS_APPROVE: &str = "menu.actions.approve";

/// Hand over menu clicks and read the values that menus show, protected by
/// the polling grant.
pub const NODE_LIVE: &str = "node.live";

/// Only the native world graph assigned to the requesting arena generation.
pub const NODE_MAP: &str = "node.map";

/// Run one pass for the installation that owns the store. A protected
/// step waits for staff approval. Each other change uses the same reviewed
/// plan and transactional audit path as a manual advance.
pub async fn advance_rollouts(
    registry: &Registry,
    ctx: &Context,
) -> Result<BTreeMap<GroupId, ApiError>, ApiError> {
    if ctx.principal.kind() != PrincipalKind::Local || boundary(ctx)? != Boundary::Installation {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Local controller required",
        ));
    }
    ctx.principal.authorize("network.write", None)?;
    let store = ctx.service::<WriteServices>()?.store.clone();
    let pending = tokio::task::spawn_blocking(move || {
        store.read(|tx| Ok(domain::pending_rollouts(tx, &store, Timestamp::now())?))
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Rollout worker stopped"))??;
    let mut errors = BTreeMap::new();
    for (group, request) in pending {
        let advance = async {
            let name = Write::<domain::AdvanceRollout>::NAME;
            let mut call = Call {
                input: crate::encode(request?)?,
                mode: Mode::Plan,
                plan_id: None,
            };
            let plan: Plan =
                serde_json::from_value(registry.dispatch(&ctx.fresh(), name, call.clone()).await?)
                    .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid rollout plan"))?;
            call.mode = Mode::Apply;
            call.plan_id = Some(plan.plan_id);
            registry.dispatch(&ctx.fresh(), name, call).await
        };
        if let Err(error) = advance.await {
            errors.insert(group, error);
        }
    }
    Ok(errors)
}

struct ArenaMap;

impl Operation for ArenaMap {
    type Input = domain::FetchArtifact;
    type Output = Vec<String>;
    const NAME: &'static str = NODE_MAP;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str =
        "Fetch the assigned native arena snapshot as bounded base64 objects";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ArenaMap {
    async fn execute(&self, ctx: &Context, input: Self::Input) -> Result<Vec<String>, ApiError> {
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            Ok(input
                .arena_objects(&store, scope)?
                .into_iter()
                .map(|bytes| STANDARD.encode(bytes))
                .collect())
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Map export worker stopped"))?
    }
}

struct Artifact;

impl Operation for Artifact {
    type Input = domain::FetchArtifact;
    type Output = String;
    const NAME: &'static str = NODE_ARTIFACT;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str = "Fetch a verified assignment artifact as base64";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Artifact {
    async fn execute(&self, ctx: &Context, input: Self::Input) -> Result<String, ApiError> {
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            // A direct pin, or an output of the pinned content release.
            let (manifest, pinned) = store.read(|tx| {
                let manifest = input.assigned(tx, scope)?;
                let pinned = manifest.retained_blobs().any(|pin| pin == input.digest)
                    || (manifest.distro == "dev" && input.is_reload_pin(tx, scope)?);
                Ok((manifest, pinned))
            })?;
            if !pinned
                && !match manifest.content_release {
                    // A failed lookup is an error of its own, not a refusal.
                    Some(release) => {
                        crate::follow::content_pin(&store, input.network_id, release, input.digest)?
                    }
                    None => false,
                }
            {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Resource outside the authorized boundary",
                ));
            }
            Ok(STANDARD.encode(input.read_blob(&store)?))
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Artifact worker stopped"))?
    }
}

pub(crate) fn boundary(ctx: &Context) -> Result<Boundary, ApiError> {
    let principal = &ctx.principal;
    let denied = || {
        ApiError::new(ErrorCode::Forbidden, "Unsupported control-plane scope").with_guidance(
            "Select a network or a group, or no scope for the whole installation. Namespaces do not hold servers.",
        )
    };
    let scope = principal.scope.as_str();
    if principal.kind() == PrincipalKind::Node {
        let id = scope.strip_prefix("network:").ok_or_else(denied)?;
        return Ok(Boundary::Node(
            id.parse().map_err(|_| denied())?,
            principal.credential().ok_or_else(denied)?,
        ));
    }
    if matches!(
        principal.kind(),
        PrincipalKind::Server | PrincipalKind::Anonymous
    ) {
        return Err(denied());
    }
    if scope == "local" {
        Ok(Boundary::Installation)
    } else if let Some(id) = scope.strip_prefix("network:") {
        Ok(Boundary::Network(id.parse().map_err(|_| denied())?))
    } else if let Some(id) = scope.strip_prefix("group:") {
        Ok(Boundary::Group(id.parse().map_err(|_| denied())?))
    } else {
        Err(denied())
    }
}

/// A write or scale grant alone does not grant node.list. Only the local
/// content follower needs the full error to record for network readers.
pub(crate) fn placement_access(ctx: &Context, tx: &WriteTx, mut error: ApiError) -> ApiError {
    if error.message.starts_with("Placement blocked:") {
        let follower = ctx.principal.kind() == PrincipalKind::Local
            && ctx.agent_surface().is_none()
            && ctx.service::<domain::FollowStep>().is_ok();
        if !follower && ctx.principal.authorize("network.read", Some(tx)).is_err() {
            domain::hide_placement_details(&mut error.message);
        }
    }
    error
}

/// A template revision with a component lets it run on every server of its
/// groups, so a person decides about it. The installation's own process, which
/// has no credential, only repeats what a person decided: it publishes the
/// component of a serving revision again with a newer content release.
pub(crate) fn component_consent(ctx: &Context) -> Option<String> {
    let installation = ctx.principal.kind() == PrincipalKind::Local
        && ctx.principal.credential().is_none()
        && ctx.agent_surface().is_none();
    crate::support::person_consent(ctx).filter(|_| !installation)
}

struct Read<I>(PhantomData<fn() -> I>);
struct Write<I>(PhantomData<fn() -> I>);

impl<I: Query> ReadOperation for Read<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    async fn execute(&self, ctx: &Context, input: I) -> Result<I::Output, ApiError> {
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(input.query(tx, scope)?))
                .map_err(Into::into)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Control worker stopped"))?
    }
}

// One slot per apply attempt. The registry calls preview under the writer
// before checking the digest and approval. Reuse that exact decision, so an
// expiry cannot change the actions between approval and staging.
struct Decision<T>(OnceLock<Prepared<T>>);

impl<I: Change + serde::Serialize> Mutation for Write<I>
where
    Self: Operation<Input = I, Output = I::Output>,
{
    const REPORTED: &'static [&'static str] = I::REPORTED;

    fn review_rules(
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let mut related_grants = Vec::new();
        if matches!(Self::NAME, "scene.play" | "scene.stop") {
            related_grants.push("players.read".into());
        }
        if !input.secret_grants(tx, boundary(ctx)?)?.is_empty() {
            related_grants.push("secrets.manage".into());
        }
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
        })
    }

    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        let value = crate::encode(input)?;
        // The runtime shares this queue with typed grants. Reserve their
        // prefix after the same slash and whitespace normalization as the
        // queue, so only the operations with their own checks can submit one.
        if Self::NAME == crate::instances::CONSOLE
            && let Some(line) = value["command"].as_str()
            && let Ok(command) = atoll_types::instances::console_command(line)
        {
            let first = command.split_whitespace().next();
            if first == Some(crate::item_delivery::PREFIX) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Use item.deliver to queue a custom item grant",
                ));
            }
            if first == Some(crate::furniture_live::PREFIX.trim_end()) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Use furniture.remove to remove furniture",
                ));
            }
            if first == Some(crate::scene_live::PREFIX.trim_end()) {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "Use scene.play or scene.stop to control a viewer's scene",
                ));
            }
        }
        Ok(value)
    }

    fn prepare(&self, ctx: &Context, input: &I) -> Result<Context, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let scope = boundary(ctx)?;
        if Self::NAME == "template.publish"
            && let Ok(step) = ctx.service::<domain::FollowStep>()
            && step.manifest.distro == "lobby"
        {
            // An inherited binding belongs to the serving group, so an
            // ordinary template preview cannot warm this selection. Repeat
            // the follower's read after any delay between plan and apply.
            // A saved receipt still takes precedence over a stale step.
            let _ = store.read(|tx| {
                input.preview_follow(tx, store, scope, Timestamp::now(), step)?;
                Ok(())
            });
        } else {
            input.prepare_apply(store, scope);
        }
        Ok(ctx
            .clone()
            .with_service(Decision::<I::Output>(OnceLock::new())))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        // Check before looking up any seat, including on dry runs. The
        // registry also checks related grants under the writer on apply.
        if matches!(Self::NAME, "scene.play" | "scene.stop") {
            ctx.principal.authorize("players.read", None)?;
        }
        let store = &ctx.service::<WriteServices>()?.store;
        let scope = boundary(ctx)?;
        let now = Timestamp::now();
        let mut prepared = if Self::NAME == "template.publish"
            && let Ok(step) = ctx.service::<domain::FollowStep>()
        {
            input.preview_follow(tx, store, scope, now, step)?
        } else {
            input.preview(tx, store, scope, now)?
        };
        let mut preview = Preview {
            observed: prepared.observed.clone(),
            impact: prepared.impact.clone(),
        };
        let grants = input.secret_grants(tx, boundary(ctx)?)?;
        if !grants.is_empty() {
            ctx.principal.authorize("secrets.manage", None)?;
            // A rollout can bind a revision before it schedules any starts.
            if preview.impact.changes.get("manifest").is_none() {
                preview.impact.changes["secrets"] = serde_json::json!(grants);
            }
        }
        prepared.check_writer_secrets(|network, grant| {
            crate::secrets::require_names(tx, network, grant)
        })?;
        if input.component() || !grants.is_empty() {
            preview.impact.approvals.extend(component_consent(ctx));
        }
        if I::PERSON {
            preview
                .impact
                .approvals
                .extend(crate::support::person_consent(ctx));
        }
        if let Ok(decision) = ctx.service::<Decision<I::Output>>() {
            decision
                .0
                .set(prepared)
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Repeated control decision"))?;
        }
        Ok(preview)
    }

    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<I::Output, ApiError> {
        if I::PERSON || input.component() || !input.secret_grants(tx, boundary(ctx)?)?.is_empty() {
            crate::support::person_applies(ctx)?;
        }
        let output = ctx
            .service::<Decision<I::Output>>()?
            .0
            .get()
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Missing control decision"))?
            .commit(tx)?;
        if Self::NAME == crate::environments::CREATE {
            crate::environments::created(tx, crate::encode(input)?)?;
        }
        Ok(output)
    }
}

macro_rules! contracts {
    ($($handler:ident, $register:ident, $domain:ident, idempotent = $idempotent:literal {
        $($input:ty => $name:expr, $capability:expr, $risk:ident, $summary:literal;)*
    })*) => {
        $($(
            impl Operation for $handler<$input> {
                type Input = $input;
                type Output = <$input as $domain>::Output;
                const NAME: &'static str = $name;
                const CAPABILITY: &'static str = $capability;
                const SUMMARY: &'static str = $summary;
                const DESCRIPTION: &'static str = $summary;
                const RISK: Risk = Risk::$risk;
                const IDEMPOTENT: bool = $idempotent;
            }
        )*)*

        /// Install the control plane on a host with a transactional audit sink.
        pub fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
            registry.register_read(join::Join)?;
            registry.register_read(Artifact)?;
            registry.register_read_hidden(crate::secrets::Bootstrap, None)?;
            registry.register_read(ArenaMap)?;
            crate::follow::register(registry)?;
            $($(registry.$register($handler::<$input>(PhantomData))?;)*)*
            crate::instances::register(registry)?;
            Ok(())
        }
    };
}

contracts! {
    Read, register_read, Query, idempotent = true {
        domain::ListNetworks => "network.list", "network.read", Read, "List visible network budgets";
        domain::ListEnvironments => "environment.list", "network.read", Read, "List deployment environments";
        domain::ListNodes => "node.list", "network.read", Read, "List hosts, capacity and placement eligibility";
        domain::NodeHealth => "node.health", "network.read", Read, "Inspect recent host and process health samples";
        domain::ListTemplates => "template.list", "network.read", Read, "List retained template revisions and their pins";
        domain::ListGroups => "group.list", "network.read", Read, "List groups and scaling policies in a network";
        domain::GroupRef => "group.get", "network.read", Read, "Inspect a group and its scaling policy";
        domain::scaling::ScalingPlan => "group.scaling.plan", "network.read", Read, "Inspect demand, warm capacity, target reasons, actions and estimated cost without applying changes";
        domain::ListInstances => "instance.list", "network.read", Read, "Inspect placements, lifecycle history and live server reports including player counts";
        domain::DevTarget => "dev.profile.get", "dev.debug", Read, "Read the current or last tick profile, game build and command result of a development session";
        domain::GetRoutingPolicy => "routing.policy.get", "network.read", Read, "Read the active routing rules and revision for a network";
        domain::RoutingHistory => "routing.policy.history", "network.read", Read, "List published routing revisions, newest first";
        domain::ValidateRoutingPolicy => "routing.policy.validate", "network.read", Read, "Compile proposed routing rules and report field errors without publishing";
        domain::SimulateRoute => "routing.simulate", "network.read", Read, "Explain a join or move against the current directory without changing counters, tickets or reservations";
        domain::queues::InspectQueues => "queue.inspect", "network.read", Read, "Inspect redacted tickets, queue positions, countdowns and locked rosters";
        domain::queues::GetQueueSettings => "queue.settings.get", "network.read", Read, "Read admission priority rules, grace periods and waiting room settings";
        domain::InspectReservations => "reservation.inspect", "network.read", Read, "Inspect network seat counts, reservation states and admission availability";
        domain::GetReservationLimits => "reservation.limits.get", "network.read", Read, "Read global seat limits, expiry windows and their revision";
        domain::ListGameResults => "game.results.list", "players.read", Read, "List durable game round results, winners, placements and statistic changes, newest first";
        domain::ListGameBests => "game.results.best", "players.read", Read, "Each player's best round total of one game statistic, such as a fastest run time, from durable round results";
        domain::Poll => NODE_ASSIGNMENTS, NODE_ASSIGNMENTS, Read, "Poll the enrolled node's current assignments";
    }
    Write, register_mutation, Change, idempotent = true {
        domain::SetNetworkResources => "network.resources.set", "network.write", Write, "Set the network's CPU and memory budget and headroom while keeping all server reservations";
        domain::SetNodeResources => "node.resources.set", "network.write", Write, "Set a node's CPU and memory capacity and headroom while keeping all server reservations";
        domain::PublishRoutingPolicy => "routing.policy.publish", "network.write", Write, "Publish validated routing rules if the active revision still matches";
        domain::queues::SetQueueSettings => "queue.settings.set", "network.write", Write, "Publish admission priority rules and waiting rooms at the reviewed revision";
        domain::SetContentPolicy => "group.content.set", "network.write", Write, "Follow the current release of a Kraken environment, or clear the policy to keep each revision's own pin";
        domain::SetReservationLimits => "reservation.limits.set", "network.write", Write, "Set network participant, spectator and connection limits and expiry windows at the reviewed revision";
    }
    Write, register_mutation, Change, idempotent = false {
        domain::CreateNetwork => "network.create", "network.write", Write, "Create a network and set its process budget";
        domain::CreateEnvironment => "environment.create", "network.write", Write, "Add a deployment environment";
        domain::RegisterNode => "node.register", "network.write", Write, "Bind a node credential to a host and reserve headroom";
        domain::Enroll => NODE_ENROLL, NODE_REPORT, Write, "Activate a pre-authorized node identity once";
        domain::SetNodePorts => "node.ports.set", "network.write", Write, "Replace the port ranges a node may assign to game servers, keeping the ports of running instances";
        domain::CordonNode => "node.cordon", "network.write", Write, "Disable or restore new placements on a node";
        domain::CreateTemplate => "template.create", "network.write", Write, "Create an empty process template";
        domain::PublishTemplate => "template.publish", "network.write", Write, "Verify dependencies and publish an immutable revision";
        domain::CreateGroup => "group.create", "network.write", Write, "Create a group and reserve its initial placements";
        domain::BeginCanary => "group.deploy.begin", "network.write", Write, "Stage one isolated read-only lobby revision alongside the serving generation";
        domain::FinishCanary<true> => "group.deploy.promote", "network.write", Write, "Admit a verified lobby revision and drain its empty predecessor";
        domain::FinishCanary<false> => "group.deploy.cancel", "network.write", Write, "Cancel an isolated lobby revision and retain the original serving pin";
        crate::follow::blocks::BeginRollout => "group.rollout.begin", "network.write", Write, "Plan and start a canary-first rolling upgrade of every replica to another retained revision";
        domain::AdvanceRollout => "group.rollout.advance", "network.write", Write, "Check health gates, drain replaced replicas, start the next batch or roll back on a failed gate";
        domain::RollbackRollout => "group.rollout.rollback", "network.write", Write, "Roll back a rollout. For a halted world upgrade, replace the worlds with their recorded checkpoints and start the previous template";
        domain::ScaleGroup => "group.scale", "network.scale", Write, "Change fixed demand or set an expiring override";
        domain::scaling::SetScalingPolicy => "group.scaling.set", "network.scale", Write, "Replace the scaling policy, counter, schedule and warm pool for one group";
        domain::GroupRef => "group.reconcile", "network.scale", Write, "Reconcile current observations, policy and override expiry";
        domain::CreateMatch => "arena.match.create", "network.scale", Write, "Open an empty match in a managed arena";
        domain::DevOverlay => "dev.overlay.set", "dev.debug", Write, "Show or clear debug outlines and server statistics for one connected viewer";
        domain::StartProfile => "dev.profile.start", "dev.debug", Write, "Measure tick phases and world systems for up to 60 seconds on a development server";
        domain::DevTarget => "dev.profile.stop", "dev.debug", Write, "Stop sampling and retain the development profile until the next capture";
        domain::UpdateMatch<false> => "arena.match.reset", "network.scale", Destructive, "Disconnect the round and reset a match to its template";
        domain::UpdateMatch<true> => "arena.match.close", "network.scale", Destructive, "Disconnect the round and free its arena slot";
        domain::AssignMatchGame => "arena.match.game", "network.scale", Write, "Run a staged game build in one arena match from its next safe point";
        domain::Shutdown<false> => "instance.drain", "network.scale", Write, "Withdraw a generation from admission and finish its work";
        domain::Shutdown<true> => "instance.stop", "network.scale", Destructive, "Request shutdown of one generation without changing group policy";
        atoll_types::instances::ConsoleCommand => crate::instances::CONSOLE, crate::instances::CONSOLE_GRANT, Write, "Queue one console command for a running generation, at most five per instance in ten seconds";
        Actor<actors::Spawn> => "actor.spawn", crate::instances::CONSOLE_GRANT, Write, "Queue a released rig at a fixed position under an unused actor number on a running instance";
        Actor<actors::Play> => "actor.play", crate::instances::CONSOLE_GRANT, Write, "Queue a transition to a named clip on a running actor";
        Actor<actors::Stop> => "actor.stop", crate::instances::CONSOLE_GRANT, Write, "Queue a transition back to the actor's bind pose";
        Actor<actors::Remove> => "actor.remove", crate::instances::CONSOLE_GRANT, Write, "Queue removal of the actor and all its displays on this generation";
        crate::mob_live::Request<crate::mob_live::Spawn> => "mob.spawn", crate::instances::CONSOLE_GRANT, Write, "Queue a released mob with its health, goals and hitboxes at a position on a running instance";
        crate::mob_live::Request<crate::mob_live::Clear> => "mob.clear", crate::instances::CONSOLE_GRANT, Destructive, "Queue the final removal of all mobs, or of one kind, without drops on this generation";
        crate::furniture_live::Remove => "furniture.remove", crate::furniture_live::GRANT, Destructive, "Queue the removal of one placed piece of furniture, or of every piece of one kind, on this generation. A person has to confirm it. An owner who is on this server and not in creative mode gets the item back";
        crate::hud_live::Request<crate::hud_live::Show> => "hud.show", crate::instances::CONSOLE_GRANT, Write, "Queue a released HUD for an online player on a running instance under a caller-selected slot. Refuses a player who is not on that instance. The answer means queued, not shown: instance.logs has a later rejection";
        crate::hud_live::Request<crate::hud_live::Clear> => "hud.clear", crate::instances::CONSOLE_GRANT, Write, "Queue removal of one or all HUDs shown with hud.show for an online player. Refuses a player who is not on that instance. The answer means queued, not shown: instance.logs has a later rejection";
        crate::menu_live::Request<crate::menu_live::Open> => "menu.open", crate::instances::CONSOLE_GRANT, Write, "Queue opening a released menu page for an online player on a running instance. Refuses a player who is not on that instance. The answer means queued, not shown: instance.logs has a later rejection";
        crate::menu_live::Request<crate::menu_live::Close> => "menu.close", crate::instances::CONSOLE_GRANT, Write, "Queue closing the menu an online player has open. Refuses a player who is not on that instance. The answer means queued, not shown: instance.logs has a later rejection";
        crate::scene_live::Request<crate::scene_live::Play> => "scene.play", crate::instances::CONSOLE_GRANT, Write, "Queue a private scene from the instance's release for one to four online viewers. Replaces each viewer's current scene. Check instance.logs for a later rejection";
        crate::scene_live::Request<crate::scene_live::Stop> => "scene.stop", crate::instances::CONSOLE_GRANT, Write, "Queue an end to the current scene for one to four online viewers on one instance. Viewers without a scene are unaffected";
        domain::Report => NODE_REPORT, NODE_REPORT, Write, "Acknowledge one lifecycle transition for this node's assignment";
        domain::HeartbeatRequest => NODE_HEARTBEAT, NODE_REPORT, Write, "Report health for this node and its current assignments";
        domain::ReportResults => NODE_RESULTS, NODE_REPORT, Write, "Store sealed game round records of this node's arena assignment once per key";
    }
}
