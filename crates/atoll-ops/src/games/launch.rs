//! Open a tested publication to players. The draft and the development
//! deployment have no part in selecting what goes on the live servers.

use std::sync::OnceLock;

use atoll_control::{
    ArenaPlacement, BeginRollout, Change as _, CreateGroup, CreateTemplate, Group, GroupKind,
    GroupRef, ListEnvironments, ListGroups, ListTemplates, MAX_REPLICAS, Policy, Query as _,
    RolloutStatus,
    queues::{
        GetQueueSettings, InspectQueues, MatchInputs, QueueSettings, RoomPolicy, SetQueueSettings,
    },
};
use atoll_kraken::{
    Kraken,
    builtin::PlayerBounds,
    distribution::ReleaseTrial,
    operations::{GetRelease, Query as _},
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, NetworkId, ReleaseId, Timestamp, game::MAX_PLACES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Published, Record, Servers, conflict, consent,
    definition::{self, Definition},
    deploy, hash, lab, record, save,
    template::refuse,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, RegistrationError, Registry, Risk,
    WriteServices, control::boundary, kraken,
};

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LaunchInput {
    /// Key given to `game.scaffold`.
    key: String,
    /// Published release to open. Omit for the newest publication that Kraken has not withdrawn.
    #[serde(default)]
    release: Option<ReleaseId>,
    /// Waiting room settings within the published player bounds. A value that is
    /// left out stays as it is in the room, or is that of the game in a new room.
    #[serde(default)]
    room: Option<LaunchRoom>,
    /// Fixed replica count. Zero starts one server on demand. Omit to keep the policy or start one.
    #[serde(default)]
    replicas: Option<u32>,
    /// Requested secret names to grant to this revision. Omit to grant none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LaunchRoom {
    /// Players needed to start the countdown.
    #[serde(default)]
    minimum: Option<u32>,
    /// Seats in a round.
    #[serde(default)]
    capacity: Option<u32>,
    /// Seconds to wait after reaching the minimum. A full room starts immediately.
    #[serde(default, alias = "countdown")]
    countdown_seconds: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct LaunchOutput {
    /// Use this group as the destination of a transfer route.
    group_id: GroupId,
    /// Published release requested for new matches.
    release_id: ReleaseId,
    /// Waiting room address.
    host: String,
    /// Target template revision. Check game.get for rollout progress.
    revision: u64,
    /// Placement limits that currently prevent a sleeping arena from starting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked: Vec<String>,
}

struct Launch;

impl Operation for Launch {
    type Input = LaunchInput;
    type Output = LaunchOutput;
    const NAME: &'static str = "game.launch";
    const SUMMARY: &'static str = "Open a published game to players";
    const DESCRIPTION: &'static str = "Open a tested release in an arena group in the lobby's environment. Return its group ID for transfer routes. Later launches roll out to the same group while current matches finish. Choose an earlier published release to go back. The plan flags a release still on trial. Withdrawn releases cannot be opened.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

fn unpublished() -> ApiError {
    conflict("This game has no matching published release").with_guidance(
        "Run game.test and game.publish. Finish any required review before opening the game.",
    )
}

/// Open the same immutable game for a launch and for a lobby that leads to it.
/// A later content release can carry that game unchanged.
pub(super) fn publication<'a>(
    ctx: &Context,
    tx: &impl ReadTransaction,
    cms: &Kraken,
    known: &'a Record,
    key: &str,
    id: ReleaseId,
) -> Result<(&'a Published, definition::Rows), ApiError> {
    let request: GetRelease = deploy::input(json!({"release_id": id}))?;
    let release = request.query(tx, cms, None).map_err(|error| {
        if error.code == ErrorCode::NotFound {
            unpublished()
        } else {
            error
        }
    })?;
    let store = &ctx.service::<WriteServices>()?.store;
    let rows = definition::published_rows(store, key, &release)?;
    let digest = definition::definition_digest(&rows)?;
    let published = known
        .published
        .iter()
        .find(|p| p.release_id == id)
        .or_else(|| known.published.iter().find(|p| p.definition == digest))
        .filter(|p| p.definition == digest)
        .ok_or_else(unpublished)?;
    if let Some(pin) = &published.source_map {
        pin.authorize(ctx, tx)?;
    }
    Ok((published, rows))
}

pub(super) fn select_release(
    cms: &Kraken,
    tx: &impl ReadTransaction,
    known: &Record,
    requested: Option<ReleaseId>,
) -> Result<(ReleaseId, ReleaseTrial), ApiError> {
    if let Some(id) = requested {
        return match cms.release_trial(tx, id) {
            Ok(ReleaseTrial::Withdrawn) => Err(conflict("This release was withdrawn by Kraken")
                .with_guidance(
                    "Choose a different published release or run game.test and game.publish again.",
                )),
            Ok(trial) => Ok((id, trial)),
            Err(error) if error.code == ErrorCode::NotFound => Err(unpublished()),
            Err(error) => Err(error),
        };
    }
    // Only skip withdrawals. Missing evidence or a failed test on the newest
    // remaining publication must stop the launch instead of choosing another.
    for published in &known.published {
        let trial = cms.release_trial(tx, published.release_id)?;
        if trial != ReleaseTrial::Withdrawn {
            return Ok((published.release_id, trial));
        }
    }
    if known.published.is_empty() {
        return Err(unpublished());
    }
    Err(
        conflict("Every recorded publication of this game was withdrawn by Kraken")
            .with_guidance("Run game.test and game.publish before opening the game again."),
    )
}

/// Resolve only immutable rows. In particular, a new push may have changed
/// the capabilities or the scenario even if its component bytes are the same.
fn tested_release(
    ctx: &Context,
    tx: &impl ReadTransaction,
    known: &Record,
    input: &LaunchInput,
) -> Result<(ReleaseId, Definition, ReleaseTrial), ApiError> {
    let cms = kraken::service(ctx)?;
    let (id, trial) = select_release(&cms, tx, known, input.release)?;
    let (published, rows) = publication(ctx, tx, &cms, known, &input.key, id)?;
    let store = &ctx.service::<WriteServices>()?.store;
    let mut frozen = known.clone();
    frozen.component = published.component;
    frozen.source_map.clone_from(&published.source_map);
    frozen.pushed.clone_from(&published.pushed);
    frozen.seed = known.published_seed(published).unwrap_or(known.seed);
    let game = definition::resolve(
        tx,
        ctx,
        &cms,
        &frozen,
        &input.key,
        &rows,
        lab(ctx)?.runtime(),
    )?
    .map_err(|issues| refuse(&issues))?;
    let passed = known.report(game.digest).map_or(
        published.verified == Some(game.digest),
        super::Report::releasable,
    );
    if !passed || published.component != game.candidate.component {
        return Err(conflict("No passing test matches this release on the current server build")
            .with_guidance("Run game.test for these entries. If they changed, publish the tested game before opening it."));
    }
    if store.blobs().verify(game.candidate.component).is_err() {
        return Err(
            conflict("The published game component is missing or damaged")
                .with_guidance("Restore the component or push, test and publish a new build."),
        );
    }
    Ok((id, game, trial))
}

pub(super) fn lobby(groups: &[Group], selected: Option<GroupId>) -> Result<&Group, ApiError> {
    let mut lobbies = groups.iter().filter(|g| g.kind == GroupKind::Lobby);
    let configured = match selected {
        Some(id) => lobbies.find(|g| g.id == id),
        None => lobbies.clone().find(|g| g.name == "lobby").or_else(|| {
            let first = lobbies.next()?;
            lobbies
                .all(|g| g.environment == first.environment)
                .then_some(first)
        }),
    };
    configured.ok_or_else(|| {
        conflict("Choose the network's lobby before opening a game")
            .with_guidance("Create a lobby group and select it with queue.settings.set.")
    })
}

fn policy(replicas: u32) -> Result<Policy, ApiError> {
    if replicas > MAX_REPLICAS {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!("Choose between 0 and {MAX_REPLICAS} replicas"),
        ));
    }
    Ok(if replicas == 0 {
        Policy::ReadyBuffer { ready: 0, max: 1 }
    } else {
        Policy::Fixed { replicas }
    })
}

/// Players of a round in the release that the room was opened for. `None` if
/// Kraken no longer keeps it.
fn earlier_players(
    ctx: &Context,
    tx: &impl ReadTransaction,
    known: &Record,
    key: &str,
    release: Option<ReleaseId>,
) -> Result<Option<PlayerBounds>, ApiError> {
    let Some(release) = release else {
        return Ok(None);
    };
    let rows = match publication(ctx, tx, &kraken::service(ctx)?, known, key, release) {
        Ok((_, rows)) => rows,
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Conflict) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let entry = definition::content_id(&definition::content_key(key, "game")?);
    Ok(rows
        .get(&entry)
        .and_then(|row| serde_json::from_value(row.payload()["players"].clone()).ok()))
}

/// The players needed and the places of a room. A value that somebody chose
/// for the room stays. One that was the game's own follows the game.
fn kept_players(
    custom: Option<&LaunchRoom>,
    now: PlayerBounds,
    room: Option<&RoomPolicy>,
    earlier: Option<PlayerBounds>,
) -> (u32, u32) {
    let places = now.max.min(MAX_PLACES);
    let kept = room.map_or(places, |room| {
        if earlier.is_some_and(|earlier| room.capacity == earlier.max.min(MAX_PLACES)) {
            places
        } else {
            room.capacity.min(places).max(now.min)
        }
    });
    let capacity = custom.and_then(|r| r.capacity).unwrap_or(kept);
    let kept = room.map_or(now.min, |room| {
        if earlier.is_some_and(|earlier| room.minimum == earlier.min) {
            now.min
        } else {
            // Not `clamp`: a wrong capacity is refused later, not here.
            room.minimum.min(capacity).max(now.min)
        }
    });
    (custom.and_then(|r| r.minimum).unwrap_or(kept), capacity)
}

// Only the queue can admit another ticket. Once the roster freezes, the
// guest can only wait for the players already on their way to the arena.
pub(super) fn countdown(template: super::Template) -> u32 {
    match template {
        super::Template::GhostHouse => 5,
        _ => 2,
    }
}

fn waiting_room(
    input: &LaunchInput,
    template: super::Template,
    game: &Definition,
    group: GroupId,
    previous: Option<&RoomPolicy>,
    earlier: Option<PlayerBounds>,
) -> Result<RoomPolicy, ApiError> {
    let custom = input.room.as_ref();
    let (minimum, capacity) = kept_players(custom, game.players, previous, earlier);
    let countdown_seconds = custom
        .and_then(|r| r.countdown_seconds)
        .or_else(|| previous.map(|room| room.countdown_seconds))
        .unwrap_or_else(|| countdown(template));
    let shorten_at = previous
        .filter(|room| room.shorten_at != room.capacity)
        .map_or(capacity, |room| room.shorten_at.min(capacity).max(minimum));
    let short_seconds = previous.map_or(0, |room| room.short_seconds.min(countdown_seconds));
    if minimum < game.players.min
        || minimum > capacity
        || capacity > game.players.max
        || !(1..=MAX_PLACES).contains(&capacity)
        || countdown_seconds > 3600
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            format!(
                "Use {} to {} players, a minimum no higher than capacity and a countdown of 0 to 3600 seconds",
                game.players.min,
                game.players.max.min(MAX_PLACES)
            ),
        ));
    }
    let host = previous.map_or_else(
        || format!("play-{}.localhost", input.key.replace('_', "-")),
        |room| room.host.clone(),
    );
    // The guest assigns game teams. A single matchmaking team lets a
    // partial roster start and keeps parties together. Keep operator
    // choices on later launches, subject to the proxy's available inputs.
    let mut room = RoomPolicy {
        host,
        group,
        minimum,
        capacity,
        shorten_at,
        countdown_seconds,
        short_seconds,
        matchmaking: Some(deploy::input(json!({
            "revision": 1, "teams": 1, "team_size": capacity, "seed": game.candidate.seed,
            "friendly_fire": true, "prepare_seconds": 90, "round_seconds": 1800,
        }))?),
    };
    update_matchmaking(&mut room, previous, game.candidate.seed)?;
    Ok(room)
}

pub(super) fn development_room(
    previous: &RoomPolicy,
    players: PlayerBounds,
    earlier: Option<PlayerBounds>,
    seed: u64,
) -> Result<RoomPolicy, ApiError> {
    let mut room = previous.clone();
    (room.minimum, room.capacity) = kept_players(None, players, Some(previous), earlier);
    room.shorten_at = if previous.shorten_at == previous.capacity {
        room.capacity
    } else {
        previous.shorten_at.clamp(room.minimum, room.capacity)
    };
    update_matchmaking(&mut room, Some(previous), seed)?;
    Ok(room)
}

fn update_matchmaking(
    room: &mut RoomPolicy,
    previous: Option<&RoomPolicy>,
    seed: u64,
) -> Result<(), ApiError> {
    if let Some(old) = previous.and_then(|room| room.matchmaking.as_ref()) {
        let mut rules = old.clone();
        rules.seed = seed;
        if rules.teams == 1 {
            rules.team_size = room.capacity as u8;
        }
        if rules != *old {
            rules.revision = old
                .revision
                .checked_add(1)
                .ok_or_else(|| conflict("Waiting room revisions exhausted"))?;
        }
        room.matchmaking = Some(rules);
    }
    // A previous host may have supplied measurements. Check even when the
    // room is unchanged and no settings operation will run during apply.
    MatchInputs::default().check(room)?;
    Ok(())
}

/// Saved only on the context of this apply, after the registry rechecks
/// the plan under the writer. No second read can choose different inputs.
struct Opening {
    group: CreateGroup,
    placement: ArenaPlacement,
    release: ReleaseId,
    game: Definition,
    previous: Option<Group>,
    room: RoomPolicy,
    change: Option<SetQueueSettings>,
}

impl Mutation for Launch {
    fn normalized_input(input: &LaunchInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(
        input: &LaunchInput,
        _: &impl ReadTransaction,
    ) -> Result<Vec<String>, ApiError> {
        let mut grants = deploy::deployment_grants(&input.secrets);
        if input.replicas.is_some() {
            grants.push("network.scale".into());
        }
        Ok(grants)
    }

    fn prepare(&self, ctx: &Context, _: &LaunchInput) -> Result<Context, ApiError> {
        Ok(ctx.clone().with_service(OnceLock::<Opening>::new()))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &LaunchInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        deploy::authorize_secrets(ctx, &input.secrets)?;
        ctx.principal.authorize("maps.release", None)?;
        let network_id = super::network(ctx)?;
        let scope = boundary(ctx)?;
        let known = record(ctx, tx, network_id, &input.key)?;
        let (release, game, trial) = tested_release(ctx, tx, &known, input)?;
        deploy::authorize_map(ctx, tx, &game)?;
        deploy::check_secrets(&input.secrets, &game)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let mut warnings = Vec::new();
        if input.release.is_none()
            && known
                .published
                .first()
                .is_some_and(|p| p.release_id != release)
        {
            warnings.push(format!(
                "Kraken withdrew a newer publication. This plan opens release {release}."
            ));
        }
        let on_trial = trial == ReleaseTrial::OnTrial;
        if on_trial {
            warnings.push(format!(
                "Release {release} is still on trial in Kraken. If Kraken withdraws it, players cannot enter from the lobby. The room address still reaches servers running that release."
            ));
        }
        if game.packed && deploy::verified_pack(ctx, tx, &game, release)?.is_none() {
            warnings.push(
                "Publish the Java pack of this release for the game's artwork and sounds.".into(),
            );
        }
        if game.dynamic_light {
            atoll_control::check_lit_match(store, game.candidate.world)?;
        }
        let current = GetQueueSettings { network_id }.query(tx, scope)?;
        let groups: Vec<_> = ListGroups { network_id }
            .query(tx, scope)?
            .into_iter()
            .map(|row| row.group)
            .collect();
        let lobby = lobby(&groups, current.policy.lobby)?;
        let name = format!("play-{}", input.key);
        let id = CreateGroup::id_for(network_id, &name);
        let previous = groups.iter().find(|g| g.id == id);
        let templates = ListTemplates { network_id }.query(tx, scope)?;
        let template = templates.iter().find(|t| t.name == name);
        let previous_release = match (known.live, previous, template) {
            (None, None, None) => None,
            (Some(live), Some(group), Some(template))
                if live.group_id == id
                    && group.kind == GroupKind::Arena
                    && group.template_id == live.template_id
                    && template.id == live.template_id
                    && group.environment == lobby.environment =>
            {
                if group.rollout.as_ref().is_some_and(|r| {
                    r.running()
                        || (matches!(r.status, RolloutStatus::Halted | RolloutStatus::Restoring)
                            && !r.needs_game_launch())
                }) || group
                    .manual
                    .is_some_and(|m| m.expires_at > Timestamp::now())
                {
                    return Err(conflict(
                        "Finish the current rollout or manual override before launching again",
                    ));
                }
                if input.replicas.is_some() && group.counter.is_some() {
                    return Err(conflict("Omit replicas to keep this group's demand policy"));
                }
                if group.content.is_some() {
                    return Err(conflict("The live group follows a Kraken environment")
                        .with_guidance("Stop following it with group.content.set before pinning this game release."));
                }
                template
                    .revisions
                    .get(&group.revision)
                    .and_then(|m| m.content_release)
            }
            _ => {
                return Err(conflict(format!(
                    "The group or template {name} is unavailable in the lobby's environment"
                ))
                .with_guidance("Check the existing group, template and lobby in this network."));
            }
        };
        let policy = match (input.replicas, previous) {
            (None, Some(group)) => group.policy,
            (replicas, _) => policy(replicas.unwrap_or(1))?,
        };
        let old_room = current.policy.rooms.iter().find(|r| r.group == id);
        let earlier = earlier_players(ctx, tx, &known, &input.key, previous_release)?;
        let room = waiting_room(input, known.template, &game, id, old_room, earlier)?;
        let change = room_change(ctx, tx, network_id, &current, &room)?;
        let group = CreateGroup {
            network_id,
            name: name.clone(),
            environment: lobby.environment.clone(),
            kind: GroupKind::Arena,
            template_id: template
                .map_or_else(|| CreateTemplate::id_for(network_id, &name), |t| t.id),
            revision: template.map_or(1, |t| t.revisions.len() as u64 + 1),
            policy: Some(policy),
            dev_idle_seconds: None,
            placement: None,
            capacity: None,
            follow: None,
        };
        let manifest = deploy::planned_manifest(
            &game,
            "arena",
            &deploy::encode_guest(&game.guest)?,
            Some(release),
            &input.secrets,
        );
        let placement = group.arena_placement(tx, scope, Timestamp::now(), manifest)?;
        let startup = &placement.startup;
        if startup.before.replicas > 0 {
            warnings.push("The replacement starts beside the serving arena. Keep a port and memory free until current matches finish.".into());
        }
        if let Some(reason) = startup.blocked.first() {
            warnings.push(if placement.sleeping() {
                format!("This arena can stay asleep, but no node can start it when players join. {reason}.")
            } else {
                format!("The network cannot start all the servers for this launch. {reason}.")
            });
        }
        let recovery = match previous_release {
            None => "Remove the room in queue.settings.set and scale the group to zero to close it.".into(),
            Some(id) if kraken::service(ctx)?.release_trial(tx, id)? == ReleaseTrial::Withdrawn =>
                "Kraken withdrew the previous release. Run game.launch with a different published release to go back.".into(),
            Some(id) => format!("Run game.launch with release {id} to go back. Review the room and grant any needed secrets again."),
        };
        let mut approvals = consent(ctx);
        if (ListEnvironments { network_id })
            .query(tx, scope)?
            .iter()
            .any(|e| e.production && (e.name == lobby.environment || change.is_some()))
        {
            approvals.push("ops.production".into());
        }
        let preview = Preview {
            observed: json!({
                "known": hash(&known)?, "candidate": game.digest, "lobby": lobby.id,
                "previous": previous, "template_revisions": template.map(|t| t.revisions.len()),
                "queue_revision": current.revision, "release_id": release, "on_trial": on_trial,
                "placement": hash(startup)?,
            }),
            impact: Impact {
                resources: vec![
                    format!("game:{}", input.key),
                    network_id.to_string(),
                    id.to_string(),
                ],
                changes: json!({
                    "game": input.key, "name": known.name, "group": name, "group_id": id, "environment": lobby.environment,
                    "release_id": release, "on_trial": on_trial, "previous_release": previous_release,
                    "component": game.candidate.component, "world": game.candidate.world,
                    "dynamic_light": game.dynamic_light, "room": room, "previous_room": old_room,
                    "queue_depth": room.queue_depth(),
                    "placement": {
                        "demand": placement.target, "startup_target": startup.target,
                        "sleeping": placement.sleeping(), "blocked": startup.blocked,
                        "reasons": startup.placement,
                    },
                    "policy": policy, "replicas": match policy {
                        Policy::Fixed { replicas } => replicas,
                        Policy::ReadyBuffer { ready, .. } => ready,
                    },
                    "requested_secrets": game.guest.secrets, "secrets": input.secrets,
                }),
                approvals,
                warnings,
                recovery: vec![recovery],
                ..Impact::default()
            },
        };
        if let Ok(decision) = ctx.service::<OnceLock<Opening>>() {
            decision
                .set(Opening {
                    group,
                    placement,
                    release,
                    game,
                    previous: previous.cloned(),
                    room,
                    change,
                })
                .map_err(|_| conflict("This launch was already prepared"))?;
        }
        Ok(preview)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: LaunchInput,
        tx: &mut WriteTx,
    ) -> Result<LaunchOutput, ApiError> {
        crate::support::person_applies(ctx)?;
        let opening = ctx
            .service::<OnceLock<Opening>>()?
            .get()
            .ok_or_else(|| conflict("Plan the launch before applying it"))?;
        let placement = &opening.placement;
        if !placement.sleeping()
            && let Some(error) = placement.startup.placement_error()
        {
            return Err(error);
        }
        let network_id = opening.group.network_id;
        let scope = boundary(ctx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let time = Timestamp::now();
        let template_id = match &opening.previous {
            Some(group) => group.template_id,
            None => {
                CreateTemplate {
                    network_id,
                    name: opening.group.name.clone(),
                }
                .preview(tx, store, scope, time)?
                .commit(tx)?
                .id
            }
        };
        let game = &opening.game;
        let manifest = deploy::server_manifest(
            store,
            game,
            "arena",
            &deploy::encode_guest(&game.guest)?,
            Some(opening.release),
            &input.secrets,
        )?;
        let revision = deploy::publication(network_id, template_id, manifest, game)?
            .preview(tx, store, scope, time)?
            .commit(tx)?
            .template
            .revision;
        if template_id != opening.group.template_id || revision != opening.group.revision {
            return Err(conflict(
                "The arena template changed. Review the launch again.",
            ));
        }
        let group = match &opening.previous {
            None => opening.group.preview(tx, store, scope, time)?.commit(tx)?,
            Some(group) => BeginRollout {
                network_id,
                group_id: group.id,
                expected_revision: group.revision,
                revision,
                settings: deploy::settings(),
                following: None,
            }
            .preview_arena(
                tx,
                store,
                scope,
                time,
                input.replicas.and(opening.group.policy),
                opening.change.as_ref(),
            )?
            .commit(tx)?,
        };
        if opening.previous.is_none()
            && let Some(change) = &opening.change
        {
            change.preview(tx, store, scope, time)?.commit(tx)?;
        }
        // An empty rollout has no canary. Reserve its requested starts now,
        // so it cannot complete and then lose the only available placement.
        if opening.previous.is_some()
            && placement.startup.before.replicas == 0
            && placement.target > 0
        {
            GroupRef {
                network_id,
                group_id: group.id,
            }
            .preview(tx, store, scope, time)?
            .commit(tx)?;
        }
        let mut known = record(ctx, tx, network_id, &input.key)?;
        known.live = Some(Servers {
            template_id,
            group_id: group.id,
        });
        known.live_name = Some(known.name.clone());
        save(tx, network_id, &input.key, known)?;
        Ok(LaunchOutput {
            group_id: group.id,
            release_id: opening.release,
            host: opening.room.host.clone(),
            revision,
            blocked: placement.startup.blocked.clone(),
        })
    }
}

pub(super) fn room_change(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network_id: NetworkId,
    current: &QueueSettings,
    room: &RoomPolicy,
) -> Result<Option<SetQueueSettings>, ApiError> {
    let mut policy = current.policy.clone();
    if let Some(old) = policy.rooms.iter_mut().find(|r| r.group == room.group) {
        if old == room {
            return Ok(None);
        }
        old.clone_from(room);
    } else {
        if policy.rooms.iter().any(|r| r.host == room.host) {
            return Err(
                conflict(format!("A waiting room already uses {}", room.host))
                    .with_guidance("Change its host in queue settings or choose another game key."),
            );
        }
        policy.rooms.push(room.clone());
    }
    policy.validate()?;
    InspectQueues { network_id }
        .query(tx, boundary(ctx)?)?
        .check_destinations(&current.policy, &policy)?;
    Ok(Some(SetQueueSettings {
        network_id,
        expected_revision: current.revision,
        policy,
    }))
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Launch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_launch_keeps_what_somebody_chose_for_the_room() {
        let players = |min, max| PlayerBounds { min, max };
        let room = |minimum, capacity| RoomPolicy {
            matchmaking: None,
            host: "play-hill.localhost".into(),
            group: GroupId::generate(),
            minimum,
            shorten_at: capacity,
            capacity,
            countdown_seconds: 2,
            short_seconds: 0,
        };
        let kept = |now, room: &RoomPolicy, earlier| kept_players(None, now, Some(room), earlier);
        let same = Some(players(2, 8));
        assert_eq!(kept_players(None, players(2, 8), None, None), (2, 8));
        assert_eq!(kept(players(2, 8), &room(3, 6), same), (3, 6));
        // The game's own numbers follow the game, chosen ones stay.
        assert_eq!(kept(players(1, 12), &room(2, 8), same), (1, 12));
        assert_eq!(kept(players(1, 12), &room(3, 6), same), (3, 6));
        // Without the earlier release nobody knows which one it is.
        assert_eq!(kept(players(1, 12), &room(2, 8), None), (2, 8));
        // Neither may leave the bounds of the new version.
        assert_eq!(kept(players(4, 5), &room(3, 6), same), (4, 5));
        assert_eq!(kept(players(2, 40), &room(2, 8), same), (2, 16));
        let named = LaunchRoom {
            minimum: None,
            capacity: Some(4),
            countdown_seconds: None,
        };
        let chosen = room(6, 8);
        assert_eq!(
            kept_players(Some(&named), players(2, 8), Some(&chosen), same),
            (4, 4)
        );
    }
}
