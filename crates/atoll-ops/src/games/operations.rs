//! Templates, the scaffold, pushed components and the state of a game.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use atoll_control::{
    Group, GroupRef, Instance, ListInstances, Phase, Policy, Query, RolloutStatus,
};
use atoll_kraken::{
    DraftId, DraftStatus, Kraken, RevisionMetadata,
    builtin::{FONT, GAME, HUD, ITEM, KIT, MAP, REWARD, SOUND, VERSION},
    history::{Attribution, Reason},
    operations::{Change as _, DraftBatch, InstallGameplaySchemas, InstallPackSchemas, Submission},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use atoll_world::{
    GameArena, MapId, MapRelease, MapStore, PortableWorld, Prepared, PreparedEdit,
    ValidationProfile,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Build, COMPONENT_BYTES, MAX_GAMES, Pushed, Record, Scenario, SuiteBy, conflict, consent,
    definition::{
        self, BotMap, BuildManifest, Candidate, Generated, Source, content_id, content_key,
        generate, resolve,
    },
    dev_name, hash, lab, record, records, save, saved_map,
    template::{Issue, Template, TemplateInfo, Values, refuse},
    trial::Report,
};
use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices,
    kraken::{self, EDIT, READ},
    mutation::VerifiedReview,
    uploads::{self, FileUploadId},
};

const MAPS: [&str; 2] = ["maps.write", "maps.release"];
/// Generating and checking the world grows with its size.
const BUDGET: Duration = Duration::from_secs(60);

/// Name an existing game.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GameRef {
    /// Key given to `game.scaffold`.
    pub(super) key: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

struct ListTemplates;

impl Operation for ListTemplates {
    type Input = Nothing;
    type Output = Vec<TemplateInfo>;
    const NAME: &'static str = "game.template.list";
    const SUMMARY: &'static str = "List the game templates with every value a creator can choose";
    const DESCRIPTION: &'static str =
        "Each template lists its numbers with bounds and the values it uses when one is left out.";
    const CAPABILITY: &'static str = READ;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for ListTemplates {
    async fn execute(&self, _: &Context, _: Nothing) -> Result<Vec<TemplateInfo>, ApiError> {
        Ok(Template::ALL.into_iter().map(Template::info).collect())
    }
}

/// Make a game, or change one that was made from the same template.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScaffoldInput {
    /// Template name.
    template: Template,
    /// Short name of the game: 1 to 32 lowercase letters, digits, `-` or `_`.
    #[schemars(length(min = 1, max = 32))]
    key: String,
    /// Display name.
    #[schemars(length(min = 1, max = 64))]
    name: String,
    /// Choose a saved branch or "template". Omit to keep the current choice and revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    map: Option<saved_map::Choice>,
    /// Chosen values. The template's own are used for all others.
    #[serde(default)]
    values: Values,
    /// Seed of the test matches and any generated terrain.
    #[serde(default = "first_seed")]
    seed: u64,
}

fn first_seed() -> u64 {
    1
}

/// An entry in the draft.
#[derive(Debug, Serialize, JsonSchema)]
struct WrittenEntry {
    key: String,
    id: ContentId,
    schema: String,
    revision: u64,
}

/// Result of a scaffold or a push.
#[derive(Debug, Serialize, JsonSchema)]
struct Written {
    /// Saved source used for this game, even if the branch later moves.
    #[serde(skip_serializing_if = "Option::is_none")]
    source_map: Option<saved_map::Pin>,
    /// Draft with the entries.
    draft_id: Option<DraftId>,
    /// Entries the draft changes.
    entries: Vec<WrittenEntry>,
    /// Generated manifest.
    manifest: BuildManifest,
    /// Digest of the manifest's JSON.
    #[schemars(with = "String")]
    manifest_digest: BlobId,
}

/// The world and the entries of a scaffold. Nothing of it is stored before
/// the plan and its approval were checked.
struct Staged {
    assets: crate::assets::bundled::Files,
    values: Values,
    world: World,
    component: BlobId,
    /// The template's component, unless the author's own is pinned.
    ready: Option<Vec<u8>>,
    pushed: Option<Pushed>,
    generated: Generated,
}

enum World {
    Built(PortableWorld),
    Saved(saved_map::Selection, Box<GameArena>),
}

impl World {
    fn selection(&self) -> Option<&saved_map::Selection> {
        match self {
            Self::Built(_) => None,
            Self::Saved(selection, _) => Some(selection),
        }
    }

    // A changed source always gets its own copy and the source's current
    // policy. Never replace a creator's map or move a release between maps.
    fn reusable<'a>(&self, known: Option<&'a Record>) -> Option<&'a Record> {
        known.filter(|game| game.source_map.as_ref() == self.selection().map(|s| &s.pin))
    }
}

fn check_names(input: &ScaffoldInput) -> Vec<Issue> {
    let mut issues = Vec::new();
    if !(1..=32).contains(&input.key.len())
        || !input
            .key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        issues.push(Issue::new(
            "/key",
            "use 1 to 32 lowercase letters, digits, - or _",
        ));
    }
    if input.name.trim() != input.name
        || !(1..=64).contains(&input.name.len())
        || input.name.chars().any(char::is_control)
    {
        issues.push(Issue::new("/name", "use 1 to 64 bytes on one line"));
    }
    issues
}

/// Generate the game. Its world is written to a directory that goes away again.
fn stage(
    ctx: &Context,
    input: &ScaffoldInput,
    known: Option<&Record>,
    selected: Option<saved_map::Selection>,
) -> Result<Staged, ApiError> {
    let mut issues = check_names(input);
    let mut values = match input.template.resolve(&input.values) {
        Ok(values) => values,
        Err(more) => {
            issues.extend(more);
            return Err(refuse(&issues));
        }
    };
    if !issues.is_empty() {
        return Err(refuse(&issues));
    }
    if known.is_some_and(|record| record.template != input.template) {
        return Err(conflict(
            "This key belongs to a game from another template. Choose another key.",
        ));
    }
    let failed = |_| ApiError::new(ErrorCode::Unavailable, "Cannot prepare the world");
    let scratch = tempfile::tempdir().map_err(failed)?;
    // A pushed build stays pinned. The form does not undo an author's work.
    let (component, ready, pushed) = match known {
        Some(record) if record.pushed.is_some() => (record.component, None, record.pushed.clone()),
        _ => {
            let bytes = lab(ctx)?.component(input.template)?;
            (BlobId::digest(&bytes), Some(bytes), None)
        }
    };
    let staging = Store::open(scratch.path())?;
    let (world, revision, map) = if let Some(selected) = selected {
        let (map, arena) =
            selected.metadata(ctx, input.template, &values, input.values.players.is_some())?;
        if input.values.players.is_none() {
            values.players = values.players.map(|n| n.min(map.metadata.players.max));
            values = input
                .template
                .resolve(&values)
                .map_err(|issues| refuse(&issues))?;
        }
        let revision = selected.pin.revision;
        (World::Saved(selected, Box::new(arena)), revision, map)
    } else {
        let platform = input.template.world(&values, input.seed);
        let maps = MapStore::new(staging.clone());
        let world = maps.portable(&maps.stage_platform(&platform)?)?;
        let revision = world.id();
        let map = BotMap::load(&staging, input.template, revision, platform.metadata)?;
        (World::Built(world), revision, map)
    };
    let generated = generate(&Source {
        template: input.template,
        key: &input.key,
        name: &input.name,
        values: &values,
        seed: input.seed,
        component,
        world: revision,
        map: &map,
        pushed: pushed.as_ref(),
    })?;
    if let Err(issues) = generated
        .manifest
        .scenario
        .check(&generated.manifest.guest.settings)
    {
        return Err(refuse(&issues));
    }
    Ok(Staged {
        assets: crate::assets::bundled::Files::prepare(&staging, &generated.files)?,
        values,
        world,
        component,
        ready,
        pushed,
        generated,
    })
}

/// The template with its own values: its world in `store`, and the settings
/// and the suite that belong to it. For a project on an author's disk.
pub fn starter(store: &Store, template: Template) -> Result<BuildManifest, ApiError> {
    let values = template
        .resolve(&Values::default())
        .map_err(|issues| refuse(&issues))?;
    let platform = template.world(&values, first_seed());
    let world = MapStore::new(store.clone()).stage_platform(&platform)?;
    let generated = generate(&Source {
        template,
        key: template.name(),
        name: template.name(),
        values: &values,
        seed: first_seed(),
        component: BlobId::digest(&[]),
        world: world.id(),
        map: &BotMap::load(store, template, world.id(), platform.metadata)?,
        pushed: None,
    })?;
    Ok(generated.manifest)
}

fn staged(
    ctx: &Context,
    input: &ScaffoldInput,
    tx: &impl ReadTransaction,
    known: Option<&Record>,
) -> Result<Arc<Staged>, ApiError> {
    let selected = saved_map::select(
        ctx,
        tx,
        known,
        input.template,
        input.map.as_ref(),
        &input.name,
    )?;
    if let Ok(prepared) = ctx.service::<Preparation>() {
        let staged = prepared.0.as_ref().map_err(ApiError::clone)?;
        if staged.world.selection() != selected.as_ref() {
            return Err(conflict("The map changed. Review the game again."));
        }
        return Ok(staged.clone());
    }
    Ok(Arc::new(stage(ctx, input, known, selected)?))
}

// A retry gets the authorized receipt even after the source branch has moved.
struct Preparation(Result<Arc<Staged>, ApiError>);

/// Who writes the entries, tied to the plan.
pub(crate) fn attribution(ctx: &Context) -> Result<Attribution, ApiError> {
    let actor = kraken::actor(ctx)?;
    let mut who = Attribution::account(actor.account);
    who.delegation = actor.agent;
    who.correlation = Some(ctx.request_id);
    if let Some((plan, _)) = &ctx.committing {
        who.reason = Reason::Plan(*plan);
    }
    Ok(who)
}

/// The game's draft while it can take changes. A closed draft gives a new one.
pub(super) fn open_draft(
    cms: &Kraken,
    known: Option<&Record>,
) -> Result<Option<DraftId>, ApiError> {
    let Some(id) = known.and_then(|record| record.draft) else {
        return Ok(None);
    };
    Ok(match cms.draft(id)?.status {
        DraftStatus::Published(_) | DraftStatus::Discarded => None,
        _ => Some(id),
    })
}

fn schema_version(schema: &str) -> u32 {
    match schema {
        GAME => atoll_kraken::builtin::GAME_VERSION,
        MAP => atoll_kraken::builtin::MAP_VERSION,
        _ => VERSION,
    }
}

fn missing_schemas(
    tx: &impl ReadTransaction,
    cms: &Kraken,
    bundled: bool,
) -> Result<bool, ApiError> {
    let batch = DraftBatch::load(tx, cms, None)?;
    let extras = bundled.then_some([FONT, HUD, SOUND]).into_iter().flatten();
    for schema in [GAME, MAP, KIT, REWARD, ITEM].into_iter().chain(extras) {
        match batch.schema(tx, schema, schema_version(schema)) {
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::NotFound => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// The error of a generated entry, at the form field it came from.
fn at_field(entry: &definition::Entry, values: &Values, error: ApiError) -> ApiError {
    let path = error.details["path"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let material = entry.payload["material"].as_str();
    let field = values.kits.iter().find_map(|(team, stacks)| {
        let i = stacks
            .iter()
            .position(|stack| Some(stack.item.as_str()) == material)?;
        Some(format!("/values/kits/{team}/{i}/item"))
    });
    refuse(&[Issue {
        entry: Some(entry.key.to_string()),
        ..Issue::new(field.unwrap_or(path), error.message)
    }])
}

/// Store a component. Only for an apply that passed its checks: from then on
/// a server template can name it.
fn keep(ctx: &Context, component: &[u8]) -> Result<(), ApiError> {
    ctx.service::<WriteServices>()?
        .store
        .blobs()
        .put(component)
        .map_err(atoll_store::Error::from)?;
    Ok(())
}

/// The map that a new version of the game's world goes to: its own, unless
/// somebody has built on that one or archived it since. Then the game gets a
/// new map, and what they made stays as it is.
fn own_map(
    tx: &impl ReadTransaction,
    maps: &MapStore,
    ctx: &Context,
    known: Option<&Record>,
    world: BlobId,
) -> Result<Option<MapId>, ApiError> {
    let Some(record) = known else {
        return Ok(None);
    };
    let (scope, who) = (&ctx.principal.scope, &ctx.principal.id);
    let own = maps.may_replace(tx, scope, who, record.map, record.world)?
        && !maps
            .release_index(tx, scope, who, record.map)?
            .candidates
            .values()
            .any(|c| c.published.is_none())
        && (record.world == world
            || !records(tx, super::network(ctx)?)?.values().any(|game| {
                game.source_map
                    .as_ref()
                    .is_some_and(|pin| pin.map == record.map)
            }));
    Ok(own.then_some(record.map))
}

// A discarded draft can leave another profile configured on this copy.
// Only the immutable release pinned by the restored game can be reused.
fn matching_release(
    tx: &impl ReadTransaction,
    maps: &MapStore,
    ctx: &Context,
    known: Option<&Record>,
    world: BlobId,
    profile: &ValidationProfile,
) -> Result<Option<MapRelease>, ApiError> {
    let Some(record) = known.filter(|record| record.world == world) else {
        return Ok(None);
    };
    let release = maps.map_release(
        tx,
        &ctx.principal.scope,
        &ctx.principal.id,
        record.map,
        record.map_release,
    )?;
    Ok(
        (release.candidate.revision == world && release.profile.profile == *profile)
            .then_some(release),
    )
}

/// The map release that a plan approves, if its apply will write one.
fn planned_release(
    tx: &impl ReadTransaction,
    ctx: &Context,
    known: Option<&Record>,
    world: BlobId,
    component: BlobId,
    seed: u64,
) -> Result<Value, ApiError> {
    let maps = MapStore::new(ctx.service::<WriteServices>()?.store.clone());
    let own = own_map(tx, &maps, ctx, known, world)?;
    if matching_release(
        tx,
        &maps,
        ctx,
        known.filter(|_| own.is_some()),
        world,
        &profile(ctx, component, seed)?,
    )?
    .is_some()
    {
        return Ok(Value::Null);
    }
    Ok(json!({
        "map": own,
        "world": world,
        "component": component,
        "effect": "Approves this world and publishes it as a map release",
    }))
}

/// The map release of this world and component: the recorded one if both are
/// the same, else a new one, on the game's map if that can take the world.
pub(super) fn publish_world(
    tx: &mut WriteTx,
    maps: &MapStore,
    ctx: &Context,
    known: Option<&Record>,
    name: &str,
    world: &Prepared,
    profile: &ValidationProfile,
) -> Result<MapRelease, ApiError> {
    let scope = &ctx.principal.scope;
    let who = &ctx.principal.id;
    let own = own_map(tx, maps, ctx, known, world.id())?;
    let replaced = known.filter(|record| own.is_some() && record.world != world.id());
    let map = match (own, known) {
        (Some(map), _) => map,
        (None, Some(previous)) if previous.world == world.id() => {
            maps.clone_release(
                tx,
                scope,
                who,
                (previous.map, previous.map_release),
                name,
                Some("Games"),
            )?
            .id
        }
        (None, _) => maps.create(tx, scope, name, Some("Games"), world)?.id,
    };
    if let Some(record) = replaced {
        maps.replace_world(tx, scope, who, map, record.world, world)?;
    }
    publish_on(
        tx,
        maps,
        ctx,
        known.filter(|_| own.is_some()),
        map,
        (world.id(), None),
        profile,
    )
}

fn publish_saved(
    tx: &mut WriteTx,
    maps: &MapStore,
    ctx: &Context,
    previous: Option<&Record>,
    name: &str,
    arena: &GameArena,
    profile: &ValidationProfile,
) -> Result<MapRelease, ApiError> {
    let revision = arena.revision();
    let own = own_map(tx, maps, ctx, previous, revision)?;
    let map = if let Some(id) = own {
        id
    } else {
        let copy = if let Some(game) = previous {
            maps.clone_release(
                tx,
                &ctx.principal.scope,
                &ctx.principal.id,
                (game.map, game.map_release),
                name,
                Some("Games"),
            )?
        } else {
            ctx.service::<PreparedEdit>()?.commit(maps, tx)?
        };
        if copy.revision("main")? != revision {
            return Err(conflict("The map changed. Review the game again."));
        }
        copy.id
    };
    publish_on(
        tx,
        maps,
        ctx,
        previous.filter(|_| own.is_some()),
        map,
        (revision, Some(arena)),
        profile,
    )
}

fn publish_on(
    tx: &mut WriteTx,
    maps: &MapStore,
    ctx: &Context,
    known: Option<&Record>,
    map: MapId,
    (world, arena): (BlobId, Option<&GameArena>),
    profile: &ValidationProfile,
) -> Result<MapRelease, ApiError> {
    let scope = &ctx.principal.scope;
    let who = &ctx.principal.id;
    if let Some(release) = matching_release(tx, maps, ctx, known, world, profile)? {
        return Ok(release);
    }
    let before = maps.release_index(tx, scope, who, map)?.profile;
    if before
        .as_ref()
        .is_none_or(|before| before.profile != *profile)
    {
        maps.configure(
            tx,
            scope,
            who,
            map,
            before.map(|before| before.digest),
            profile,
        )?
        .commit(tx)?;
    }
    let key = maps
        .submit(tx, scope, who, map, "main", world)?
        .commit(tx)?
        .key();
    // The plan of this operation is the review of the game's own map.
    // A staff session gives it by applying the plan. The plan of a token was
    // confirmed by someone else, and the approval is theirs.
    let reviewer = ctx
        .service::<VerifiedReview>()
        .map_or(who.as_str(), |review| review.reviewer.as_str());
    let release = maps.publish_game(tx, scope, who, reviewer, key, arena)?;
    crate::hooks::events::map_published(tx, scope, map, release.id)?;
    Ok(release)
}

fn profile(ctx: &Context, component: BlobId, seed: u64) -> Result<ValidationProfile, ApiError> {
    let mut profile = ValidationProfile::vanilla(lab(ctx)?.runtime().pin);
    profile.game = Some(component);
    profile.seed = seed;
    Ok(profile)
}

type Rows = BTreeMap<ContentId, (RevisionMetadata, Value)>;

/// Add an entry to the proposal, unless the draft or the saved head already
/// has these bytes. Returns the revision others pin.
fn propose(
    tx: &impl ReadTransaction,
    batch: &DraftBatch,
    rows: &mut Rows,
    id: ContentId,
    key: atoll_kraken::ContentKey,
    schema: &str,
    payload: Value,
) -> Result<u64, ApiError> {
    let definition = batch.schema(tx, schema, schema_version(schema))?;
    let row = batch.propose(tx, id, key.clone(), &definition, &payload)?;
    let saved = match batch.pending().get(&id) {
        Some(row) => Some(row.clone()),
        None => batch.lookup(tx, &key)?,
    };
    if let Some(saved) = saved
        && saved.schema_version == row.schema_version
        && saved.digest == row.digest
        && !saved.tombstone
    {
        return Ok(saved.revision);
    }
    let revision = row.revision;
    rows.insert(id, (row, payload));
    Ok(revision)
}

/// Results of matches are stored by the game a server names. A second game
/// with the name of an existing one would write into its results.
fn refuse_taken(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    key: &str,
) -> Result<(), ApiError> {
    let store = &ctx.service::<WriteServices>()?.store;
    let templates = atoll_control::ListTemplates {
        network_id: network,
    }
    .query(tx, crate::control::boundary(ctx)?)?;
    let pins = templates
        .iter()
        .flat_map(|template| template.revisions.values())
        .filter_map(|manifest| manifest.game_manifest)
        .collect::<std::collections::HashSet<_>>();
    for pin in pins {
        let bytes = store.blobs().get(pin).map_err(atoll_store::Error::from)?;
        let game = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|manifest| manifest["game"].as_str().map(str::to_owned));
        if game.is_some_and(|game| game == key || game == dev_name(key)) {
            return Err(refuse(&[Issue::new(
                "/key",
                "a server template of this network already runs a game with this name",
            )]));
        }
    }
    Ok(())
}

/// A bundled key is seeded only once. The author's pending version wins,
/// then the saved head. An unrelated key owner is never silently adopted.
fn retained(
    tx: &impl ReadTransaction,
    batch: &DraftBatch,
    generated: &Generated,
) -> Result<BTreeMap<String, BlobId>, ApiError> {
    let mut keep = BTreeMap::new();
    for entry in &generated.entries {
        if !generated
            .game
            .dependencies
            .iter()
            .any(|edge| edge.id == entry.id)
        {
            continue;
        }
        let current = match batch.pending().get(&entry.id) {
            Some(pending) => Some(pending.clone()),
            None => batch.lookup(tx, &entry.key)?,
        };
        if let Some(row) = current {
            if row.id != entry.id
                || row.key != entry.key
                || row.schema != entry.schema
                || row.tombstone
            {
                return Err(conflict(format!(
                    "The bundled key {} already belongs to another or retired entry",
                    entry.key
                )));
            }
            keep.insert(entry.key.to_string(), row.digest);
        }
    }
    Ok(keep)
}

struct Scaffold;

impl Operation for Scaffold {
    type Input = ScaffoldInput;
    type Output = Written;
    const NAME: &'static str = "game.scaffold";
    const SUMMARY: &'static str = "Make a playable game from a template, or change its values";
    const DESCRIPTION: &'static str = "Write a game and its dependencies to a Kraken draft. Choose a saved map branch to pin its current revision, omit map to keep the chosen revision, or pass \"template\" to return to the generated map. Nothing reaches players until launch.";
    const CAPABILITY: &'static str = EDIT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Scaffold {
    fn normalized_input(input: &ScaffoldInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn review_rules(
        ctx: &Context,
        input: &ScaffoldInput,
        tx: &impl ReadTransaction,
    ) -> Result<crate::ReviewRules, ApiError> {
        let mut grants: Vec<_> = [READ].iter().chain(&MAPS).map(|g| (*g).into()).collect();
        if matches!(input.map, Some(saved_map::Choice::Saved { .. }))
            || records(tx, super::network(ctx)?)?
                .remove(&input.key)
                .map(|game| game.effective(&kraken::service(ctx)?))
                .transpose()?
                .is_some_and(|game| game.source_map.is_some())
        {
            grants.push("maps.read".into());
        }
        if super::bundle::available(input.template) {
            grants.push("content.write".into());
        }
        Ok(crate::ReviewRules {
            related_grants: grants,
            ..Default::default()
        })
    }

    fn prepare(&self, ctx: &Context, input: &ScaffoldInput) -> Result<Context, ApiError> {
        let network = super::network(ctx)?;
        let store = &ctx.service::<WriteServices>()?.store;
        let mut prepared = ctx.clone();
        let result = store
            .read(|tx| {
                let known = records(tx, network)?
                    .remove(&input.key)
                    .map(|game| game.effective(&kraken::service(ctx)?))
                    .transpose()?;
                let staged = staged(ctx, input, tx, known.as_ref())?;
                if let World::Saved(selection, arena) = &staged.world
                    && staged.world.reusable(known.as_ref()).is_none()
                {
                    let maps = MapStore::new(store.clone());
                    let edit = selection.pin.edit(&input.name).prepare_game_copy(
                        &maps,
                        &ctx.principal.scope,
                        &ctx.principal.id,
                        arena,
                    )?;
                    prepared = prepared.clone().with_service(edit);
                }
                Ok(staged)
            })
            .map_err(ApiError::from);
        Ok(prepared.with_service(Preparation(result)))
    }

    fn replay(
        ctx: &Context,
        input: &ScaffoldInput,
        tx: &WriteTx,
        receipt: Value,
    ) -> Result<Value, ApiError> {
        record(ctx, tx, super::network(ctx)?, &input.key)?;
        if let Some(source) = receipt.get("source_map") {
            let pin: saved_map::Pin = serde_json::from_value(source.clone())
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot read the saved map"))?;
            pin.authorize(ctx, tx)?;
        }
        Ok(receipt)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ScaffoldInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let network = super::network(ctx)?;
        let cms = kraken::service(ctx)?;
        let actor = kraken::actor(ctx)?;
        let mut games = records(tx, network)?;
        let effective = games
            .remove(&input.key)
            .map(|game| game.effective(&cms))
            .transpose()?;
        let known = effective.as_ref();
        if known.is_none() && games.len() >= MAX_GAMES {
            return Err(conflict("This network has the most games it can hold"));
        }
        if known.is_none() {
            refuse_taken(ctx, tx, network, &input.key)?;
        }
        let staged = staged(ctx, input, tx, known)?;
        let install = missing_schemas(tx, &cms, super::bundle::available(input.template))?;
        let draft = open_draft(&cms, known)?;
        let batch = DraftBatch::load(tx, &cms, draft)?;
        let keep = retained(tx, &batch, &staged.generated)?;
        let assets = staged.assets.plan(ctx, tx)?;
        if install {
            if !ctx.principal.allows("cms.review") {
                return Err(ApiError::new(
                    ErrorCode::Forbidden,
                    "The game schemas are not installed",
                )
                .with_guidance("Ask staff to run kraken.schema.install_gameplay and kraken.schema.install_packs once."));
            }
            // Fails here, before the plan, for callers that are not staff.
            InstallGameplaySchemas {}.preview(tx, &cms, actor)?;
        } else {
            for entry in &staged.generated.entries {
                if keep.contains_key(entry.key.as_str()) {
                    continue;
                }
                propose(
                    tx,
                    &batch,
                    &mut Rows::new(),
                    entry.id,
                    entry.key.clone(),
                    entry.schema,
                    entry.payload.clone(),
                )
                .map_err(|error| at_field(entry, &staged.values, error))?;
            }
        }
        let manifest = &staged.generated.manifest;
        // A staff reviewer can read a pending plan without being able to read
        // the source map. Bind the full manifest to the digest, but keep the
        // named places, coordinates and bot route in the authorized receipt.
        let mut summary = crate::encode(manifest)?;
        let mut entry = crate::encode(&staged.generated.game)?;
        if staged.world.selection().is_some() {
            if let Some(fields) = summary.as_object_mut() {
                fields.remove("guest");
                fields.remove("scenario");
            }
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("map");
            }
        }
        let map_release = planned_release(
            tx,
            ctx,
            staged.world.reusable(known),
            manifest.world,
            manifest.component,
            input.seed,
        )?;
        Ok(Preview {
            observed: json!({
                "manifest": hash(manifest)?,
                "assets": hash(&assets)?,
                "retained": hash(&keep)?,
                "draft": batch.observed()?,
                "install": install,
                "known": known.map(hash).transpose()?,
                "source": staged.world.selection(),
            }),
            impact: Impact {
                resources: vec![format!("game:{}", input.key)],
                changes: json!({
                    "game": input.key,
                    "new": known.is_none(),
                    "copy_map": staged.world.selection().is_some() && !map_release.is_null() && map_release["map"].is_null(),
                    "dynamic_light": staged.values.dynamic_light,
                    "install_schemas": install,
                    "assets": assets,
                    "retained_entries": keep,
                    "entries": manifest.entries.keys()
                        .cloned()
                        .chain([content_key(&input.key, "map")?.to_string()])
                        .collect::<std::collections::BTreeSet<_>>(),
                    "manifest_digest": hash(manifest)?,
                    "manifest": summary,
                    // The manifest names the entry of the game only by its
                    // digest. This tells which of its fields change.
                    "entry": entry,
                    "map_release": map_release,
                }),
                approvals: consent(ctx),
                affected_players: Some(0),
                warnings: if known.is_some_and(|k| k.pushed.is_some()) {
                    vec!["The game keeps the build its author pushed.".into()]
                } else {
                    Vec::new()
                },
                recovery: vec!["Discard the draft to drop the entries.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ScaffoldInput,
        tx: &mut WriteTx,
    ) -> Result<Written, ApiError> {
        crate::support::person_applies(ctx)?;
        let network = super::network(ctx)?;
        let staged = ctx
            .service::<Preparation>()?
            .0
            .as_ref()
            .map_err(ApiError::clone)?;
        let cms = kraken::service(ctx)?;
        let who = attribution(ctx)?;
        if missing_schemas(tx, &cms, super::bundle::available(input.template))? {
            let actor = kraken::actor(ctx)?;
            InstallGameplaySchemas {}
                .preview(tx, &cms, actor)?
                .commit_audited(tx, &cms, Self::NAME, who.clone())?;
            InstallPackSchemas {}
                .preview(tx, &cms, actor)?
                .commit_audited(tx, &cms, Self::NAME, who.clone())?;
        }
        let known = records(tx, network)?
            .remove(&input.key)
            .map(|game| game.effective(&cms))
            .transpose()?;
        staged.assets.save(ctx, tx)?;
        let maps = MapStore::new(ctx.service::<WriteServices>()?.store.clone());
        if let Some(bytes) = &staged.ready {
            keep(ctx, bytes)?;
        }
        let previous = staged.world.reusable(known.as_ref());
        let profile = profile(ctx, staged.component, input.seed)?;
        let release = match &staged.world {
            World::Built(portable) => {
                let world = maps.keep(tx, portable)?;
                publish_world(tx, &maps, ctx, previous, &input.name, &world, &profile)?
            }
            World::Saved(_, arena) => {
                publish_saved(tx, &maps, ctx, previous, &input.name, arena, &profile)?
            }
        };
        let written = write_entries(
            tx,
            &cms,
            who,
            &input.key,
            known.as_ref(),
            &staged.generated,
            &release,
        )?;
        let draft = written.0;
        let manifest = staged.generated.manifest.clone();
        save(
            tx,
            network,
            &input.key,
            Record {
                before_draft: known.as_ref().and_then(Record::before_edit),
                name: input.name,
                template: input.template,
                values: staged.values.clone(),
                seed: input.seed,
                component: staged.component,
                pushed: staged.pushed.clone(),
                draft,
                map: release.candidate.map,
                map_release: release.id,
                world: manifest.world,
                source_map: staged.world.selection().map(|s| s.pin.clone()),
                candidate_sources: known
                    .as_ref()
                    .map(|k| k.candidate_sources.clone())
                    .unwrap_or_default(),
                reports: known
                    .as_ref()
                    .map(|k| k.reports.clone())
                    .unwrap_or_default(),
                builds: known.as_ref().map(|k| k.builds.clone()).unwrap_or_default(),
                dev_rooms: known
                    .as_ref()
                    .map(|k| k.dev_rooms.clone())
                    .unwrap_or_default(),
                servers: known.as_ref().and_then(|k| k.servers),
                live: known.as_ref().and_then(|k| k.live),
                live_name: known
                    .as_ref()
                    .filter(|k| k.live.is_some())
                    .map(|k| k.opened_name().to_owned()),
                published: known.map(|k| k.published).unwrap_or_default(),
            },
        )?;
        Ok(Written {
            source_map: staged.world.selection().map(|s| s.pin.clone()),
            draft_id: draft,
            entries: written.1,
            manifest_digest: hash(&manifest)?,
            manifest,
        })
    }
}

/// Save the generated entries in the game's draft.
fn write_entries(
    tx: &mut WriteTx,
    cms: &Kraken,
    who: Attribution,
    key: &str,
    known: Option<&Record>,
    generated: &Generated,
    release: &MapRelease,
) -> Result<(Option<DraftId>, Vec<WrittenEntry>), ApiError> {
    let draft = open_draft(cms, known)?;
    let batch = DraftBatch::load(tx, cms, draft)?;
    let keep = retained(tx, &batch, generated)?;
    let mut rows = Rows::new();
    for entry in &generated.entries {
        if keep.contains_key(entry.key.as_str()) {
            continue;
        }
        propose(
            tx,
            &batch,
            &mut rows,
            entry.id,
            entry.key.clone(),
            entry.schema,
            entry.payload.clone(),
        )?;
    }
    let map_key = content_key(key, "map")?;
    let map_id = content_id(&map_key);
    let payload = crate::encode(cms.project_release(release)?)?;
    let revision = propose(tx, &batch, &mut rows, map_id, map_key, MAP, payload)?;
    let mut game = generated.game.clone();
    game.map.revision = revision;
    let game_key = content_key(key, "game")?;
    propose(
        tx,
        &batch,
        &mut rows,
        content_id(&game_key),
        game_key,
        GAME,
        crate::encode(&game)?,
    )?;
    save_rows(tx, cms, who, batch, draft, rows)
}

fn save_rows(
    tx: &mut WriteTx,
    cms: &Kraken,
    who: Attribution,
    batch: DraftBatch,
    draft: Option<DraftId>,
    rows: Rows,
) -> Result<(Option<DraftId>, Vec<WrittenEntry>), ApiError> {
    if rows.is_empty() {
        return Ok((draft, Vec::new()));
    }
    let entries = rows
        .values()
        .map(|(row, _)| WrittenEntry {
            key: row.key.to_string(),
            id: row.id,
            schema: row.schema.clone(),
            revision: row.revision,
        })
        .collect();
    let saved = batch.save(tx, cms, who, rows)?;
    Ok((Some(saved.id), entries))
}

/// Pin a component that its author compiled.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PushInput {
    /// Existing game.
    key: String,
    /// Finished asset upload with the component's bytes.
    upload: FileUploadId,
    /// BLAKE3 digest of those bytes, as `atoll game build` prints it.
    #[schemars(with = "String")]
    digest: BlobId,
    /// Host capabilities the component calls. Those of the template if absent.
    #[serde(default)]
    capabilities: Option<std::collections::BTreeSet<String>>,
    /// Names requested by the game. Requires the secrets capability.
    /// No credentials are available in a test or granted by a push.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    /// The author's own suite. The one of the template if absent.
    #[serde(default)]
    scenario: Option<Scenario>,
}

/// The game with a new development build.
#[derive(Debug, Serialize, JsonSchema)]
struct PushOutput {
    /// Draft that pins the build.
    draft_id: Option<DraftId>,
    /// Entries the draft changes.
    entries: Vec<WrittenEntry>,
    /// Pinned component.
    #[schemars(with = "String")]
    component: BlobId,
}

/// The suite of a build.
#[derive(Clone, Serialize)]
struct Exam {
    #[serde(rename = "suite")]
    by: SuiteBy,
    capabilities: std::collections::BTreeSet<String>,
    secrets: Vec<String>,
    scenario: Scenario,
}

/// A component that passed its checks, with what its author states about it.
struct Checked {
    arena: Option<GameArena>,
    warnings: Vec<String>,
    bytes: Vec<u8>,
    before: Exam,
    after: Exam,
}

type PushCheck = Result<Arc<Checked>, ApiError>;

struct Push;

impl Push {
    /// Read the upload, check it and start it once. Nothing is stored.
    fn check(ctx: &Context, input: &PushInput) -> Result<Checked, ApiError> {
        if !input.secrets.is_empty()
            && input
                .capabilities
                .as_ref()
                .is_none_or(|caps| !caps.contains("secrets"))
        {
            return Err(refuse(&[Issue::new(
                "/capabilities",
                "Request the secrets capability to name credentials",
            )]));
        }
        let mut names = std::collections::BTreeSet::new();
        if input.secrets.len() > atoll_control::MAX_SERVICE_SECRETS
            || input
                .secrets
                .iter()
                .any(|name| !atoll_control::valid_secret_name(name) || !names.insert(name))
        {
            return Err(refuse(&[Issue::new(
                "/secrets",
                "Use up to 16 distinct secret names of 1 to 64 lowercase letters, digits, dots, dashes or underscores",
            )]));
        }
        let store = &ctx.service::<WriteServices>()?.store;
        let network = super::network(ctx)?;
        let known = store.read(|tx| Ok(record(ctx, tx, network, &input.key)?))?;
        let (bytes, _) = uploads::asset_bytes(store, &ctx.principal, input.upload)?;
        if bytes.len() > COMPONENT_BYTES {
            return Err(refuse(&[Issue::new(
                "/upload",
                "a component has at most 8 MiB",
            )]));
        }
        if BlobId::digest(&bytes) != input.digest {
            return Err(refuse(&[Issue::new(
                "/digest",
                "the uploaded bytes have another digest",
            )]));
        }
        let cms = kraken::service(ctx)?;
        let runtime = lab(ctx)?.runtime();
        let now = store.read(|tx| {
            let rows = current(ctx, tx, &cms, &input.key, &known)?;
            Ok(resolve(tx, ctx, &cms, &known, &input.key, &rows, runtime)?
                .map_err(|issues| refuse(&issues))?)
        })?;
        let guest = now.guest;
        let scenario = match &input.scenario {
            Some(script) => script.clone(),
            None if now.suite == SuiteBy::Template => now.scenario.clone(),
            None => known
                .template
                .scenario_for(&guest.settings, known.seed, &now.bot_map)
                .map_err(|issue| refuse(&[issue]))?,
        };
        scenario
            .check(&guest.settings)
            .map_err(|issues| refuse(&issues))?;
        let manifest = super::GuestManifest {
            version: definition::version_label(input.digest),
            capabilities: input
                .capabilities
                .clone()
                .unwrap_or_else(|| known.template.capabilities()),
            secrets: input.secrets.clone(),
            settings: guest.settings,
            game: guest.game,
        };
        let mut warnings = lab(ctx)?.check(&manifest, bytes.clone())?;
        warnings.push("Earlier test reports do not count for the new build.".into());
        let arena = known
            .source_map
            .as_ref()
            .map(|_| {
                let maps = MapStore::new(store.clone());
                let blocks = now
                    .bot_map
                    .blocks
                    .as_ref()
                    .ok_or_else(|| conflict("The map changed. Review the game again."))?;
                maps.prepare_game_arena(&blocks.snapshot, lab(ctx)?.runtime().pin)
                    .map_err(crate::maps::diagnostic)
            })
            .transpose()?;
        Ok(Checked {
            arena,
            warnings,
            bytes,
            before: Exam {
                by: now.suite,
                capabilities: guest.capabilities,
                secrets: guest.secrets,
                scenario: now.scenario,
            },
            after: Exam {
                by: SuiteBy::of(input.scenario.as_ref()),
                capabilities: manifest.capabilities.clone(),
                secrets: manifest.secrets,
                scenario,
            },
        })
    }
}

impl Operation for Push {
    type Input = PushInput;
    type Output = PushOutput;
    const NAME: &'static str = "game.build.push";
    const SUMMARY: &'static str = "Pin an uploaded component as the development build of a game";
    const DESCRIPTION: &'static str = "Check the digest, the size and that the bytes are a game component this host runs, and start it once under limits. Then the game's draft pins it. Upload the component as an asset first, or use atoll game push.";
    const CAPABILITY: &'static str = EDIT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

impl Mutation for Push {
    fn normalized_input(input: &PushInput, _: &Value) -> Result<Value, ApiError> {
        crate::encode(input)
    }

    fn related_grants(_: &PushInput, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok([READ, "content.write"]
            .iter()
            .chain(&MAPS)
            .map(|g| (*g).into())
            .collect())
    }

    fn prepare(&self, ctx: &Context, input: &PushInput) -> Result<Context, ApiError> {
        super::network(ctx)?;
        // Defer validation errors until after the receipt lookup.
        let checked = Self::check(ctx, input).map(Arc::new);
        Ok(ctx.clone().with_service(checked))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &PushInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let checked = match ctx.service::<PushCheck>() {
            Ok(result) => result.clone()?,
            Err(_) => Arc::new(Self::check(ctx, input)?),
        };
        let network = super::network(ctx)?;
        let known = record(ctx, tx, network, &input.key)?;
        let cms = kraken::service(ctx)?;
        let batch = DraftBatch::load(tx, &cms, open_draft(&cms, Some(&known))?)?;
        Ok(Preview {
            observed: json!({
                "upload": uploads::observe(tx, &ctx.principal, input.upload)?,
                "known": hash(&known)?,
                "draft": batch.observed()?,
            }),
            impact: Impact {
                resources: vec![format!("game:{}", input.key)],
                changes: json!({
                    "game": input.key,
                    "component": {"before": known.component, "after": input.digest},
                    "before": checked.before,
                    "after": checked.after,
                    "map_release": planned_release(
                        tx,
                        ctx,
                        Some(&known),
                        known.world,
                        input.digest,
                        known.seed,
                    )?,
                }),
                approvals: consent(ctx),
                affected_players: Some(0),
                warnings: checked.warnings.clone(),
                recovery: vec!["Push the earlier component again.".into()],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: PushInput,
        tx: &mut WriteTx,
    ) -> Result<PushOutput, ApiError> {
        crate::support::person_applies(ctx)?;
        let network = super::network(ctx)?;
        let mut known = record(ctx, tx, network, &input.key)?;
        let cms = kraken::service(ctx)?;
        let maps = MapStore::new(ctx.service::<WriteServices>()?.store.clone());
        uploads::consume(tx, &ctx.principal, input.upload)?;
        let checked = ctx.service::<PushCheck>()?.clone()?;
        keep(ctx, &checked.bytes)?;
        let pushed = Pushed {
            capabilities: input
                .capabilities
                .unwrap_or_else(|| known.template.capabilities()),
            secrets: input.secrets,
            scenario: input.scenario,
        };
        let profile = profile(ctx, input.digest, known.seed)?;
        let release = if let Some(arena) = &checked.arena {
            if arena.revision() != known.world {
                return Err(conflict("The map changed. Review the game again."));
            }
            publish_saved(tx, &maps, ctx, Some(&known), &known.name, arena, &profile)?
        } else {
            publish_world(
                tx,
                &maps,
                ctx,
                Some(&known),
                &known.name,
                &maps.verify(known.world)?,
                &profile,
            )?
        };
        let draft = open_draft(&cms, Some(&known))?;
        known.before_draft = known.before_edit();
        known.component = input.digest;
        known.pushed = Some(pushed);
        known.draft = draft;
        let rows = current(ctx, tx, &cms, &input.key, &known)?;
        let game_key = content_key(&input.key, "game")?;
        let game_id = content_id(&game_key);
        let mut game = rows
            .get(&game_id)
            .ok_or_else(|| conflict("The entry of this game does not exist"))?
            .game_payload()
            .into_owned();
        let batch = DraftBatch::load(tx, &cms, draft)?;
        let mut changes = Rows::new();
        let map_key = content_key(&input.key, "map")?;
        let revision = propose(
            tx,
            &batch,
            &mut changes,
            content_id(&map_key),
            map_key,
            MAP,
            crate::encode(cms.project_release(&release)?)?,
        )?;
        game["component"] = json!(input.digest);
        game["map"]["revision"] = json!(revision);
        propose(tx, &batch, &mut changes, game_id, game_key, GAME, game)?;
        let (draft, entries) = save_rows(tx, &cms, attribution(ctx)?, batch, draft, changes)?;
        known.draft = draft;
        known.map_release = release.id;
        known.map = release.candidate.map;
        let output = PushOutput {
            draft_id: known.draft,
            entries,
            component: input.digest,
        };
        save(tx, network, &input.key, known)?;
        Ok(output)
    }
}

/// The saved entries of a game, with its open draft on top.
pub(super) fn current(
    ctx: &Context,
    tx: &impl ReadTransaction,
    cms: &Kraken,
    key: &str,
    known: &Record,
) -> Result<definition::Rows, ApiError> {
    let batch = DraftBatch::load(tx, cms, open_draft(cms, Some(known))?)?;
    definition::collect(
        &ctx.service::<WriteServices>()?.store,
        cms,
        content_id(&content_key(key, "game")?),
        batch.pending(),
    )
}

/// The entries of a game as another draft would release them, for example a
/// restore or a change to a kit that the game uses.
pub(super) fn drafted(
    ctx: &Context,
    tx: &impl ReadTransaction,
    cms: &Kraken,
    key: &str,
    draft: DraftId,
) -> Result<definition::Rows, ApiError> {
    let version = cms.draft(draft)?.edit_version;
    // Its pack is a finding of the report, and compiling it takes too long here:
    // a job is accepted inside the write transaction.
    let content = Submission::new(draft, version).entries(tx, cms)?;
    let id = content_id(&content_key(key, "game")?);
    if !content.contains_key(&id) {
        return Err(conflict("This draft releases no such game"));
    }
    definition::collect(&ctx.service::<WriteServices>()?.store, cms, id, &content)
}

/// Where to find an entry that a problem names.
#[derive(Debug, Serialize, JsonSchema)]
struct EntryRef {
    key: String,
    id: ContentId,
    schema: String,
}

/// One server of the game's development group.
#[derive(Debug, Serialize, JsonSchema)]
struct ServerView {
    /// Instance.
    instance: atoll_types::InstanceId,
    /// Lifecycle state.
    phase: atoll_control::Phase,
    /// Template revision it runs.
    revision: u64,
    /// Component it runs, if that build is still known.
    #[schemars(with = "Option<String>")]
    component: Option<BlobId>,
}

/// The group's current revision, including when it has no running processes.
#[derive(Debug, Serialize, JsonSchema)]
struct Deployment {
    group_id: atoll_types::GroupId,
    environment: String,
    revision: u64,
    /// Content pinned to this revision. A development server can run without a release.
    release_id: Option<atoll_types::ReleaseId>,
    /// Rollout progress or the state of the group's servers.
    state: &'static str,
    /// Address of the group's waiting room, if configured.
    host: Option<String>,
}

fn deployment_state(group: &Group, instances: &[Instance]) -> &'static str {
    if let Some(rollout) = &group.rollout {
        match rollout.status {
            RolloutStatus::Running => return "rolling_out",
            RolloutStatus::RollingBack | RolloutStatus::Restoring => return "rolling_back",
            RolloutStatus::Halted | RolloutStatus::RestoreFailed => return "halted",
            RolloutStatus::Completed | RolloutStatus::RolledBack => {}
        }
    }
    let has = |phase| instances.iter().any(|server| server.phase == phase);
    if has(Phase::Ready) {
        "ready"
    } else if has(Phase::Allocated) {
        "playing"
    } else if has(Phase::Assigned)
        || has(Phase::Preparing)
        || has(Phase::Starting)
        || has(Phase::Pending)
    {
        "starting"
    } else if has(Phase::Draining) || has(Phase::Saving) {
        "draining"
    } else if has(Phase::Failed) {
        "failed"
    } else {
        match group.policy {
            Policy::ReadyBuffer { ready: 0, max: 1.. } => "waiting",
            Policy::Fixed { replicas: 0 } | Policy::ReadyBuffer { max: 0, .. } => "stopped",
            _ => "starting",
        }
    }
}

/// A game and what is known about it.
#[derive(Debug, Serialize, JsonSchema)]
struct GameView {
    #[serde(skip)]
    report_sources: Vec<saved_map::Pin>,
    key: String,
    name: String,
    template: Template,
    /// Saved branch and exact pinned revision, when using a creator's map.
    #[serde(skip_serializing_if = "Option::is_none")]
    source_map: Option<saved_map::View>,
    /// Last scaffold values, with the current light setting when the definition is valid.
    values: Values,
    /// Seed of the test matches.
    seed: u64,
    /// Entries of the game and all it uses.
    entries: Vec<EntryRef>,
    /// Development build.
    #[schemars(with = "String")]
    component: BlobId,
    /// Whether an author pushed that build.
    pushed: bool,
    /// Open draft with changes that players do not see.
    draft_id: Option<DraftId>,
    /// Whether the caller wrote that draft. Before its approval, only the same
    /// account with the same credential can change, submit or publish it.
    draft_own: Option<bool>,
    /// Problems of the saved definition, by entry and field.
    problems: Vec<Issue>,
    /// What a test would be evidence for now.
    candidate: Option<Candidate>,
    /// Whether the newest report allows the publication of this candidate.
    releasable: bool,
    /// Why it does not.
    blocked_by: Option<String>,
    /// Reports, newest first, without their timelines.
    reports: Vec<Report>,
    /// Deployed builds, newest first.
    builds: Vec<Build>,
    /// Development group.
    group_id: Option<atoll_types::GroupId>,
    /// Its servers.
    servers: Vec<ServerView>,
    /// Release of the last publication.
    release_id: Option<atoll_types::ReleaseId>,
    /// Development group and its current content pin. Requires network.read.
    development: Option<Deployment>,
    /// Live arena and its current content pin. Requires network.read.
    live: Option<Deployment>,
}

struct Get;

impl Operation for Get {
    type Input = GameRef;
    type Output = GameView;
    const NAME: &'static str = "game.get";
    const SUMMARY: &'static str = "Inspect a game: problems by field, reports, builds and servers";
    const DESCRIPTION: &'static str = "Shows the state and release of the development and live groups, each development server's build, and whether the newest report still matches the game.";
    const CAPABILITY: &'static str = READ;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    fn read_grants(output: &GameView) -> &'static [&'static str] {
        match (
            output.development.is_some() || output.live.is_some(),
            output.source_map.is_some(),
        ) {
            (true, true) => &["network.read", "maps.read"],
            (true, false) => &["network.read"],
            (false, true) => &["maps.read"],
            (false, false) => &[],
        }
    }

    fn read_check(output: &GameView) -> Option<crate::ReadCheck> {
        let mut pins = output.report_sources.clone();
        pins.extend(output.source_map.as_ref().map(saved_map::View::pin));
        if pins.is_empty() {
            return None;
        }
        Some(Arc::new(move |ctx, tx| {
            pins.iter().try_for_each(|pin| pin.authorize(ctx, tx))
        }))
    }

    async fn execute(&self, ctx: &Context, input: GameRef) -> Result<GameView, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let store = ctx.service::<WriteServices>()?.store.clone();
            Ok(store.read(|tx| Ok(view(&ctx, tx, input)?))?)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Game reader stopped"))?
    }
}

fn view(ctx: &Context, tx: &impl ReadTransaction, input: GameRef) -> Result<GameView, ApiError> {
    let network: NetworkId = super::network(ctx)?;
    let cms = kraken::service(ctx)?;
    let known = record(ctx, tx, network, &input.key)?;
    let rows = current(ctx, tx, &cms, &input.key, &known)?;
    let runtime = lab(ctx)?.runtime();
    let state = resolve(tx, ctx, &cms, &known, &input.key, &rows, runtime)?;
    let blocked = match &state {
        Ok(now) => definition::evidence(&known, now)
            .err()
            .map(|error| error.message),
        Err(_) => Some("Repair the problems of the definition".into()),
    };
    // A caller without a view of servers still sees the game. Read the
    // group's pin even when it is asleep or a canary is starting beside it.
    let (development, live, instances) = if ctx.principal.allows("network.read")
        && (known.servers.is_some() || known.live.is_some())
    {
        let scope = crate::control::boundary(ctx)?;
        let network_id = network;
        let templates = atoll_control::ListTemplates { network_id }.query(tx, scope)?;
        let queues = atoll_control::queues::GetQueueSettings { network_id }.query(tx, scope)?;
        let inspect = |place: Option<super::Servers>| -> Result<_, ApiError> {
            let Some(place) = place else {
                return Ok((None, Vec::new()));
            };
            let group_id = place.group_id;
            let group = GroupRef {
                network_id,
                group_id,
            }
            .query(tx, scope)?;
            let instances = ListInstances {
                network_id,
                group_id: Some(group_id),
            }
            .query(tx, scope)?;
            let release_id = templates
                .iter()
                .find(|t| t.id == group.template_id)
                .and_then(|t| t.revisions.get(&group.revision))
                .and_then(|m| m.content_release);
            let host = queues
                .policy
                .rooms
                .iter()
                .find(|room| room.group == group_id)
                .map(|r| r.host.clone());
            let deployment = Deployment {
                group_id,
                release_id,
                host,
                revision: group.revision,
                state: deployment_state(&group, &instances),
                environment: group.environment,
            };
            Ok((Some(deployment), instances))
        };
        let (development, instances) = inspect(known.servers)?;
        let (live, _) = inspect(known.live)?;
        (development, live, instances)
    } else {
        (None, None, Vec::new())
    };
    let servers = instances
        .into_iter()
        .map(|instance| ServerView {
            instance: instance.assignment.id,
            phase: instance.phase,
            revision: instance.assignment.revision,
            component: instance
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.dev.as_ref())
                .and_then(|dev| dev.build.as_deref()?.parse().ok())
                .or_else(|| {
                    known
                        .builds
                        .iter()
                        .find(|build| build.revision == instance.assignment.revision)
                        .map(|build| build.component)
                }),
        })
        .collect();
    let entries = rows
        .iter()
        .map(|(id, row)| EntryRef {
            key: row.key.to_string(),
            id: *id,
            schema: row.schema.clone(),
        })
        .collect();
    let draft_id = open_draft(&cms, Some(&known))?;
    let draft_own = draft_id
        .map(|id| {
            let draft = cms.draft(id)?;
            Ok::<_, ApiError>(
                kraken::actor(ctx)
                    .is_ok_and(|by| (by.account, by.agent) == (draft.author, draft.agent)),
            )
        })
        .transpose()?;
    let mut values = known.values;
    let mut report_sources = Vec::new();
    let (problems, candidate) = match state {
        Ok(now) => {
            if let Some(pin) = now.source_map {
                report_sources.push(pin);
            }
            values.dynamic_light = Some(now.dynamic_light);
            (Vec::new(), Some(now.candidate))
        }
        Err(issues) => (issues, None),
    };
    let mut reports = Vec::new();
    for report in known.reports {
        if let Some(pin) = known.candidate_sources.get(&report.digest.to_string()) {
            match pin.authorize(ctx, tx) {
                Err(error) if error.code == ErrorCode::Forbidden => continue,
                Err(error) => return Err(error),
                Ok(()) => report_sources.push(pin.clone()),
            }
        }
        reports.push(report);
    }
    Ok(GameView {
        key: input.key,
        draft_id,
        draft_own,
        name: known.name,
        template: known.template,
        source_map: known
            .source_map
            .as_ref()
            .map(|pin| pin.view(ctx, tx))
            .transpose()?,
        values,
        seed: known.seed,
        entries,
        component: known.component,
        pushed: known.pushed.is_some(),
        problems,
        candidate,
        releasable: blocked.is_none(),
        blocked_by: blocked,
        reports,
        report_sources,
        builds: known.builds,
        group_id: known.servers.map(|s| s.group_id),
        servers,
        release_id: known.published.first().map(|p| p.release_id),
        development,
        live,
    })
}

/// One row of the list.
#[derive(Debug, Serialize, JsonSchema)]
struct GameRow {
    key: String,
    name: String,
    template: Template,
    /// Result of the newest test.
    tested: Option<bool>,
    /// Whether players can get it from a release.
    published: bool,
}

struct List;

impl Operation for List {
    type Input = Nothing;
    type Output = Vec<GameRow>;
    const NAME: &'static str = "game.list";
    const SUMMARY: &'static str = "List the games made from templates in this network";
    const DESCRIPTION: &'static str =
        "Shows the newest test result and whether a game is published.";
    const CAPABILITY: &'static str = READ;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: Nothing) -> Result<Vec<GameRow>, ApiError> {
        let network = super::network(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            Ok(store.read(|tx| {
                let mut visible = Vec::new();
                let cms = kraken::service(&ctx)?;
                for (key, game) in records(tx, network)? {
                    let game = game.effective(&cms)?;
                    if let Err(error) = game.authorize(&ctx, tx) {
                        if error.code == ErrorCode::Forbidden {
                            continue;
                        }
                        return Err(error.into());
                    }
                    visible.push(GameRow {
                        key,
                        name: game.name,
                        template: game.template,
                        tested: game.reports.first().map(Report::passed),
                        published: !game.published.is_empty(),
                    });
                }
                Ok(visible)
            })?)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Game reader stopped"))?
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(ListTemplates)?;
    registry.register_read(List)?;
    registry.register_read(Get)?;
    registry.register_mutation(Scaffold)?;
    registry.register_mutation(Push)?;
    for name in [Scaffold::NAME, Push::NAME] {
        registry.set_budget(name, BUDGET);
    }
    Ok(())
}
