//! Prepare a lobby for a launched game. The map approval and the draft are
//! atomic. The normal content follower publishes the binding after review.

mod content;
mod scenes;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use atoll_control::{
    GroupKind, ListGroups, ListTemplates, Query as _, WorldPolicy, bind_lobby_map, lobby_map,
    queues::GetQueueSettings,
};
use atoll_kraken::{
    DraftId, DraftStatus, Kraken, RevisionMetadata,
    distribution::ReleaseTrial,
    operations::{
        Change as _, DraftBatch, InstallGameplaySchemas, InstallInteractionSchemas,
        InstallPackSchemas,
    },
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, GroupId, NetworkId, ReleaseId, TemplateId};
use atoll_world::{
    MapAction, MapId, MapRelease, MapReleaseId, MapSelector, MapStore, PortableWorld,
    ValidationProfile, manor,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::content::Entry;
use super::{Template, conflict, consent, hash, launch, operations, record};
use crate::{
    Context, Impact, Mutation, Operation, Preview, RegistrationError, Registry, Risk,
    WriteServices,
    control::boundary,
    kraken::{self, EDIT, READ},
};

const DRAFTS: Table<(NetworkId, TemplateId), DraftId> = Table::new("ops.lobby_drafts", 1);

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum LobbyTemplate {
    GhostHouse,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LobbyInput {
    /// Lobby to make.
    template: LobbyTemplate,
    /// Key of the game opened with game.launch.
    #[schemars(length(min = 1, max = 32))]
    key: String,
}

#[derive(Serialize, JsonSchema)]
struct LobbyDraft {
    /// Submit this draft for review.
    draft_id: DraftId,
    /// Expected version for kraken.review.request.
    edit_version: u64,
    /// Lobby group following the proposal's environment.
    lobby: GroupId,
    /// Revision to select to restore the previous lobby.
    previous_revision: u64,
    /// Waiting room behind the gate.
    destination: GroupId,
    /// Approved map and immutable release.
    map: MapId,
    map_release: MapReleaseId,
}

#[derive(Eq, PartialEq, Serialize)]
struct Follower {
    name: String,
    previous_revision: u64,
}

#[derive(Eq, PartialEq, Serialize)]
struct Target {
    network: NetworkId,
    lobby: GroupId,
    template: TemplateId,
    followers: BTreeMap<GroupId, Follower>,
    previous_revision: u64,
    previous_draft: Option<DraftId>,
    destination: GroupId,
    release: ReleaseId,
    on_trial: bool,
    queue_revision: u64,
    profile: ValidationProfile,
}

fn target(
    ctx: &Context,
    input: &LobbyInput,
    tx: &impl ReadTransaction,
) -> Result<Target, ApiError> {
    let network_id = super::network(ctx)?;
    let scope = boundary(ctx)?;
    let game = record(tx, network_id, &input.key)?;
    let missing = || conflict("Open a Ghost House game with game.launch first");
    let live = game
        .live
        .as_ref()
        .filter(|_| game.template == Template::GhostHouse)
        .ok_or_else(missing)?;
    let queue = GetQueueSettings { network_id }.query(tx, scope)?;
    let groups: Vec<_> = ListGroups { network_id }
        .query(tx, scope)?
        .into_iter()
        .map(|row| row.group)
        .collect();
    let lobby = launch::lobby(&groups, queue.policy.lobby)?;
    if lobby.content.as_ref().is_none_or(|p| p.follow != "dev") {
        return Err(conflict(
            "Set the lobby to follow dev with group.content.set first",
        ));
    }
    let followers = groups
        .iter()
        .filter(|group| {
            group.kind == GroupKind::Lobby
                && group.template_id == lobby.template_id
                && group
                    .content
                    .as_ref()
                    .is_some_and(|policy| policy.follow == "dev")
        })
        .map(|group| {
            (
                group.id,
                Follower {
                    name: group.name.clone(),
                    previous_revision: group.revision,
                },
            )
        })
        .collect();
    let arena = groups
        .iter()
        .find(|g| {
            g.id == live.group_id
                && g.template_id == live.template_id
                && g.kind == GroupKind::Arena
                && g.environment == lobby.environment
        })
        .ok_or_else(missing)?;
    if [arena, lobby]
        .iter()
        .any(|g| g.rollout.as_ref().is_some_and(|r| r.running()))
    {
        return Err(conflict("Wait for the game and lobby rollouts to finish"));
    }
    let templates = ListTemplates { network_id }.query(tx, scope)?;
    let manifest = |group: &atoll_control::Group| {
        templates
            .iter()
            .find(|t| t.id == group.template_id)
            .and_then(|t| t.revisions.get(&group.revision))
            .ok_or_else(missing)
    };
    let arena = manifest(arena)?;
    let release = arena.content_release.ok_or_else(missing)?;
    let room = queue
        .policy
        .rooms
        .iter()
        .find(|room| room.group == live.group_id)
        .and_then(|room| room.matchmaking.as_ref())
        .ok_or_else(missing)?;
    // game.launch pins the seed of the chosen publication in its room.
    // The draft may already describe a different house.
    let cms = kraken::service(ctx)?;
    // The gate must follow the actual arena pin, even if a different
    // publication would have been chosen by an unqualified launch.
    let (_, trial) = launch::select_release(&cms, tx, &game, Some(release))?;
    let (published, _) = launch::publication(ctx, tx, &cms, &game, &input.key, release)?;
    if arena.game != Some(published.component) {
        return Err(missing());
    }
    let seed = game.published_seed(published).unwrap_or(room.seed);
    if room.seed != seed {
        return Err(conflict(
            "Launch the game again to restore its waiting room seed",
        ));
    }
    let serving = manifest(lobby)?;
    if serving.world != WorldPolicy::ReadOnly {
        return Err(conflict("Select a read-only lobby before making a new map"));
    }
    let mut profile = ValidationProfile::vanilla(serving.runtime_digest);
    profile.seed = seed;
    // A dev draft publishes library files, not its predecessor's raw registry
    // or pack pins. The follower does keep a pack owned by the template.
    profile.target.dependencies.pack = serving.independent_pack(&cms);
    let previous_draft = tx
        .get(DRAFTS, &(network_id, lobby.template_id))?
        .map(|row| row.value);
    if let Some(id) = previous_draft
        && !matches!(
            cms.draft(id)?.status,
            DraftStatus::Published(_) | DraftStatus::Discarded
        )
    {
        return Err(conflict("Publish or discard the current lobby draft first"));
    }
    Ok(Target {
        network: network_id,
        lobby: lobby.id,
        template: lobby.template_id,
        followers,
        previous_revision: lobby.revision,
        previous_draft,
        destination: live.group_id,
        release,
        on_trial: trial == ReleaseTrial::OnTrial,
        queue_revision: queue.revision,
        profile,
    })
}

struct Staged {
    target: Target,
    world: PortableWorld,
    time: Option<u32>,
    settings: ContentId,
    entries: Vec<Entry>,
}

fn stage(store: &Store, input: &LobbyInput, target: Target) -> Result<Staged, ApiError> {
    let scratch = tempfile::tempdir()
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Cannot prepare the lobby map"))?;
    let staging = Store::open(scratch.path())?;
    let maps = MapStore::new(staging.clone());
    let platform = match input.template {
        LobbyTemplate::GhostHouse => manor::forecourt(target.profile.seed),
    };
    target.profile.check_metadata(&platform.metadata)?;
    let mut world = maps.stage_lobby(&platform)?;
    let dependencies = &target.profile.target.dependencies;
    if let Some(pack) = dependencies.pack {
        let bytes = store.blobs().get(pack).map_err(atoll_store::Error::from)?;
        staging
            .blobs()
            .put(&bytes)
            .map_err(atoll_store::Error::from)?;
        world = maps.stage_dependencies(world.id(), dependencies.clone())?;
    }
    let world = maps.portable(&world)?;
    let time = atoll_world::lobby_time(&platform.metadata.fields)?;
    let (settings, entries) = content::entries(&target, world.id(), &platform.metadata)?;
    Ok(Staged {
        target,
        world,
        time,
        settings,
        entries,
    })
}

type Rows = BTreeMap<ContentId, (RevisionMetadata, Value)>;

impl Staged {
    fn install(&self, tx: &impl ReadTransaction, batch: &DraftBatch) -> Result<bool, ApiError> {
        for entry in &self.entries {
            match batch.schema(tx, entry.schema, entry.version) {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => return Ok(true),
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    fn propose(
        &self,
        tx: &impl ReadTransaction,
        cms: &Kraken,
        batch: &DraftBatch,
    ) -> Result<Rows, ApiError> {
        let mut rows = Rows::new();
        for entry in &self.entries {
            let row = batch.preview_builtin(
                tx,
                cms,
                entry.id,
                entry.key.clone(),
                (entry.schema, entry.version),
                &entry.payload,
            )?;
            rows.insert(entry.id, (row, entry.payload.clone()));
        }
        let overlay = rows
            .iter()
            .map(|(&id, (row, _))| (id, row.clone()))
            .collect();
        for (row, _) in rows.values() {
            batch.check(tx, row, &overlay)?;
        }
        Ok(rows)
    }

    fn approved(
        &self,
        ctx: &Context,
        tx: &impl ReadTransaction,
        maps: &MapStore,
        settings: &RevisionMetadata,
    ) -> Result<Option<MapRelease>, ApiError> {
        let t = &self.target;
        let Some(source) = lobby_map(tx, t.network, t.template, settings)? else {
            return Ok(None);
        };
        let principal = &ctx.principal;
        source.authorize(
            maps,
            tx,
            &principal.scope,
            &principal.id,
            MapAction::Release,
        )?;
        let MapSelector::Release(id) = source.selector else {
            return Err(conflict("Select an immutable lobby map"));
        };
        let approved = maps.map_release(tx, &principal.scope, &principal.id, source.map, id)?;
        if approved.candidate.revision != self.world.id() || approved.profile.profile != t.profile {
            return Err(conflict("The approved map does not match this lobby"));
        }
        Ok(Some(approved))
    }

    fn settings<'a>(&self, rows: &'a Rows) -> Result<&'a RevisionMetadata, ApiError> {
        rows.get(&self.settings)
            .map(|(row, _)| row)
            .ok_or_else(|| conflict("Missing lobby settings"))
    }
}

struct Scaffold;

// The registry checks a saved receipt after prepare. A retry of a successful
// apply must still return it, even though its draft now occupies the lobby.
struct Preparation(Result<Arc<Staged>, ApiError>);

impl Preparation {
    fn get(&self) -> Result<&Staged, ApiError> {
        self.0.as_deref().map_err(Clone::clone)
    }
}

impl Operation for Scaffold {
    type Input = LobbyInput;
    type Output = LobbyDraft;
    const NAME: &'static str = "lobby.scaffold";
    const SUMMARY: &'static str = "Make a lobby for an open game";
    const DESCRIPTION: &'static str = "Bake and approve the map and prepare a dev draft with the route, caretaker, signs, sounds and scenes. The lobby follows the release after review and publication.";
    const CAPABILITY: &'static str = EDIT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Scaffold {
    fn normalized_input(input: &LobbyInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(_: &LobbyInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok([
            READ,
            "network.read",
            "network.write",
            "maps.read",
            "maps.write",
            "maps.release",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect())
    }

    fn prepare(&self, ctx: &Context, input: &LobbyInput) -> Result<Context, ApiError> {
        let store = &ctx.service::<WriteServices>()?.store;
        let resolved = store.read(|tx| {
            for grant in Self::related_grants(input, tx)? {
                ctx.principal.authorize_related(&grant, None)?;
            }
            Ok(target(ctx, input, tx)?)
        });
        let staged = resolved
            .map_err(ApiError::from)
            .and_then(|t| stage(store, input, t))
            .map(Arc::new);
        Ok(ctx.clone().with_service(Preparation(staged)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &LobbyInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let resolved = target(ctx, input, tx)?;
        let fresh;
        let staged = if let Ok(preparation) = ctx.service::<Preparation>() {
            let staged = preparation.get()?;
            if staged.target != resolved {
                return Err(conflict("The lobby or game changed. Plan again."));
            }
            staged
        } else {
            fresh = stage(&ctx.service::<WriteServices>()?.store, input, resolved)?;
            &fresh
        };
        let cms = kraken::service(ctx)?;
        let batch = DraftBatch::load(tx, &cms, None)?;
        let install = staged.install(tx, &batch)?;
        if install {
            ctx.principal.authorize("cms.review", None)?;
            let actor = kraken::actor(ctx)?;
            InstallInteractionSchemas {}.preview(tx, &cms, actor)?;
            InstallPackSchemas {}.preview(tx, &cms, actor)?;
            InstallGameplaySchemas {}.preview(tx, &cms, actor)?;
        }
        let rows = staged.propose(tx, &cms, &batch)?;
        let maps = MapStore::new(ctx.service::<WriteServices>()?.store.clone());
        let reuse = staged
            .approved(ctx, tx, &maps, staged.settings(&rows)?)?
            .map(|release| release.id);
        let mut previous = BTreeMap::new();
        for entry in &staged.entries {
            if let Some(row) = batch.lookup(tx, &entry.key)? {
                previous.insert(row.key.to_string(), (row.revision, row.digest));
            }
        }
        let t = &staged.target;
        let entries = staged
            .entries
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>();
        let mut warnings = Vec::new();
        if t.on_trial {
            warnings.push(format!(
                "Release {} is still on trial in Kraken. If Kraken withdraws it, the gate will close until you launch another release.",
                t.release
            ));
        }
        if !previous.is_empty() {
            warnings.push(
                "The proposal replaces the listed entries, including their translations.".into(),
            );
        }
        Ok(Preview {
            observed: json!({"target":hash(t)?, "world":staged.world.id(), "entries":hash(&staged.entries)?,
                "previous":hash(&previous)?, "draft":batch.observed()?, "install":install, "reuse":reuse}),
            impact: Impact {
                resources: t
                    .followers
                    .keys()
                    .map(ToString::to_string)
                    .chain(std::iter::once(t.destination.to_string()))
                    .collect(),
                changes: json!({
                    "template":input.template, "key":input.key, "lobby":t.lobby, "destination":t.destination,
                    "groups": t.followers,
                    "game_release":t.release, "on_trial":t.on_trial, "previous_revision":t.previous_revision, "seed":t.profile.seed,
                    "map_release":{"world":staged.world.id(), "approve":reuse.is_none(), "reuse":reuse, "time":staged.time,
                        "lighting":"Bake sky and block light once off the servers. The lobby reads the saved light."},
                    "entries":entries, "replace":previous, "install_schemas":install, "environment":"dev"
                }),
                approvals: consent(ctx),
                warnings,
                affected_players: Some(0),
                recovery: vec![format!(
                    "Discard this draft or roll the lobby back to revision {} after publication.",
                    t.previous_revision
                )],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        _: LobbyInput,
        tx: &mut WriteTx,
    ) -> Result<LobbyDraft, ApiError> {
        crate::support::person_applies(ctx)?;
        let staged = ctx.service::<Preparation>()?.get()?;
        let t = &staged.target;
        let cms = kraken::service(ctx)?;
        let who = operations::attribution(ctx)?;
        if staged.install(tx, &DraftBatch::load(tx, &cms, None)?)? {
            let actor = kraken::actor(ctx)?;
            InstallInteractionSchemas {}
                .preview(tx, &cms, actor)?
                .commit_audited(tx, &cms, Self::NAME, who.clone())?;
            InstallPackSchemas {}
                .preview(tx, &cms, actor)?
                .commit_audited(tx, &cms, Self::NAME, who.clone())?;
            InstallGameplaySchemas {}
                .preview(tx, &cms, actor)?
                .commit_audited(tx, &cms, Self::NAME, who.clone())?;
        }
        let batch = DraftBatch::load(tx, &cms, None)?;
        let rows = staged.propose(tx, &cms, &batch)?;
        let settings = staged.settings(&rows)?;
        let maps = MapStore::new(ctx.service::<WriteServices>()?.store.clone());
        let release = if let Some(approved) = staged.approved(ctx, tx, &maps, settings)? {
            approved
        } else {
            let world = maps.keep(tx, &staged.world)?;
            operations::publish_world(tx, &maps, ctx, None, "Manor forecourt", &world, &t.profile)?
        };
        bind_lobby_map(
            tx,
            t.network,
            t.template,
            settings,
            &release,
            t.followers.keys().copied().collect(),
        )?;
        let draft = batch.save(tx, &cms, who, rows)?;
        tx.put(DRAFTS, &(t.network, t.template), &draft.id, None)?;
        Ok(LobbyDraft {
            draft_id: draft.id,
            edit_version: draft.edit_version,
            lobby: t.lobby,
            previous_revision: t.previous_revision,
            destination: t.destination,
            map: release.candidate.map,
            map_release: release.id,
        })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Scaffold)?;
    registry.set_budget(Scaffold::NAME, Duration::from_secs(60));
    Ok(())
}
