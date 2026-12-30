//! Content releases on deployed servers.
//!
//! - `node.content` hands a node the exact release its assignment pins, as
//!   one sealed Kraken snapshot for a server consumer, plus the Java item
//!   build when one is staged. Bytes still travel through `node.artifact`.
//! - [needs_pack] tells whether players need a pack to join on a release.
//! - [follow_content] is the installation controller's pass that moves
//!   groups to the current release of the Kraken environment they follow.

use std::collections::{BTreeMap, BTreeSet};

use atoll_control::{self as domain, Boundary, ProvisionContent};
use atoll_kraken::{
    Kraken, ReleaseManifest,
    builtin::{BindingCatalog, in_pack},
    client::Compiler,
    distribution::{ConsumerKind, Grant, Snapshot},
    library_file,
};
use atoll_pack::{
    compiler::Target,
    host::{HostError, PackHost},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ContentId, ErrorCode, GroupId, NetworkId, ReleaseId, Timestamp};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    AuditSink, Call, Context, Mode, Operation, Plan, PrincipalKind, ReadOperation,
    RegistrationError, Registry, Risk, WriteServices,
    control::{NODE_ASSIGNMENTS, boundary},
};

pub(crate) mod blocks;
#[cfg(all(test, unix))]
mod definitions;

/// Fetch the pinned content release of one running lifetime.
pub const NODE_CONTENT: &str = "node.content";

const JAVA: Target = Target::Java26_4_1;

/// Pins of a staged Java item build of the release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize, JsonSchema)]
pub struct ItemBuild {
    /// Digest of the canonical build manifest, the server's trusted pin.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// Digest of the server-only item registry.
    #[schemars(with = "String")]
    pub registry: BlobId,
}

/// Everything a node needs to provision one server consumer's cache.
#[derive(Clone, Debug, Serialize, serde::Deserialize, JsonSchema)]
pub struct ContentBundle {
    /// Exact release of the assignment.
    pub release: ReleaseId,
    /// Kraken environment the release was published to.
    pub environment: String,
    /// Consumer name the server presents.
    pub consumer: String,
    /// Capabilities the release requires and the grant negotiates.
    pub capabilities: BTreeSet<String>,
    /// Trusted projection fingerprint for the server's content section.
    #[schemars(with = "String")]
    pub projection: BlobId,
    /// Sealed `ServerMessage::Snapshot` frame of the Kraken protocol.
    pub snapshot: Value,
    /// Java item build, absent until `pack.build` staged one.
    pub items: Option<ItemBuild>,
}

// The template owner selects additional families, never the node request.
// Keep the rest of the configuration and parser details out of diagnostics.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Requests {
    types: BTreeSet<String>,
    required_entry: Option<ContentId>,
    schema: Option<String>,
}

impl Requests {
    fn load(store: &Store, configuration: BlobId) -> Result<Self, ApiError> {
        #[derive(serde::Deserialize)]
        struct Template {
            #[serde(default)]
            content: Requests,
        }
        let bytes = store
            .blobs()
            .clone()
            .with_max_bytes(1024 * 1024)
            .get(configuration)
            .map_err(atoll_store::Error::from)?;
        let invalid = || {
            ApiError::new(
                ErrorCode::InvalidInput,
                "Check the content settings in the server template",
            )
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        let mut request = toml::from_str::<Template>(text)
            .map_err(|_| invalid())?
            .content;
        if request.required_entry.is_some() != request.schema.is_some() {
            return Err(invalid());
        }
        request.types.extend(request.schema.iter().cloned());
        Ok(request)
    }
}

fn grant(
    compiler: &Compiler,
    consumer: &str,
    release: &ReleaseManifest,
    request: &Requests,
) -> Grant {
    let mut grant = Grant::new(consumer, ConsumerKind::Server, &release.environment);
    for schema in compiler
        .schemas()
        .chain(request.types.iter().map(String::as_str))
    {
        grant = grant.allow_graph(schema);
    }
    // The files of the asset library reach servers and players in the pack.
    for name in release.artifacts.keys() {
        if library_file(name).is_none() {
            grant = grant.allow_artifact(name);
        }
    }
    if release.compatibility.allocation.is_some() {
        grant = grant.allow_allocation();
    }
    for capability in &release.compatibility.required_capabilities {
        grant = grant.capability(capability);
    }
    grant
}

/// Project the release for one server consumer and compile it like the
/// server will. An entry that the server reads but whose references it
/// cannot is an error that names the entry: the projection would otherwise
/// drop it, and everything that needs it.
fn project(
    cms: &Kraken,
    consumer: &str,
    release: &ReleaseManifest,
    request: &Requests,
) -> Result<(BTreeSet<String>, Snapshot), ApiError> {
    let mut compiler = Compiler::server(&BindingCatalog::default())?;
    for schema in &request.types {
        compiler.require_type(schema)?;
    }
    if let Some((id, schema)) = request.required_entry.zip(request.schema.as_deref()) {
        compiler.require_entry(id, schema)?;
    }
    let grant = grant(&compiler, consumer, release, request);
    let hello = grant.hello();
    let snapshot = grant.pinned(cms, &hello, release.release)?;
    // Reject an incomplete graph before the controller advances the group.
    if let Some(row) = release.content.values().find(|row| {
        !snapshot.entries.contains_key(&row.id)
            && (request.types.contains(&row.schema) || compiler.schemas().any(|s| s == row.schema))
    }) {
        let mut error = ApiError::new(
            ErrorCode::InvalidInput,
            format!("Servers cannot load {} with its references", row.key),
        );
        error.details = json!({"id": row.id});
        return Err(error);
    }
    compiler
        .check(&snapshot, &hello.capabilities)
        .map_err(|mut error| {
            let entry = error.details["id"]
                .as_str()
                .and_then(|id| id.parse::<ContentId>().ok())
                .and_then(|id| release.content.get(&id));
            if let Some(row) = entry {
                error.message = format!("Servers cannot load {}: {}", row.key, error.message);
            }
            error
        })?;
    Ok((hello.capabilities, snapshot))
}

fn scope_of(network: NetworkId) -> String {
    format!("network:{network}")
}

fn items(
    tx: &impl ReadTransaction,
    network: NetworkId,
    release: ReleaseId,
) -> Result<Option<ItemBuild>, ApiError> {
    match PackHost::inspect(tx, &scope_of(network), release, JAVA) {
        Ok((build, _)) => Ok(Some(ItemBuild {
            manifest: build.manifest,
            registry: build.registry,
        })),
        Err(HostError::NotFound) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn bundle(
    store: &Store,
    input: &ProvisionContent,
    scope: Boundary,
) -> Result<Option<ContentBundle>, ApiError> {
    let manifest = store.read(|tx| Ok(input.manifest(tx, scope)?))?;
    let Some(id) = manifest.content_release else {
        return Ok(None);
    };
    let cms = Kraken::new(store.clone(), input.network_id);
    let release = cms.release(id)?;
    let consumer = input.instance_id.to_string();
    let (capabilities, snapshot) = project(
        &cms,
        &consumer,
        &release,
        &Requests::load(store, manifest.configuration)?,
    )?;
    let projection = snapshot.cursor.projection;
    let frame = serde_json::to_value(atoll_kraken::distribution::ServerMessage::Snapshot(
        snapshot,
    ))
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid Kraken snapshot"))?;
    let items = store.read(|tx| Ok(items(tx, input.network_id, id)?))?;
    Ok(Some(ContentBundle {
        release: id,
        environment: release.environment,
        consumer,
        capabilities,
        projection,
        snapshot: frame,
        items,
    }))
}

/// Whether `digest` belongs to the assignment's pinned content release:
/// a release output, its allocation or the staged item build. The files of the
/// asset library went into the pack, so no node needs them.
pub(crate) fn content_pin(
    store: &Store,
    network: NetworkId,
    release: ReleaseId,
    digest: BlobId,
) -> Result<bool, ApiError> {
    let manifest = Kraken::new(store.clone(), network).release(release)?;
    if manifest
        .artifacts
        .iter()
        .filter(|(name, _)| library_file(name).is_none())
        .map(|(_, pin)| *pin)
        .chain(manifest.compatibility.allocation)
        .any(|pin| pin == digest)
    {
        return Ok(true);
    }
    let build = store.read(|tx| Ok(items(tx, network, release)?))?;
    Ok(build.is_some_and(|b| b.manifest == digest || b.registry == digest))
}

struct Provision;

impl Operation for Provision {
    type Input = ProvisionContent;
    type Output = Option<ContentBundle>;
    const NAME: &'static str = NODE_CONTENT;
    const CAPABILITY: &'static str = NODE_ASSIGNMENTS;
    const SUMMARY: &'static str = "Fetch the pinned content release of a running assignment";
    const DESCRIPTION: &'static str = "Return the sealed Kraken snapshot for the instance's server consumer and the staged Java item build. Fetch each listed artifact with node.artifact.";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Provision {
    async fn execute(
        &self,
        ctx: &Context,
        input: ProvisionContent,
    ) -> Result<Option<ContentBundle>, ApiError> {
        let scope = boundary(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || bundle(&store, &input, scope))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))?
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Provision)
}

/// Whether a release has definitions that become part of a Java pack.
/// Servers with only server-side content are joinable without one.
pub fn needs_pack(store: &Store, network: NetworkId, release: ReleaseId) -> Result<bool, ApiError> {
    let release = Kraken::new(store.clone(), network).release(release)?;
    Ok(release
        .artifacts
        .keys()
        .filter_map(|name| library_file(name))
        .any(atoll_pack::parts::is_part_file)
        || release
            .content
            .values()
            .any(|row| in_pack(&row.schema, row.schema_version)))
}

// The servers read the item registry from the Java build, and players need
// the public pack to join, so both exist before the release is pinned.
fn prepare(
    store: &Store,
    audit: &dyn AuditSink,
    step: &domain::FollowStep,
) -> Result<(), ApiError> {
    // The same projection a node will ask for. A release that servers could
    // only load in part is blocked here, before anything is built or pinned.
    let cms = Kraken::new(store.clone(), step.network_id);
    project(
        &cms,
        "preview",
        &cms.release(step.release)?,
        &Requests::load(store, step.manifest.configuration)?,
    )?;
    store.read(|tx| Ok(step.check_lobby_map(tx, store)?))?;
    if needs_pack(store, step.network_id, step.release)? {
        crate::packs::publish_followed(store, audit, step.network_id, step.release)?;
    }
    Ok(())
}

async fn change(
    registry: &Registry,
    ctx: &Context,
    name: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan =
        serde_json::from_value(registry.dispatch(&ctx.fresh(), name, call.clone()).await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid plan"))?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry.dispatch(&ctx.fresh(), name, call).await
}

async fn advance(
    registry: &Registry,
    ctx: &Context,
    step: domain::FollowStep,
) -> Result<(), ApiError> {
    let revision = match step.revision {
        Some(revision) => revision,
        None => {
            let published = change(
                registry,
                &ctx.clone().with_service(step.clone()),
                "template.publish",
                json!({"network_id": step.network_id, "template_id": step.template_id, "manifest": step.manifest}),
            )
            .await?;
            published["revision"]
                .as_u64()
                .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid template revision"))?
        }
    };
    // Generous gates: content changes are checked by the node and server
    // before readiness, and a failed start halts the rollout on the old pin.
    let mut settings = json!({
        "canary": 1, "batch": 1,
        "limits": {
            "max_startup_seconds": 300, "max_tick_ns": 10_000_000_000u64,
            "max_rss_bytes": 64u64 << 30, "min_tps_milli": 1
        }
    });
    if step.manifest.world == domain::WorldPolicy::Writable {
        settings["migration"] = json!("reversible");
    }
    change(
        registry,
        &ctx.clone().with_service(step.clone()),
        "group.rollout.begin",
        json!({
            "network_id": step.network_id, "group_id": step.group_id,
            "expected_revision": step.expected_revision, "revision": revision,
            "settings": settings, "following": step.follow,
        }),
    )
    .await?;
    Ok(())
}

/// Run one pass for the installation that owns the store: every group that
/// follows a Kraken environment whose current release differs from its
/// serving pin gets a revision with that pin and a rolling deploy. Each
/// step goes through `template.publish` and `group.rollout.begin` with the
/// same review and audit path as a manual change.
pub async fn follow_content(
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
    let services = ctx.service::<WriteServices>()?;
    let (store, audit) = (services.store.clone(), services.audit.clone());
    let worker = store.clone();
    let (pending, mut outcomes) = tokio::task::spawn_blocking(move || {
        let follows =
            worker.read(|tx| Ok(domain::pending_follows(tx, &worker, Timestamp::now())?))?;
        let steps: Vec<_> = follows
            .steps
            .into_iter()
            .map(|step| {
                let prepared = prepare(&worker, audit.as_ref(), &step);
                (step, prepared)
            })
            .collect();
        for (network, error) in follows.unreadable {
            tracing::error!(%network, code = ?error.code, "deployment state unreadable, its groups do not follow");
        }
        let blocked = follows.blocked.into_iter().map(|(key, b)| (key, Some(b)));
        let outcomes: Vec<_> = follows.settled.into_iter().map(|key| (key, None)).collect();
        Ok::<_, ApiError>((steps, outcomes.into_iter().chain(blocked).collect::<Vec<_>>()))
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))??;
    let mut errors = BTreeMap::new();
    for (step, prepared) in pending {
        let (key, release) = ((step.network_id, step.group_id), step.release);
        let result = match prepared {
            Ok(()) => advance(registry, ctx, step).await,
            Err(error) => Err(error),
        };
        let blocked = |error| domain::Blocked::new(Some(release), error);
        outcomes.push((key, result.err().map(blocked)));
    }
    // An operator sees the reason on the group, not only in this log.
    tokio::task::spawn_blocking(move || {
        for (key, blocked) in outcomes {
            let now = Timestamp::now();
            let recorded =
                store.write(|tx| Ok(domain::record_follow(tx, key, blocked.as_ref(), now)?));
            if let Err(error) = recorded {
                errors.insert(key.1, error.into());
            } else if let Some(blocked) = blocked {
                errors.insert(key.1, blocked.error);
            }
        }
        Ok(errors)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Content worker stopped"))?
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use atoll_kraken::{
        DraftEdit,
        builtin::{
            BLOCK, FONT, FURNITURE, GAME, HOLOGRAM, HUD, ITEM, KIT, MENU, MESSAGE, MOB, MOTD,
            MapImport, NETWORK_SETTINGS, NPC, REWARD, RIG, SCENE, SERVER_LIST, SIDEBAR, SOUND,
            SOUND_EMITTER, TAB_LIST,
        },
        client::{Cache, Client},
        distribution::ServerMessage,
    };
    use atoll_types::{AccountId, TemplateId};

    use super::*;

    // An editor who may bind the actions of the menu and the NPC below.
    pub(super) fn author(store: &Store, network: NetworkId) -> Kraken {
        Kraken::new(store.clone(), network).with_binding_permissions(["cms.write"])
    }

    fn text(value: &str) -> Value {
        json!({"translations": {"en": value}, "packaged": value})
    }

    pub(super) fn publish(cms: &Kraken, rows: &[atoll_kraken::ContentRevision]) -> ReleaseManifest {
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "Everything", author).unwrap();
        let edits: Vec<_> = rows.iter().map(|r| DraftEdit::Pin(r.reference())).collect();
        let draft = cms
            .save_draft(draft.id, draft.edit_version, &edits)
            .unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        cms.publish(draft.id, candidate.digest, author).unwrap()
    }

    mod terrain {
        include!("../../atoll-world/tests/support/arena.rs");
    }

    // Only a published world can become a map entry.
    pub(super) fn reviewed_world(store: &Store, network: NetworkId) -> atoll_world::MapRelease {
        use atoll_world::{Decision, MapStore};

        let maps = MapStore::new(store.clone());
        let scope = scope_of(network);
        let (base, mut profile) = terrain::arena(store);
        profile.game = Some(store.blobs().put(b"guest").unwrap());
        store
            .write(|tx| {
                let map = maps.create(tx, &scope, "arena", None, &base)?.id;
                maps.configure(tx, &scope, "admin", map, None, &profile)?
                    .commit(tx)?;
                let key = maps
                    .submit(tx, &scope, "builder", map, "main", base.id())?
                    .commit(tx)?
                    .key();
                let evidence = maps
                    .validate_candidate(tx, &scope, "builder", key)?
                    .commit(tx)?;
                maps.review(tx, &scope, "reviewer", key, Decision::Approve)?
                    .commit(tx)?;
                Ok(maps
                    .publish(tx, &scope, "publisher", key, evidence.digest)?
                    .commit(tx)?)
            })
            .unwrap()
    }

    // One entry of every schema an editor offers, connected where the
    // schemas allow it.
    fn everything(
        cms: &Kraken,
        store: &Store,
        network: NetworkId,
    ) -> Vec<atoll_kraken::ContentRevision> {
        let world = reviewed_world(store, network);
        let map = cms
            .import_map(
                "reviewer",
                world.candidate.map,
                world.id,
                MapImport::New("demo:map".parse().unwrap()),
            )
            .unwrap();
        let component = map.payload["component"].clone();
        let mut rows = vec![map.clone()];
        let version = |schema: &str| match schema {
            MENU => atoll_kraken::builtin::INTERACTION_VERSION,
            NPC => atoll_kraken::builtin::NPC_VERSION,
            HOLOGRAM => atoll_kraken::builtin::HOLOGRAM_VERSION,
            SOUND_EMITTER => atoll_kraken::builtin::SOUND_EMITTER_VERSION,
            SCENE => atoll_kraken::builtin::SCENE_VERSION,
            FURNITURE => atoll_kraken::builtin::FURNITURE_VERSION,
            _ => 1,
        };
        let mut add = |schema: &str, payload: Value| {
            let key = format!("demo:{}", schema.trim_start_matches("atoll."));
            let row = cms
                .create(key.parse().unwrap(), schema, version(schema), payload)
                .unwrap_or_else(|error| panic!("{schema}: {error:?}"));
            let id = row.id;
            rows.push(row);
            id
        };
        let locales = json!({"network_default": "en", "required": ["en"]});
        let hash = "a".repeat(64);
        let lines = json!([text("One"), text("Two")]);
        let item = add(
            ITEM,
            json!({"display_name": [{"text": "Ticket"}], "material": "minecraft:paper",
                "model": {"path": "demo:ticket.json", "hash": hash}}),
        );
        let block = add(
            BLOCK,
            json!({"model": {"path": "demo:lamp.json", "hash": hash}, "carrier": "note_block",
                "collision": "full", "hardness": 1.0,
                "drops": [{"item": item, "min": 1, "max": 1, "chance": 1.0}]}),
        );
        let font = add(
            FONT,
            json!({"glyphs": {"spacer": {"kind": "space", "advance": 4}}}),
        );
        let hud = add(
            HUD,
            json!({"layers": [{"glyph": {"font": font, "glyph": "spacer"}, "x": 0, "y": 0}]}),
        );
        let sound = add(
            SOUND,
            json!({"variants": [{"source": {"kind": "file",
                "asset": {"path": "demo:waves.ogg", "hash": hash}}}]}),
        );
        add(
            SOUND_EMITTER,
            json!({"sound": sound, "area": {"kind": "everywhere"},
                "place": {"kind": "template", "template": TemplateId::generate()}}),
        );
        let rig = add(
            RIG,
            json!({"model": {"path": "demo:wolf.bbmodel", "hash": hash}}),
        );
        let mob = add(
            MOB,
            json!({"model": rig, "hitboxes": [], "stats":
                {"max_health": 20.0, "movement_speed": 0.2, "attack_damage": 1.0},
                "drops": [{"item": item, "min": 1, "max": 1, "chance": 1.0}]}),
        );
        let scene = add(
            SCENE,
            json!({"duration_ticks": 40, "cancellation": "skippable", "tracks": [
                {"kind": "actor", "actor": {"kind": "mob", "id": mob},
                    "cues": [{"tick": 0, "value": "greet"}]},
                {"kind": "sound", "cues": [{"tick": 10, "value": sound}]}
            ]}),
        );
        let message = add(
            MESSAGE,
            json!({"locales": locales, "placeholders": {}, "text": text("Welcome")}),
        );
        add(
            SIDEBAR,
            json!({"locales": locales, "refresh_ticks": 20, "title": text("Harbor"),
                "lines": [{"text": text("Hello")}]}),
        );
        add(
            TAB_LIST,
            json!({"locales": locales, "refresh_ticks": 20, "header": text("Top"),
                "footer": text("Bottom"), "name_format": text("<player>"),
                "sorting_groups": ["guest"]}),
        );
        add(
            MOTD,
            json!({"locales": locales, "refresh_ticks": 20, "lines": lines, "maintenance": lines}),
        );
        add(
            SERVER_LIST,
            json!({"locales": locales, "refresh_ticks": 20,
                "normal": {"lines": lines, "version": text("Open"),
                    "players": {"online_binding": "online", "display_max": 10}},
                "maintenance": {"lines": lines, "version": text("Closed")}}),
        );
        add(
            NETWORK_SETTINGS,
            json!({"routes": {}, "maintenance": {"message": message,
                "allowed_roles": ["operator"], "starts_at": "2027-01-02T09:00:00Z",
                "ends_at": "2027-01-02T10:00:00Z"}}),
        );
        let kit = add(
            KIT,
            json!({"inventory_slots": 9, "entries": [{
                "id": "kitentry_01J00000000000000000000001", "slot": 0, "item": item,
                "quantity": 1}]}),
        );
        let reward = add(
            REWARD,
            json!({"grants": [{"kind": "item", "item": item, "quantity": 2}]}),
        );
        let depends = |kind: &str, id: ContentId| json!({"kind": kind, "id": id});
        let game = add(
            GAME,
            json!({"component": component, "players": {"min": 1, "max": 1},
                "map": {"id": map.id, "revision": 1, "regions": [],
                    "spawns": {"s1": {"purpose": "start", "team": null}}},
                "initial_phase": "ready", "phases": {"ready": []}, "events": ["retry"],
                "settings_schema": {},
                "dependencies": [depends(ITEM, item), depends(BLOCK, block),
                    depends(FONT, font), depends(HUD, hud), depends(KIT, kit),
                    depends(REWARD, reward), depends(MOB, mob), depends(SCENE, scene)]}),
        );
        let menu = add(
            MENU,
            json!({"locales": locales, "pages": [{"title": text("Play"), "rows": 1, "slots": [
                {"index": 0, "item": item, "label": text("Again"),
                    "action": {"kind": "emit_event", "game": game, "event": "retry"}}]}]}),
        );
        add(
            FURNITURE,
            json!({"item": item, "on_use": {"kind": "open_menu", "menu": menu}, "shape": {
                "model": {"path": "demo:bench.json", "hash": hash}, "rotation": "cardinal",
                "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [1.5, 1, 0.5]}]}}),
        );
        add(
            NPC,
            json!({"locales": locales, "name": text("Guide"),
                "skin": {"path": "demo:guide.png", "hash": hash},
                "placements": [{"place": {"kind": "map", "map": "harbor"},
                    "position": [0.5, 64.0, 0.5], "yaw": 90.0}],
                "dialogue": [{"id": "welcome", "text": text("Welcome!"), "choices": [
                    {"label": text("Show"), "action": {"kind": "open_menu", "menu": menu}}]}]}),
        );
        add(
            HOLOGRAM,
            json!({"locales": locales, "lines": [text("Harbor")], "placements": [{"place":
                {"kind": "map", "map": "harbor"}, "position": [0.5, 67.0, 0.5]}]}),
        );
        rows
    }

    #[tokio::test]
    async fn one_entry_of_every_schema_is_provisioned_and_compiles() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("control")).unwrap();
        let network = NetworkId::generate();
        let cms = author(&store, network);
        let catalog = BindingCatalog::default();
        cms.register_builtins(&catalog).unwrap();
        let rows = everything(&cms, &store, network);
        let covered: BTreeSet<_> = rows.iter().map(|row| row.schema.clone()).collect();
        let offered: BTreeSet<_> = catalog.schemas().into_iter().map(|s| s.id).collect();
        assert_eq!(covered, offered, "add the new schema to this release");
        let release = publish(&cms, &rows);

        let (_, snapshot) = project(&cms, "server", &release, &Requests::default()).unwrap();
        for row in &rows {
            assert!(snapshot.entries.contains_key(&row.id), "{}", row.schema);
        }
        // Stage and restore it as the node and the server do.
        let compiler = Compiler::server(&catalog).unwrap();
        let hello = grant(&compiler, "server", &release, &Requests::default()).hello();
        let compiler = Arc::new(compiler);
        let open = || {
            let cache = Cache::open(dir.path().join("server")).unwrap();
            let (projection, compiler) = (snapshot.cursor.projection, compiler.clone());
            Client::open(cache, hello.clone(), projection, compiler)
        };
        let mut client = open().await.unwrap();
        client
            .receive(ServerMessage::Snapshot(snapshot.clone()))
            .await
            .unwrap();
        drop(client);
        let client = open().await.unwrap();
        assert!(client.readiness(Timestamp::now(), None).ready);
        let view = client.view().unwrap();
        assert_eq!(view.release(), Some(release.release));
        assert_eq!(view.iter::<atoll_content::Scene>().count(), 1);
        for id in snapshot.entries.keys() {
            assert!(view.revision(*id).is_some());
        }
    }

    // Players must have the recordings before they join, and the server reads
    // the lengths and places from the same build.
    #[test]
    fn a_release_of_sounds_alone_needs_a_pack() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = author(&store, network);
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let asset = json!({"path": "demo:waves.ogg", "hash": "a".repeat(64)});
        let payload = json!({"variants": [{"source": {"kind": "file", "asset": asset}}]});
        let key = "demo:waves".parse().unwrap();
        let row = cms.create(key, SOUND, 1, payload).unwrap();
        let release = publish(&cms, &[row]);
        assert!(needs_pack(&store, network, release.release).unwrap());
    }

    #[test]
    fn a_node_gets_the_outputs_of_its_release_but_no_library_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let [output, texture] =
            [b"output".as_slice(), b"texture"].map(|bytes| store.blobs().put(bytes).unwrap());
        let cms = author(&store, network);
        let creator = AccountId::generate();
        let publish = |candidate: atoll_kraken::Candidate| {
            cms.publish(candidate.draft, candidate.digest, creator)
                .unwrap()
                .release
        };
        let files = std::collections::BTreeMap::from([("demo:coin.png".to_owned(), texture)]);
        let checked = cms
            .clone()
            .with_release_check(move |_| Ok(Some(files.clone())));
        let draft = cms.create_draft("dev", "Files", creator).unwrap();
        let candidate = checked.submit_draft(draft.id, draft.edit_version);
        let files = publish(candidate.unwrap());
        let artifacts = cms.release(files).unwrap().artifacts;
        assert_eq!(artifacts["file:demo:coin.png"], texture);
        assert!(!content_pin(&store, network, files, texture).unwrap());

        let build = |name: &str| {
            let artifacts = [(name.to_owned(), output)].into();
            Ok(atoll_kraken::BuildOutput {
                artifacts,
                ..Default::default()
            })
        };
        let draft = cms.create_draft("dev", "Pack", creator).unwrap();
        let submit = |name| cms.submit_with(draft.id, draft.edit_version, |_| build(name));
        // No build output can pass for a file of the library.
        let error = submit("file:demo:coin.png").unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        let pack = publish(submit("registry").unwrap());
        assert!(content_pin(&store, network, pack, output).unwrap());
    }

    #[test]
    fn an_unsupported_native_version_still_blocks_the_release_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = author(&store, network);
        // The extra dependency can travel. A new native schema version
        // still needs a compatible native reader.
        let custom = "demo.effect";
        cms.register_schema(atoll_kraken::Schema::new(
            custom,
            1,
            json!({"type":"object"}),
        ))
        .unwrap();
        let version = atoll_kraken::builtin::SCENE_VERSION + 1;
        let mut future = atoll_kraken::Schema::new(SCENE, version, json!({"type":"object"}));
        future.references.insert("/effect".into(), custom.into());
        cms.register_schema(future).unwrap();
        let effect = cms
            .create("demo:glow".parse().unwrap(), custom, 1, json!({}))
            .unwrap();
        let scene = cms
            .create(
                "demo:scene".parse().unwrap(),
                SCENE,
                version,
                json!({"effect":effect.id}),
            )
            .unwrap();
        let release = publish(&cms, &[scene, effect]);
        let error = project(&cms, "server", &release, &Requests::default()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("demo:scene"), "{}", error.message);
        assert_eq!(error.details["schema"], SCENE);
        assert_eq!(error.details["version"], version);
    }

    #[test]
    fn a_mob_names_a_rig_of_its_release() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = author(&store, network);
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let mob = |model| {
            json!({"model": model, "hitboxes": [], "stats":
                {"max_health": 20.0, "movement_speed": 0.2, "attack_damage": 1.0}})
        };
        let create = |key: &str, schema, payload| {
            cms.create(key.parse().unwrap(), schema, 1, payload)
                .unwrap()
        };
        let hash = "a".repeat(64);
        let item = create(
            "demo:ticket",
            ITEM,
            json!({"display_name": [{"text": "Ticket"}], "material": "minecraft:paper"}),
        );
        // Neither an unknown entry nor one of another type is a rig.
        for (key, model) in [
            ("demo:lost", ContentId::generate()),
            ("demo:wrong", item.id),
        ] {
            let error = cms
                .create(key.parse().unwrap(), MOB, 1, mob(model))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(error.details["path"], "/model");
        }
        let rig = create(
            "demo:wolf_rig",
            RIG,
            json!({"model": {"path": "demo:wolf.bbmodel", "hash": hash}}),
        );
        let wolf = create("demo:wolf", MOB, mob(rig.id));
        assert_eq!(wolf.dependencies[0].id, rig.id);
        assert_eq!(wolf.dependencies[0].schema, RIG);
        let release = publish(&cms, &[rig, wolf]);
        assert_eq!(release.content.len(), 2);
        assert!(needs_pack(&store, network, release.release).unwrap());
    }
}
