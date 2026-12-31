//! From a tested build to a development server, to a release, and back.

use std::collections::BTreeSet;

use atoll_control::queues::{GetQueueSettings, InspectQueues, QueueSettings, SetQueueSettings};
use atoll_control::{
    BeginRollout, CanaryLimits, Capacity, Change as _, CreateGroup, CreateTemplate, Group,
    GroupKind, GroupRef, ListEnvironments, Manifest, Policy, PublishMapTemplate, PublishTemplate,
    Query as _, ResourceProfile, Resources, RolloutSettings, WorldPolicy,
};
use atoll_kraken::{
    DraftId, DraftStatus,
    operations::{
        Change as _, GetEnvironment, GetRelease, Publish as PublishDraft, Query as _, Submission,
    },
};
use atoll_pack::{
    compiler::{PackManifest, Target},
    host::{HostError, PackHost},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, ReleaseId, TemplateId, Timestamp};
use atoll_world::{MapSelector, MapSource, Roster};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{
    Build, GuestManifest, Level, MAX_BUILDS, Record, Servers, conflict, consent,
    definition::{Definition, gate, note_publication, resolve},
    dev_name, hash, lab,
    operations::{GameRef, attribution, current, open_draft},
    record, save,
    template::refuse,
    trial::Report,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, RegistrationError, Registry, Risk,
    WriteServices,
    control::boundary,
    kraken::{self, EDIT, READ},
};

/// Environment of the game's servers.
const ENVIRONMENT: &str = "dev";
/// Connections of one game server. A rollout keeps the capacity of a group,
/// so it does not follow the number of seats.
const CONNECTIONS: u32 = 24;

/// One disposable match on a local node. The node sets the distro from the
/// manifest, preserving the arena profile of deployments made before dev.
const CONFIG: &str = r#"[server]
april_fools = false
view_distance = 4
simulation_distance = 2

[server.arena]
matches = 1
pinned_radius = 1

[server.forwarding]
secret_file = "forwarding.secret"
trusted_proxies = ["localhost"]
"#;

pub(super) fn settings() -> RolloutSettings {
    RolloutSettings {
        canary: 1,
        batch: 1,
        limits: CanaryLimits {
            max_startup_seconds: 60,
            max_tick_ns: 50_000_000,
            max_rss_bytes: 1 << 30,
            min_tps_milli: 15_000,
        },
        max_disconnects: None,
        migration: None,
    }
}

fn now(
    ctx: &Context,
    tx: &impl ReadTransaction,
    key: &str,
    known: &Record,
) -> Result<Definition, ApiError> {
    let cms = kraken::service(ctx)?;
    let rows = current(ctx, tx, &cms, key, known)?;
    resolve(tx, ctx, &cms, known, key, &rows, lab(ctx)?.runtime())?
        .map_err(|issues| refuse(&issues))
}

fn source(definition: &Definition) -> Result<MapSource, ApiError> {
    Ok(MapSource {
        map: parse(&definition.map.0)?,
        selector: MapSelector::Release(parse(&definition.map.1)?),
    })
}

/// Check the exact release and its compiled registry before admitting a kit.
/// An optional bundle can be absent while testing an unpublished game.
pub(super) fn content(
    ctx: &Context,
    tx: &impl ReadTransaction,
    now: &Definition,
) -> Result<Option<ReleaseId>, ApiError> {
    if now.items.is_empty() && now.resources.is_empty() {
        return Ok(None);
    }
    let cms = kraken::service(ctx)?;
    let environment: GetEnvironment = input(json!({"environment": ENVIRONMENT}))?;
    let release = environment.query(tx, &cms, None)?.active;
    let missing = |id| {
        conflict(format!(
            "Kit item {id} is missing or different in the dev release"
        ))
        .with_guidance("Publish this item, build and publish its Java pack, then deploy again.")
    };
    let Some(id) = release else {
        return now
            .items
            .keys()
            .next()
            .map_or(Ok(None), |id| Err(missing(*id)));
    };
    let request: GetRelease = input(json!({"release_id": id}))?;
    let published = request.query(tx, &cms, None)?;
    if now.items.is_empty()
        && now.resources.iter().any(|(key, digest)| {
            published
                .content
                .get(key)
                .is_none_or(|row| row.tombstone || row.digest != *digest)
        })
    {
        return Ok(None);
    }
    for (item, digest) in &now.items {
        if !published.content.get(item).is_some_and(|row| {
            !row.tombstone && row.schema == atoll_kraken::builtin::ITEM && row.digest == *digest
        }) {
            return Err(missing(*item));
        }
    }
    verified_pack(ctx, tx, now, id)
}

pub(super) fn verified_pack(
    ctx: &Context,
    tx: &impl ReadTransaction,
    now: &Definition,
    id: ReleaseId,
) -> Result<Option<ReleaseId>, ApiError> {
    let build = match PackHost::inspect(tx, &ctx.principal.scope, id, Target::Java26_4_1) {
        Ok((build, true)) => build,
        Ok((_, false)) | Err(HostError::NotFound) if now.items.is_empty() => return Ok(None),
        Ok((_, false)) | Err(HostError::NotFound) => {
            return Err(
                conflict("The kit needs the Java pack of this release").with_guidance(
                    "Run pack.build and pack.publish for the release, then deploy again.",
                ),
            );
        }
        Err(error) => return Err(error.into()),
    };
    let store = &ctx.service::<WriteServices>()?.store;
    let invalid = || conflict("Cannot verify the kit items in the published Java pack");
    let read = |hash| store.blobs().get(hash).map_err(|_| invalid());
    let manifest: PackManifest =
        serde_json::from_slice(&read(build.manifest)?).map_err(|_| invalid())?;
    let registry = manifest
        .item_registry(&read(build.registry)?)
        .map_err(|_| invalid())?;
    for item in now.items.keys() {
        if registry.get(*item).is_none() {
            return Err(conflict(format!(
                "The published Java pack for release {id} is missing kit item {item}"
            ))
            .with_guidance(
                "Build and publish a Java pack that includes this item, then try again.",
            ));
        }
    }
    Ok(Some(id))
}

// Publishing a game template is a map release action, including when a
// reload retains the pushed guest as a new immutable template revision.
pub(super) fn for_release(
    ctx: &Context,
    tx: &impl ReadTransaction,
    key: &str,
    known: &Record,
) -> Result<Definition, ApiError> {
    ctx.principal.authorize("maps.release", None)?;
    let definition = now(ctx, tx, key, known)?;
    authorize_map(ctx, tx, &definition)?;
    Ok(definition)
}

pub(super) fn authorize_map(
    ctx: &Context,
    tx: &impl ReadTransaction,
    definition: &Definition,
) -> Result<(), ApiError> {
    let p = &ctx.principal;
    let maps = atoll_world::MapStore::new(ctx.service::<WriteServices>()?.store.clone());
    source(definition)?.authorize(&maps, tx, &p.scope, &p.id, atoll_world::MapAction::Release)?;
    Ok(())
}

/// Whether a test started the build that the game has. A component from
/// somewhere else starts too, so that alone is not enough.
fn starts(report: &Report) -> bool {
    report.reached(Level::Build) && report.reached(Level::Startup)
}

fn started(known: &Record, now: &Definition) -> Result<(), ApiError> {
    if known.report(now.digest).is_some_and(starts) {
        return Ok(());
    }
    Err(conflict("The newest test did not start exactly this build")
        .with_guidance("Run game.test, then deploy again."))
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeployInput {
    /// Key given to `game.scaffold`.
    key: String,
    /// Secret names to grant to this revision in dev. Each must be requested
    /// by the build. Omit to grant none, even on a replacement deployment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
}

struct Deploy;

pub(super) fn deployment_grants(secrets: &[String]) -> Vec<String> {
    let mut grants = vec![READ.into(), "maps.read".into(), "maps.release".into()];
    if !secrets.is_empty() {
        grants.push("secrets.manage".into());
    }
    grants
}

pub(super) fn authorize_secrets(ctx: &Context, secrets: &[String]) -> Result<(), ApiError> {
    if !secrets.is_empty() && !ctx.principal.allows("secrets.manage") {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Granting credentials to a game requires secrets.manage",
        ));
    }
    Ok(())
}

pub(super) fn check_secrets(secrets: &[String], now: &Definition) -> Result<(), ApiError> {
    let mut grants = BTreeSet::new();
    if secrets.len() > now.guest.secrets.len()
        || secrets
            .iter()
            .any(|name| !now.guest.secrets.contains(name) || !grants.insert(name))
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Grant only names requested by this game and name each once",
        ));
    }
    Ok(())
}

struct FirstRoom {
    current: QueueSettings,
    room: Value,
    production: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct DevRoom {
    players: atoll_kraken::builtin::PlayerBounds,
    seed: u64,
}

impl From<&Definition> for DevRoom {
    fn from(game: &Definition) -> Self {
        Self {
            players: game.players,
            seed: game.candidate.seed,
        }
    }
}

struct RoomUpdate {
    room: atoll_control::queues::RoomPolicy,
    change: SetQueueSettings,
    production: bool,
}

fn room_update(
    ctx: &Context,
    tx: &impl ReadTransaction,
    known: &Record,
    group: Option<&Group>,
    requested: Option<DevRoom>,
) -> Result<Option<RoomUpdate>, ApiError> {
    let (Some(group), Some(next)) = (group, requested) else {
        return Ok(None);
    };
    if known.template != super::Template::GhostHouse {
        return Ok(None);
    }
    let network_id = kraken::network(ctx)?;
    let scope = boundary(ctx)?;
    let current = GetQueueSettings { network_id }.query(tx, scope)?;
    let Some(previous) = current.policy.rooms.iter().find(|r| r.group == group.id) else {
        return Ok(None);
    };
    let earlier = known.dev_rooms.get(&group.revision).map(|r| r.players);
    let room = super::launch::development_room(previous, next.players, earlier, next.seed)?;
    let Some(change) = super::launch::room_change(ctx, tx, network_id, &current, &room)? else {
        return Ok(None);
    };
    let production = ListEnvironments { network_id }
        .query(tx, scope)?
        .iter()
        .any(|e| e.production);
    Ok(Some(RoomUpdate {
        room,
        change,
        production,
    }))
}

// The group ID does not exist until apply. Describe the new room by name
// in the plan, then bind it to the newly created ID in the same transaction.
fn first_room(
    ctx: &Context,
    tx: &impl ReadTransaction,
    key: &str,
    known: &Record,
    now: &Definition,
) -> Result<Option<FirstRoom>, ApiError> {
    if known.servers.is_some() || known.template != super::Template::GhostHouse {
        return Ok(None);
    }
    let network_id = kraken::network(ctx)?;
    let scope = boundary(ctx)?;
    let current = GetQueueSettings { network_id }.query(tx, scope)?;
    let host = format!("game-{}.localhost", key.replace('_', "-"));
    if current.policy.rooms.iter().any(|room| room.host == host) {
        return Err(conflict(format!("A waiting room already uses {host}"))
            .with_guidance("Change its host in queue settings or choose another game key."));
    }
    if current.policy.rooms.len() >= 128 {
        return Err(conflict("There is no space for another waiting room"));
    }
    let live = InspectQueues { network_id }.query(tx, scope)?;
    if !live.matches.is_empty() || !live.tickets.is_empty() {
        return Err(conflict(
            "Drain outstanding queue tickets before adding a waiting room",
        ));
    }
    let production = ListEnvironments { network_id }
        .query(tx, scope)?
        .iter()
        .any(|e| e.production);
    let minimum = if now
        .guest
        .settings
        .get("house")
        .is_some_and(|mode| mode == "0")
    {
        now.players.min.max(2)
    } else {
        now.players.min
    };
    let room = json!({
        "group": format!("game-{key}"), "host": host,
        "minimum": minimum, "shorten_at": now.players.max, "capacity": now.players.max,
        "countdown_seconds": super::launch::countdown(known.template), "short_seconds": 0,
        "matchmaking": {
            "revision": 1, "teams": 1, "team_size": now.players.max, "seed": known.seed,
            "friendly_fire": true, "prepare_seconds": 90, "round_seconds": 1800,
        }
    });
    Ok(Some(FirstRoom {
        current,
        room,
        production,
    }))
}

impl Operation for Deploy {
    type Input = DeployInput;
    type Output = Build;
    const NAME: &'static str = "game.deploy";
    const SUMMARY: &'static str = "Run the development build of a game on a development server";
    const DESCRIPTION: &'static str = "Create the group game-<key> in the dev environment, or replace its server through a rollout. Needs a test in which exactly this build started. game.get shows which build each server runs. Results of such a server are stored under dev.<key>, apart from those of the released game, and no reward is paid out.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Deploy {
    fn prepare(&self, ctx: &Context, _: &DeployInput) -> Result<Context, ApiError> {
        Ok(super::definition::with_walk(ctx))
    }

    fn normalized_input(input: &DeployInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(
        input: &DeployInput,
        _: &impl ReadTransaction,
    ) -> Result<Vec<String>, ApiError> {
        Ok(deployment_grants(&input.secrets))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &DeployInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        authorize_secrets(ctx, &input.secrets)?;
        let network = super::network(ctx)?;
        let known = record(ctx, tx, network, &input.key)?;
        let now = for_release(ctx, tx, &input.key, &known)?;
        let release = content(ctx, tx, &now)?;
        started(&known, &now)?;
        check_secrets(&input.secrets, &now)?;
        let group = dev_group(ctx, tx, &known)?;
        let room = first_room(ctx, tx, &input.key, &known, &now)?;
        let update = room_update(ctx, tx, &known, group.as_ref(), Some((&now).into()))?;
        let mut resources = vec![format!("game:{}", input.key)];
        let mut approvals = consent(ctx);
        if room.is_some() || update.is_some() {
            resources.push(network.to_string());
            if room.as_ref().is_some_and(|r| r.production)
                || update.as_ref().is_some_and(|r| r.production)
            {
                approvals.push("ops.production".into());
            }
        }
        let mut warnings = Vec::new();
        if !now.resources.is_empty() && release.is_none() {
            warnings.push("This server will use vanilla items and sounds. Publish the game and its Java pack to use its artwork.".into());
        }
        // Dev lights stored maps. Older Arena deployments opt in per game.
        if now.dynamic_light || group.as_ref().is_none_or(|g| g.kind == GroupKind::Dev) {
            atoll_control::check_lit_match(
                &ctx.service::<WriteServices>()?.store,
                now.candidate.world,
            )?;
            let side = atoll_types::play::LIT_MAP_SIDE;
            warnings.push(format!(
                "Map lighting loads the whole overworld before play. Stored terrain must fit within {side} by {side} chunks. Matches without stored terrain are always bright."
            ));
        }
        if let Some(group) = &group {
            let message = match (group.kind, group.policy) {
                (
                    GroupKind::Dev,
                    Policy::Fixed { replicas: 0 } | Policy::ReadyBuffer { max: 0, .. },
                ) => "This development group stays closed. Use group.scaling.set to reopen it.",
                (GroupKind::Dev, Policy::ReadyBuffer { ready: 0, .. }) => {
                    "A sleeping group starts the new build on demand. Replacing a running server needs a free port and memory."
                }
                _ => "The new server starts beside the old one and needs a free port and memory.",
            };
            warnings.push(message.into());
        }
        if known
            .report(now.digest)
            .is_some_and(|r| !r.reached(Level::Playability))
        {
            warnings.push("The bots did not finish this game.".into());
        }
        Ok(Preview {
            observed: json!({
                "known": hash(&known)?,
                "candidate": now.digest,
                "content_release": release,
                "queue_revision": room.as_ref().map(|first| first.current.revision)
                    .or_else(|| update.as_ref().map(|u| u.change.expected_revision)),
                "revision": group.as_ref().map(|g| g.revision),
                "rolling": group.as_ref().and_then(|g| g.rollout.as_ref()).is_some_and(|r| r.running()),
            }),
            impact: Impact {
                resources,
                changes: json!({
                    "game": input.key,
                    "group": format!("game-{}", input.key),
                    "add_room": room.as_ref().map(|first| &first.room),
                    "update_room": update.as_ref().map(|u| &u.room),
                    "environment": ENVIRONMENT,
                    "content_release": release,
                    "dynamic_light": now.dynamic_light,
                    "requested_secrets": now.guest.secrets,
                    "secrets": input.secrets,
                    "component": {
                        "before": group.as_ref().and_then(|g| serving(&known, g)),
                        "after": now.candidate.component,
                    },
                    "world": now.candidate.world,
                }),
                affected_players: None,
                approvals,
                warnings,
                recovery: vec!["game.rollback returns to the build before.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: DeployInput,
        tx: &mut WriteTx,
    ) -> Result<Build, ApiError> {
        crate::support::person_applies(ctx)?;
        let network = super::network(ctx)?;
        let mut known = record(ctx, tx, network, &input.key)?;
        let now = for_release(ctx, tx, &input.key, &known)?;
        let release = content(ctx, tx, &now)?;
        started(&known, &now)?;
        let room = first_room(ctx, tx, &input.key, &known, &now)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let scope = boundary(ctx)?;
        let time = Timestamp::now();
        let guest = guest_bytes(&input.key, &now)?;
        let group = dev_group(ctx, tx, &known)?;
        let legacy = group
            .as_ref()
            .is_some_and(|group| group.kind == GroupKind::Arena);
        let update = room_update(ctx, tx, &known, group.as_ref(), Some((&now).into()))?;
        let name = format!("game-{}", input.key);
        let template_id = match known.servers {
            Some(servers) => servers.template_id,
            None => {
                CreateTemplate {
                    network_id: network,
                    name: name.clone(),
                }
                .preview(tx, &store, scope, time)?
                .commit(tx)?
                .id
            }
        };
        let manifest = server_manifest(
            &store,
            &now,
            if legacy { "arena" } else { "dev" },
            &guest,
            release,
            &input.secrets,
        )?;
        let revision = publication(network, template_id, manifest, &now)?
            .preview(tx, &store, scope, time)?
            .commit(tx)?
            .template
            .revision;
        let group_id = match known.servers {
            Some(servers) => {
                roll(ctx, tx, servers.group_id, revision, update)?;
                servers.group_id
            }
            None => {
                CreateGroup {
                    dev_idle_seconds: None,
                    network_id: network,
                    name,
                    environment: ENVIRONMENT.into(),
                    kind: GroupKind::Dev,
                    template_id,
                    revision,
                    policy: Some(Policy::Fixed { replicas: 1 }),
                    placement: None,
                    capacity: None,
                    follow: None,
                }
                .preview(tx, &store, scope, time)?
                .commit(tx)?
                .id
            }
        };
        if let Some(mut first) = room {
            first.room["group"] = json!(group_id);
            first.current.policy.rooms.push(self::input(first.room)?);
            SetQueueSettings {
                network_id: network,
                expected_revision: first.current.revision,
                policy: first.current.policy,
            }
            .preview(tx, &store, scope, time)?
            .commit(tx)?;
        }
        let build = Build {
            component: now.candidate.component,
            candidate: now.digest,
            revision,
            secrets: input.secrets,
            deployed_at: time,
        };
        known.servers = Some(Servers {
            template_id,
            group_id,
        });
        known.builds.insert(0, build.clone());
        known.builds.truncate(MAX_BUILDS);
        if known.template == super::Template::GhostHouse {
            known.dev_rooms.insert(revision, (&now).into());
            known
                .dev_rooms
                .retain(|revision, _| known.builds.iter().any(|b| b.revision == *revision));
        }
        save(tx, network, &input.key, known)?;
        Ok(build)
    }
}

pub(super) fn guest_bytes(key: &str, now: &Definition) -> Result<Vec<u8>, ApiError> {
    let guest = GuestManifest {
        game: dev_name(key),
        ..now.guest.clone()
    };
    encode_guest(&guest)
}

pub(super) fn encode_guest(guest: &GuestManifest) -> Result<Vec<u8>, ApiError> {
    serde_json::to_vec(guest)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode a game manifest"))
}

pub(super) fn server_manifest(
    store: &Store,
    now: &Definition,
    distro: &str,
    guest: &[u8],
    content_release: Option<ReleaseId>,
    secrets: &[String],
) -> Result<Manifest, ApiError> {
    let pin = |bytes: &[u8]| -> Result<BlobId, ApiError> {
        Ok(store.blobs().put(bytes).map_err(atoll_store::Error::from)?)
    };
    Ok(manifest(
        now,
        distro,
        pin(CONFIG.as_bytes())?,
        pin(guest)?,
        content_release,
        secrets,
    ))
}

/// Identical immutable inputs for placement, without storing plan artifacts.
pub(super) fn planned_manifest(
    now: &Definition,
    distro: &str,
    guest: &[u8],
    content_release: Option<ReleaseId>,
    secrets: &[String],
) -> Manifest {
    manifest(
        now,
        distro,
        BlobId::digest(CONFIG.as_bytes()),
        BlobId::digest(guest),
        content_release,
        secrets,
    )
}

fn manifest(
    now: &Definition,
    distro: &str,
    configuration: BlobId,
    guest: BlobId,
    content_release: Option<ReleaseId>,
    secrets: &[String],
) -> Manifest {
    let resources = |cpu_millis, memory_mib| Resources {
        cpu_millis,
        memory_mib,
    };
    Manifest {
        runtime_digest: now.candidate.runtime,
        protocol: atoll_control::JAVA_PROTOCOL,
        distro: distro.into(),
        configuration,
        content_release,
        game: Some(now.candidate.component),
        game_manifest: Some(guest),
        secrets: secrets.to_vec(),
        pack: None,
        map: None,
        world: WorldPolicy::ReadOnly,
        required_capabilities: if now.dynamic_light {
            [atoll_control::DYNAMIC_LIGHT_CAPABILITY.into()].into()
        } else {
            Default::default()
        },
        resources: ResourceProfile {
            steady: resources(500, 512),
            startup: resources(1_000, 1_024),
        },
        capacity: Capacity {
            players: CONNECTIONS,
            matches: 1,
            ..Capacity::default()
        },
    }
}

// Map selection checks the roster before the server sees the manifest.
// The game's Dev configuration leaves lighting on even when Arena would
// be full-bright. A selected map's own requirements enter the assignment.
fn roster_capabilities(distro: &str, required: &BTreeSet<String>) -> BTreeSet<String> {
    let mut available = required.clone();
    if distro == "dev" {
        available.insert(atoll_control::DYNAMIC_LIGHT_CAPABILITY.into());
    }
    available
}

pub(super) fn publication(
    network_id: NetworkId,
    template_id: TemplateId,
    manifest: Manifest,
    now: &Definition,
) -> Result<PublishMapTemplate, ApiError> {
    let capabilities = roster_capabilities(&manifest.distro, &manifest.required_capabilities);
    Ok(PublishMapTemplate {
        template: PublishTemplate {
            network_id,
            template_id,
            manifest,
        },
        sources: vec![source(now)?],
        roster: Roster {
            players: now.players.max,
            teams: now
                .teams
                .iter()
                .map(|(team, seats)| (team.clone(), seats.max))
                .collect(),
            capabilities,
        },
    })
}

fn parse<T: std::str::FromStr>(id: &str) -> Result<T, ApiError> {
    id.parse()
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Unreadable map reference"))
}

/// Move the game's group to another revision. The installation's controller
/// carries the rollout out and returns to the old revision if a gate fails.
fn roll(
    ctx: &Context,
    tx: &mut WriteTx,
    group: GroupId,
    revision: u64,
    update: Option<RoomUpdate>,
) -> Result<(), ApiError> {
    let network = super::network(ctx)?;
    let scope = boundary(ctx)?;
    let store = &ctx.service::<WriteServices>()?.store;
    let serving = GroupRef {
        network_id: network,
        group_id: group,
    }
    .query(tx, scope)?
    .revision;
    let rollout = BeginRollout {
        network_id: network,
        group_id: group,
        expected_revision: serving,
        revision,
        settings: settings(),
        following: None,
    };
    let plan = if let Some(update) = update {
        rollout.preview_arena(
            tx,
            store,
            scope,
            Timestamp::now(),
            None,
            Some(&update.change),
        )?
    } else {
        rollout.preview(tx, store, scope, Timestamp::now())?
    };
    plan.commit(tx)?;
    Ok(())
}

/// Return to an earlier build.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RollbackInput {
    /// Game key.
    key: String,
    /// Template revision from `game.get`. The build before the current one if absent.
    #[serde(default)]
    revision: Option<u64>,
}

/// The build to return to. The build before is the one below the build that
/// the group serves: a rollout that failed its checks left a newer one behind.
fn target(builds: &[Build], serving: u64, revision: Option<u64>) -> Result<Build, ApiError> {
    let build = match revision {
        Some(revision) => builds.iter().find(|b| b.revision == revision),
        None => {
            let current = builds.iter().position(|b| b.revision == serving);
            current.and_then(|at| builds.get(at + 1))
        }
    };
    build
        .filter(|build| build.revision != serving)
        .cloned()
        .ok_or_else(|| conflict("There is no earlier build to return to"))
}

/// The component that the group serves, if that build is still known.
fn serving(known: &Record, group: &Group) -> Option<BlobId> {
    known
        .builds
        .iter()
        .find(|build| build.revision == group.revision)
        .map(|build| build.component)
}

/// The game's group, as long as it is a development group.
fn dev_group(
    ctx: &Context,
    tx: &impl ReadTransaction,
    known: &Record,
) -> Result<Option<Group>, ApiError> {
    let network_id = super::network(ctx)?;
    let scope = boundary(ctx)?;
    let group = known
        .servers
        .map(|servers| {
            GroupRef {
                network_id,
                group_id: servers.group_id,
            }
            .query(tx, scope)
        })
        .transpose()?;
    let name = group.as_ref().map_or(ENVIRONMENT, |g| &g.environment);
    let environments = ListEnvironments { network_id }.query(tx, scope)?;
    if environments.iter().any(|e| e.production && e.name == name) {
        return Err(conflict(format!(
            "The environment {name} is marked as production, and the scaffolder only deploys to development servers"
        ))
        .with_guidance("Publish the game with game.publish and roll the release out."));
    }
    Ok(group)
}

struct Rollback;

impl Operation for Rollback {
    type Input = RollbackInput;
    type Output = Build;
    const NAME: &'static str = "game.rollback";
    const SUMMARY: &'static str = "Return a game's development server to the build before";
    const DESCRIPTION: &'static str = "Starts the earlier component with its own settings and world again. It does not change the draft or a release. Use kraken.release.restore to publish earlier content again.";
    const CAPABILITY: &'static str = "network.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Rollback {
    fn normalized_input(input: &RollbackInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn review_rules(
        ctx: &Context,
        input: &RollbackInput,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let known = record(ctx, tx, super::network(ctx)?, &input.key)?;
        let group =
            dev_group(ctx, tx, &known)?.ok_or_else(|| conflict("This game runs on no server"))?;
        let build = target(&known.builds, group.revision, input.revision)?;
        let mut related_grants = vec![READ.into()];
        if known
            .candidate_sources
            .contains_key(&build.candidate.to_string())
        {
            related_grants.push("maps.read".into());
        }
        if !build.secrets.is_empty() {
            related_grants.push("secrets.manage".into());
        }
        Ok(crate::ReviewRules {
            related_grants,
            ..Default::default()
        })
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &RollbackInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let known = record(ctx, tx, super::network(ctx)?, &input.key)?;
        let group =
            dev_group(ctx, tx, &known)?.ok_or_else(|| conflict("This game runs on no server"))?;
        let build = target(&known.builds, group.revision, input.revision)?;
        if let Some(pin) = known.candidate_sources.get(&build.candidate.to_string()) {
            pin.authorize(ctx, tx)?;
        }
        if !build.secrets.is_empty() {
            ctx.principal.authorize("secrets.manage", None)?;
        }
        let update = room_update(
            ctx,
            tx,
            &known,
            Some(&group),
            known.dev_rooms.get(&build.revision).copied(),
        )?;
        let mut approvals = consent(ctx);
        let mut resources = vec![format!("game:{}", input.key)];
        if let Some(u) = &update {
            resources.push(u.change.network_id.to_string());
            if u.production {
                approvals.push("ops.production".into());
            }
        }
        Ok(Preview {
            observed: json!({"known": hash(&known)?, "revision": group.revision,
                "queue_revision":update.as_ref().map(|u| u.change.expected_revision)}),
            impact: Impact {
                resources,
                changes: json!({
                    "game": input.key,
                    "update_room": update.as_ref().map(|u| &u.room),
                    "component": {
                        "before": serving(&known, &group),
                        "after": build.component,
                    },
                    "revision": build.revision,
                    "secrets": build.secrets,
                }),
                approvals,
                warnings: vec![
                    "The earlier server starts beside the current one and needs a free port and memory.".into(),
                ],
                recovery: vec!["Deploy the development build again.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: RollbackInput,
        tx: &mut WriteTx,
    ) -> Result<Build, ApiError> {
        crate::support::person_applies(ctx)?;
        let network = super::network(ctx)?;
        let mut known = record(ctx, tx, network, &input.key)?;
        let group =
            dev_group(ctx, tx, &known)?.ok_or_else(|| conflict("This game runs on no server"))?;
        let mut build = target(&known.builds, group.revision, input.revision)?;
        let update = room_update(
            ctx,
            tx,
            &known,
            Some(&group),
            known.dev_rooms.get(&build.revision).copied(),
        )?;
        roll(ctx, tx, group.id, build.revision, update)?;
        build.deployed_at = Timestamp::now();
        known.builds.retain(|b| b.revision != build.revision);
        known.builds.insert(0, build.clone());
        save(tx, network, &input.key, known)?;
        Ok(build)
    }
}

/// Result of a publication.
#[derive(Debug, Serialize, JsonSchema)]
struct PublishOutput {
    /// Release with the game. Absent while a reviewer has to approve it.
    release_id: Option<ReleaseId>,
    /// The draft that was submitted.
    draft_id: DraftId,
}

struct Publish;

pub(super) fn input<T: DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot prepare the release"))
}

impl Publish {
    fn draft(ctx: &Context, known: &Record) -> Result<atoll_kraken::Draft, ApiError> {
        let cms = kraken::service(ctx)?;
        let id = open_draft(&cms, Some(known))?
            .ok_or_else(|| conflict("This game has no changes to publish"))?;
        cms.draft(id)
    }

    /// Whether the draft has to be submitted first. That includes one that was
    /// submitted before the upgrade, when nobody checked its files.
    fn unsubmitted(
        cms: &atoll_kraken::Kraken,
        draft: &atoll_kraken::Draft,
    ) -> Result<bool, ApiError> {
        let submitted = draft.candidate.map(|id| cms.candidate(id)).transpose()?;
        let old = submitted.is_some_and(|candidate| !candidate.checked);
        Ok(draft.status == DraftStatus::Editing || old)
    }
}

impl Operation for Publish {
    type Input = GameRef;
    type Output = PublishOutput;
    const NAME: &'static str = "game.publish";
    const SUMMARY: &'static str = "Publish a tested game with its map, kits and rewards";
    const DESCRIPTION: &'static str = "Submit the game's draft and publish it as one Kraken release. Refused unless the newest report passed for exactly these entries, this component, map, runtime, suite and seed. Where the environment asks for a review, the draft waits for it, and kraken.release.publish applies the same rule.";
    const CAPABILITY: &'static str = "content.publish";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Publish {
    fn normalized_input(input: &GameRef, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(_: &GameRef, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![READ.into(), EDIT.into()])
    }

    fn prepare(&self, ctx: &Context, input: &GameRef) -> Result<Context, ApiError> {
        kraken::inspect_ahead(self, &super::definition::with_walk(ctx), input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &GameRef,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        kraken::ready(ctx)?;
        let known = record(ctx, tx, super::network(ctx)?, &input.key)?;
        let now = now(ctx, tx, &input.key, &known)?;
        let draft = Self::draft(ctx, &known)?;
        let cms = kraken::service(ctx)?;
        let submission = Submission::new(draft.id, draft.edit_version);
        gate(ctx, tx, &cms, &submission.candidate(tx, &cms)?.manifest)?;
        let mut changes = json!({
            "game": input.key,
            "draft_id": draft.id,
            "candidate": now.candidate,
            "suite": known.report(now.digest).map(|report| report.suite),
            "report": known.report(now.digest).map(|report| report.id),
        });
        let mut warnings =
            vec!["Every entry of the draft is published, not only the game's own.".into()];
        if Self::unsubmitted(&cms, &draft)? {
            let prepared = submission.preview(tx, &cms, kraken::actor(ctx)?)?;
            changes["release"] = prepared.impact.changes;
            warnings.extend(prepared.impact.warnings);
        }
        Ok(Preview {
            observed: json!({
                "known": hash(&known)?,
                "candidate": now.digest,
                "draft": hash(&draft)?,
            }),
            impact: Impact {
                resources: vec![format!("game:{}", input.key)],
                changes,
                warnings,
                recovery: vec!["kraken.release.restore publishes the release before again.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: GameRef,
        tx: &mut WriteTx,
    ) -> Result<PublishOutput, ApiError> {
        let network = super::network(ctx)?;
        let known = record(ctx, tx, network, &input.key)?;
        let cms = kraken::service(ctx)?;
        let actor = kraken::actor(ctx)?;
        let who = attribution(ctx)?;
        let draft = Self::draft(ctx, &known)?;
        let submission = Submission::new(draft.id, draft.edit_version);
        let approved = if Self::unsubmitted(&cms, &draft)? {
            let summary = submission.preview(tx, &cms, actor)?.commit_audited(
                tx,
                &cms,
                Self::NAME,
                who.clone(),
            )?;
            crate::encode(&summary)?["status"] == json!(DraftStatus::Approved)
        } else {
            draft.status == DraftStatus::Approved
        };
        // The gate judges what was submitted, with every other game in it.
        let candidate = submission.candidate(tx, &cms)?;
        gate(ctx, tx, &cms, &candidate.manifest)?;
        if !approved {
            return Ok(PublishOutput {
                release_id: None,
                draft_id: draft.id,
            });
        }
        let publish: PublishDraft =
            self::input(json!({"draft_id": draft.id, "candidate": candidate.digest}))?;
        let prepared = publish.preview(tx, &cms, actor)?;
        if !prepared.impact.approvals.is_empty() {
            return Err(conflict(
                "This environment is protected, so another operation publishes this game",
            )
            .with_guidance("Nothing was submitted. Submit the draft with kraken.review.request, unless it is already, and publish it with kraken.release.publish, which asks for the confirmation."));
        }
        let receipt = crate::encode(&prepared.commit_audited(tx, &cms, Self::NAME, who)?)?;
        let release_id: ReleaseId = self::input(receipt["release_id"].clone())?;
        note_publication(ctx, tx, &cms, &candidate.manifest)?;
        Ok(PublishOutput {
            release_id: Some(release_id),
            draft_id: draft.id,
        })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Deploy)?;
    registry.register_mutation(Rollback)?;
    registry.register_mutation(Publish)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_can_require_light_on_dev_and_on_an_opted_in_arena() {
        let off = BTreeSet::new();
        let on = BTreeSet::from([atoll_control::DYNAMIC_LIGHT_CAPABILITY.to_owned()]);
        assert_eq!(roster_capabilities("arena", &off), off);
        assert_eq!(roster_capabilities("arena", &on), on);
        assert_eq!(roster_capabilities("dev", &off), on);
        assert_eq!(roster_capabilities("dev", &on), on);
    }

    #[test]
    fn a_component_from_elsewhere_that_starts_is_not_deployed() {
        let report = |build: bool, startup: bool| -> Report {
            let level =
                |level, passed: bool| json!({"level": level, "passed": passed, "detail": ""});
            serde_json::from_value(json!({
                "id": atoll_types::OperationId::generate(),
                "suite": "template",
                "candidate": null,
                "digest": BlobId::digest(&[1]),
                "levels": [level("build", build), level("startup", startup)],
                "problems": [],
                "limit": null,
                "finished_at": Timestamp::now(),
                "timeline": BlobId::digest(&[2]),
            }))
            .unwrap()
        };
        assert!(starts(&report(true, true)));
        assert!(!starts(&report(false, true)));
        assert!(!starts(&report(true, false)));
    }

    #[test]
    fn the_build_before_follows_what_the_group_serves() {
        let builds: Vec<Build> = [3, 2, 1]
            .into_iter()
            .map(|revision| Build {
                component: BlobId::digest(&[1]),
                candidate: BlobId::digest(&[2]),
                revision,
                secrets: Vec::new(),
                deployed_at: Timestamp::now(),
            })
            .collect();
        let to = |serving, revision| target(&builds, serving, revision).map(|b| b.revision);
        assert_eq!(to(3, None).unwrap(), 2);
        // The rollout to 3 failed its checks, and the group stayed at 2.
        assert_eq!(to(2, None).unwrap(), 1);
        assert_eq!(to(2, Some(3)).unwrap(), 3);
        // Only newer attempts remain after the serving build ages out.
        let newer = &builds[..2];
        assert_eq!(
            target(newer, 1, None).unwrap_err().code,
            ErrorCode::Conflict
        );
        assert_eq!(target(newer, 1, Some(2)).unwrap().revision, 2);
        for (serving, revision) in [(1, None), (2, Some(2)), (2, Some(9))] {
            assert_eq!(to(serving, revision).unwrap_err().code, ErrorCode::Conflict);
        }
    }
}
