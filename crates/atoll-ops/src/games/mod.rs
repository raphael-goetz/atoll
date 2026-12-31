//! Making a game: scaffold it from a template, test it with bots, try it on a
//! development server, publish it and go back.
//!
//! The control host never compiles anything. A game runs the component that
//! ships with its template, or one that its author compiled and pushed.

mod bundle;
mod definition;
mod deploy;
mod launch;
mod lobby;
mod open;
mod operations;
mod reload;
mod saved_map;
mod scenario;
mod template;
mod trial;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_kraken::DraftId;
use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, ReleaseId, TemplateId, Timestamp};
use atoll_world::{MapId, MapReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use definition::{BuildManifest, Candidate, ManifestEntry, TrialItems};
pub(crate) use definition::{gate, note_publication};
pub use open::{LaunchedGame, launched};
pub(crate) use operations::attribution;
pub use operations::starter;
pub(crate) use saved_map::preview_places;
pub use scenario::{
    Act, Check, Expect, Finding, GuestManifest, Moment, MomentKind, Part, Place, SUITE_VERSION,
    Scenario, Step, TEXT, TIMELINE, clip,
};
pub use template::{Issue, KitItem, Marker, Number, NumberGroup, Template, TemplateInfo, Values};
pub use trial::{Level, LevelResult, Report};

use crate::{Context, RegistrationError, Registry};

/// Largest component. Compiling foreign code costs memory with its size.
pub const COMPONENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_GAMES: usize = 64;
const MAX_REPORTS: usize = 5;
const MAX_BUILDS: usize = 20;

/// Network of a caller who may see whole games. A game is made of many entries
/// and shows values that no release has yet.
fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    crate::kraken::unrestricted(ctx)?;
    crate::kraken::network(ctx)
}

const GAMES: Table<NetworkId, BTreeMap<String, Record>> = Table::new("ops.games", 1);

/// The server build that games are tested with and deployed on.
#[derive(Clone, Debug)]
pub struct Runtime {
    /// Executable pin of the installation's servers.
    pub pin: BlobId,
    /// Atoll version, different for every build of this executable.
    pub version: String,
}

/// Everything one run needs. The world is a map revision, exported for the run
/// and thrown away with it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trial {
    /// Component bytes in the blob store.
    pub component: BlobId,
    /// How it is started.
    pub manifest: GuestManifest,
    /// Map revision.
    pub world: BlobId,
    /// Follow map lighting in the real arena just as a deployment would.
    #[serde(default)]
    pub dynamic_light: bool,
    /// Only items explicitly required by the kits, with their typed dependencies.
    #[serde(default)]
    pub items: Option<TrialItems>,
    /// Bots and their steps.
    pub scenario: Scenario,
    /// Seed of the match.
    pub seed: u64,
}

/// State of a run.
#[derive(Clone, Debug)]
pub enum Progress {
    /// Still going, with the finished share in percent.
    Running(u8),
    /// Done.
    Done(Box<Finding>),
}

/// The part of the host that runs foreign code. An implementation runs every
/// component in a process of its own, with limits on time, memory, ticks,
/// effects and output, and without access to the installation's data.
pub trait GameLab: Send + Sync {
    /// Server build of this installation.
    fn runtime(&self) -> Runtime;

    /// The component a template ships with.
    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError>;

    /// Start one match of a component and stop it again. Return its build warnings.
    fn check(&self, manifest: &GuestManifest, component: Vec<u8>) -> Result<Vec<String>, ApiError>;

    /// Begin a run in the background. Repeating an ID changes nothing.
    fn start(&self, id: atoll_types::OperationId, trial: Trial) -> Result<(), ApiError>;

    /// Ask for a run. `None` if this process does not know it. A run that
    /// nobody asks for any more is ended.
    fn poll(&self, id: atoll_types::OperationId) -> Option<Progress>;

    /// End a run and forget it. An unknown one changes nothing.
    fn cancel(&self, id: atoll_types::OperationId);
}

/// Context service that provides the host's [GameLab].
#[derive(Clone)]
pub struct Lab(pub Arc<dyn GameLab>);

fn lab(ctx: &Context) -> Result<Arc<dyn GameLab>, ApiError> {
    ctx.service::<Lab>().map(|lab| lab.0.clone()).map_err(|_| {
        ApiError::new(ErrorCode::Unavailable, "This host runs no games")
            .with_guidance("Make games on an installation started with atoll up.")
    })
}

/// A component the game used, with the template revision that deployed it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Build {
    /// Component digest.
    #[schemars(with = "String")]
    pub component: BlobId,
    /// Digest of everything that was tested with it.
    #[schemars(with = "String")]
    pub candidate: BlobId,
    /// Template revision on the game's servers.
    pub revision: u64,
    /// Secret names explicitly granted to this template revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Time of the deployment.
    pub deployed_at: Timestamp,
}

/// One managed group of a game.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
struct Servers {
    template_id: TemplateId,
    group_id: GroupId,
}

/// A published definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Published {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_map: Option<saved_map::Pin>,
    /// Digest of the published entries.
    definition: BlobId,
    release_id: ReleaseId,
    component: BlobId,
    /// What the author of that component stated, for a later restore.
    pushed: Option<Pushed>,
    /// Old publications can still use their retained test report.
    #[serde(default)]
    seed: Option<u64>,
    /// Keep a passing candidate digest beyond the five recent timelines.
    #[serde(default)]
    verified: Option<BlobId>,
}

/// What an author states about a pushed component.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pushed {
    capabilities: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    scenario: Option<Scenario>,
}

/// Who wrote the suite of a build.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuiteBy {
    /// The template. An author's component has to pass it as well.
    Template,
    /// The author of the component, who can ask for as little as they like.
    Author,
}

impl SuiteBy {
    fn of(scenario: Option<&Scenario>) -> Self {
        scenario.map_or(Self::Template, |_| Self::Author)
    }
}

/// Name of the game on a development server. Its results stay apart from the
/// results of the released game.
fn dev_name(key: &str) -> String {
    format!("dev.{key}")
}

/// The authoring state at the start of a draft. Reports, deployments and
/// releases live independently of edits and must survive a discard.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BeforeDraft {
    name: String,
    values: Values,
    seed: u64,
    component: BlobId,
    pushed: Option<Pushed>,
    source_map: Option<saved_map::Pin>,
    map: MapId,
    map_release: MapReleaseId,
    world: BlobId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    name: String,
    template: Template,
    /// Every value of the last scaffold.
    values: Values,
    seed: u64,
    /// Development build.
    component: BlobId,
    /// Set if an author pushed that build. The template's own otherwise.
    pushed: Option<Pushed>,
    draft: Option<DraftId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_draft: Option<BeforeDraft>,
    /// Origin of the saved world. The map below is always the game's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_map: Option<saved_map::Pin>,
    map: MapId,
    map_release: MapReleaseId,
    world: BlobId,
    /// Newest first.
    reports: Vec<Report>,
    /// Keep access checks for reports and dev builds across map changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    candidate_sources: BTreeMap<String, saved_map::Pin>,
    /// Newest first.
    builds: Vec<Build>,
    /// Roster and seed of each retained development revision.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dev_rooms: BTreeMap<u64, deploy::DevRoom>,
    servers: Option<Servers>,
    #[serde(default)]
    live: Option<Servers>,
    /// Name that players read since the last launch. Absent until the first
    /// launch or change of a game that an earlier version opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live_name: Option<String>,
    /// Newest first.
    published: Vec<Published>,
}

impl Record {
    fn before_edit(&self) -> Option<BeforeDraft> {
        if self.published.is_empty() || self.draft.is_some() {
            return self.before_draft.clone();
        }
        Some(BeforeDraft {
            name: self.name.clone(),
            values: self.values.clone(),
            seed: self.seed,
            component: self.component,
            pushed: self.pushed.clone(),
            source_map: self.source_map.clone(),
            map: self.map,
            map_release: self.map_release,
            world: self.world,
        })
    }

    fn effective(mut self, cms: &atoll_kraken::Kraken) -> Result<Self, ApiError> {
        use atoll_kraken::DraftStatus;
        if let Some(id) = self.draft {
            match cms.draft(id)?.status {
                DraftStatus::Discarded => {
                    if let Some(base) = self.before_draft.take() {
                        self.name = base.name;
                        self.values = base.values;
                        self.seed = base.seed;
                        self.component = base.component;
                        self.pushed = base.pushed;
                        self.source_map = base.source_map;
                        self.map = base.map;
                        self.map_release = base.map_release;
                        self.world = base.world;
                    }
                    self.draft = None;
                }
                DraftStatus::Published(_) => {
                    self.before_draft = None;
                    self.draft = None;
                }
                _ => {}
            }
        }
        Ok(self)
    }

    fn source_for(&self, world: BlobId) -> Option<&saved_map::Pin> {
        self.source_map
            .iter()
            .chain(self.published.iter().filter_map(|p| p.source_map.as_ref()))
            .chain(self.candidate_sources.values())
            .find(|pin| pin.revision == world)
    }

    fn authorize(&self, ctx: &Context, tx: &impl ReadTransaction) -> Result<(), ApiError> {
        if let Some(pin) = &self.source_map {
            pin.authorize(ctx, tx)?;
            let p = &ctx.principal;
            atoll_world::MapStore::new(ctx.service::<crate::WriteServices>()?.store.clone())
                .authorize_map(
                    tx,
                    &p.scope,
                    self.map,
                    &p.id,
                    atoll_world::MapAction::Read,
                    self.world,
                )?;
        }
        Ok(())
    }

    /// The name of an open game. A draft can already have another one.
    fn opened_name(&self) -> &str {
        self.live_name.as_deref().unwrap_or(&self.name)
    }

    /// Old publications kept their seed only in the corresponding test report.
    fn published_seed(&self, published: &Published) -> Option<u64> {
        published.seed.or_else(|| {
            self.reports
                .iter()
                .filter_map(|r| r.candidate.as_ref())
                .find(|c| c.definition == published.definition)
                .map(|c| c.seed)
        })
    }

    /// What the author of a component stated, for the development build or an
    /// earlier published one. `None` for a component of the template.
    fn author(&self, component: BlobId) -> Option<&Pushed> {
        if component == self.component {
            return self.pushed.as_ref();
        }
        self.published
            .iter()
            .find(|published| published.component == component)?
            .pushed
            .as_ref()
    }

    /// Whether this game had the component as its build.
    fn knows(&self, component: BlobId) -> bool {
        component == self.component || self.published.iter().any(|p| p.component == component)
    }

    /// The newest report for exactly this candidate.
    fn report(&self, candidate: BlobId) -> Option<&Report> {
        self.reports
            .iter()
            .find(|report| report.digest == candidate)
    }
}

/// What only a person may decide. A plan of a token or an agent waits for a staff session.
fn consent(ctx: &Context) -> Vec<String> {
    crate::support::person_consent(ctx).into_iter().collect()
}

fn records(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeMap<String, Record>, ApiError> {
    Ok(tx
        .get(GAMES, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

/// Launch and rollback use the recorded release even if a newer one carries the same game.
pub(super) fn retained_releases(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<BTreeSet<ReleaseId>, ApiError> {
    Ok(records(tx, network)?
        .into_values()
        .flat_map(|game| game.published)
        .map(|publication| publication.release_id)
        .collect())
}

fn record(
    ctx: &Context,
    tx: &impl ReadTransaction,
    network: NetworkId,
    key: &str,
) -> Result<Record, ApiError> {
    let game = records(tx, network)?
        .remove(key)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "No such game"))?
        .effective(&crate::kraken::service(ctx)?)?;
    game.authorize(ctx, tx)?;
    Ok(game)
}

fn save(
    tx: &mut WriteTx,
    network: NetworkId,
    key: &str,
    mut record: Record,
) -> Result<(), ApiError> {
    if !record.candidate_sources.is_empty() {
        let retained: BTreeSet<_> = record
            .reports
            .iter()
            .map(|r| r.digest.to_string())
            .chain(record.builds.iter().map(|b| b.candidate.to_string()))
            .collect();
        record
            .candidate_sources
            .retain(|digest, _| retained.contains(digest));
    }
    let mut games = records(tx, network)?;
    games.insert(key.to_owned(), record);
    tx.put(GAMES, &network, &games, None)?;
    Ok(())
}

fn hash(value: &impl Serialize) -> Result<BlobId, ApiError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode a game"))?;
    Ok(BlobId::digest(&bytes))
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// End the process of a cancelled `game.test`. If its cancellation is not
/// stored after all, the next step of the job begins the run again.
pub(crate) fn cancelled(ctx: &Context, operation: &str, checkpoint: &serde_json::Value) {
    if let Some(id) = trial::running(operation, checkpoint)
        && let Ok(lab) = lab(ctx)
    {
        lab.cancel(id);
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    operations::register(registry)?;
    reload::register(registry)?;
    trial::register(registry)?;
    deploy::register(registry)?;
    launch::register(registry)?;
    lobby::register(registry)
}
