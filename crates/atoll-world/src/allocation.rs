//! Concrete allocation pins and the trusted runtime boundary. A channel is
//! consulted once per lifetime. Neither polling nor recovery follows it again.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::InstanceId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    CandidateKey, MapAction, MapId, MapMetadata, MapRelease, MapReleaseId, MapStore, Result,
    WorldError, catalog, invalid, release,
};

/// An immutable release or a channel resolved at allocation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MapSelector {
    /// Always allocate the same reviewed publication.
    Release(MapReleaseId),
    /// Follow the channel for future process generations.
    Channel(String),
}

/// Project-local map variant allowed by a template revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapSource {
    /// World identity.
    pub map: MapId,
    /// Selection rule.
    pub selector: MapSelector,
}

/// Match size and exact team layout, plus available runtime capabilities.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Roster {
    /// Total players, excluding spectators.
    pub players: u32,
    /// Player count per stable team ID. Empty for free-for-all.
    #[serde(default)]
    pub teams: BTreeMap<String, u32>,
    /// Subsystems available to this match, checked against the template distro.
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}

/// Actual artifacts pinned by a process revision, derived by the controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReleaseRuntime {
    /// Executable digest.
    pub runtime_digest: BlobId,
    /// Game component digest.
    pub game: Option<BlobId>,
    /// Compiled pack digest.
    pub pack: Option<BlobId>,
    /// Compiled registry digest.
    pub registry: Option<BlobId>,
}

type ChannelHeads = BTreeMap<MapId, BTreeMap<String, (u64, MapReleaseId)>>;

/// Trusted selection, serializable for plan inspection but never decoded from a request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
pub struct ResolvedMap {
    /// Selected variant.
    pub map: MapId,
    /// Publication consumed by this generation.
    pub release: MapReleaseId,
    /// Content-addressed manifest.
    #[schemars(with = "String")]
    pub revision: BlobId,
    /// Required world capabilities.
    pub capabilities: BTreeSet<String>,
    /// Selected content registry.
    #[schemars(with = "Option<String>")]
    pub registry: Option<BlobId>,
    /// Name and generation used during resolution, absent for direct pins.
    pub channel: Option<(String, u64)>,
    #[serde(skip)]
    scope: String,
    /// Every channel consulted, including those that did not fit at the time.
    #[serde(skip)]
    heads: ChannelHeads,
    /// Proof binding the exact reviewed source to its private lighting copy.
    #[serde(skip)]
    lighting: Option<(BlobId, BlobId)>,
}

impl ResolvedMap {
    /// The digest sent to the server. A lobby with missing or stale light
    /// receives a derived snapshot. Its publication still names `revision`.
    pub fn delivery_revision(&self) -> BlobId {
        self.lighting
            .map_or(self.revision, |(_, delivery)| delivery)
    }

    /// Fence a prepared selection against concurrent channel moves. A change
    /// to any candidate can change the smallest fitting map. On conflict the
    /// caller must select again on a fresh snapshot, outside the writer.
    pub fn recheck(&self, tx: &impl ReadTransaction) -> Result<()> {
        let release = release::release(tx, &self.scope, self.map, self.release)?;
        if release.candidate.revision != self.revision
            || self
                .lighting
                .is_some_and(|(source, _)| source != self.revision)
        {
            return Err(WorldError::Conflict);
        }
        if let Some((name, generation)) = &self.channel
            && self.heads.get(&self.map).and_then(|heads| heads.get(name))
                != Some(&(*generation, self.release))
        {
            return Err(WorldError::Conflict);
        }
        for (&map, channels) in &self.heads {
            let index = release::index(tx, &self.scope, map)?;
            for (name, &(generation, release)) in channels {
                if !index
                    .channels
                    .get(name)
                    .is_some_and(|head| head.generation == generation && head.release == release)
                {
                    return Err(WorldError::Conflict);
                }
            }
        }
        Ok(())
    }
}

impl MapSource {
    fn resolve(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
    ) -> Result<(MapRelease, Option<(String, u64)>)> {
        let (id, channel) = match &self.selector {
            MapSelector::Release(id) => (*id, None),
            MapSelector::Channel(name) => {
                let index = release::index(tx, scope, self.map)?;
                let head = index.channels.get(name).ok_or(WorldError::NotFound)?;
                (head.release, Some((name.clone(), head.generation)))
            }
        };
        Ok((release::release(tx, scope, self.map, id)?, channel))
    }

    /// Check every proposed selector, including variants that do not fit today's match.
    pub fn authorize(
        &self,
        maps: &MapStore,
        tx: &impl ReadTransaction,
        scope: &str,
        actor: &str,
        action: MapAction,
    ) -> Result<()> {
        let (record, _) = self.resolve(tx, scope)?;
        maps.authorize_map(
            tx,
            scope,
            self.map,
            actor,
            action,
            record.candidate.revision,
        )
    }
}

impl Roster {
    fn fits(&self, map: &MapMetadata) -> bool {
        (map.players.min..=map.players.max).contains(&self.players)
            && self.teams.len() == map.teams.len()
            && self.teams.iter().all(|(id, size)| {
                map.teams
                    .get(id)
                    .is_some_and(|team| *size > 0 && *size <= team.capacity)
            })
    }
}

/// One private process lifetime. The controller alone assigns and retires it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InstancePin {
    /// Allocated variant.
    pub map: MapId,
    /// Source publication.
    pub release: MapReleaseId,
    /// Exact immutable world.
    #[schemars(with = "String")]
    pub revision: BlobId,
    /// Requirements from the selected world, independent of later channel moves.
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
    /// False until restore and every spawn load have succeeded.
    pub ready: bool,
    #[schemars(skip)]
    scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    reviewed: Option<BlobId>,
}

impl InstancePin {
    /// The publication is the durable root. A private lighting copy can
    /// always be reconstructed from it, even after a process restart.
    pub fn source(&self) -> BlobId {
        self.reviewed.unwrap_or(self.revision)
    }
}

type Lifetime = (InstanceId, u64);
const INSTANCES: Table<Lifetime, InstancePin> = Table::new("world.instance_pins", 1);
const ACTIVE: Table<(), BTreeSet<Lifetime>> = Table::new("world.active_instances", 1);

pub(crate) fn roots(tx: &impl ReadTransaction) -> Result<Vec<BlobId>> {
    let mut roots = vec![];
    if let Some(row) = tx.get(ACTIVE, &())? {
        for key in row.value {
            roots.push(
                tx.get(INSTANCES, &key)?
                    .ok_or(WorldError::Conflict)?
                    .value
                    .source(),
            );
        }
    }
    Ok(roots)
}

/// A verified source handed only to the engine adapter. The owned metadata
/// may be changed in the private copy without mutating the source.
pub struct PrivateWorld<'a> {
    /// Store for exporting into a fresh private directory.
    pub maps: &'a MapStore,
    /// Immutable manifest to restore.
    pub revision: BlobId,
    /// Private gameplay data for this launch.
    pub metadata: MapMetadata,
}

/// Trusted engine seam. Return success only for a complete private restore
/// and a loaded, usable spawn. A failure leaves admission closed.
pub trait MapRuntime {
    /// Prepare a fresh private world for this adapter's single lifetime.
    fn restore(&mut self, world: PrivateWorld<'_>) -> Result<()>;
    /// Wait for or reject an unavailable spawn, including its full footprint.
    fn load_spawn(&mut self, id: &str, spawn: &crate::Spawn) -> Result<()>;
}

/// Result of a private restore rehearsal. It grants no admission or release rights.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlaytestCheck {
    /// Studio and the private copy must agree on this submission.
    pub key: CandidateKey,
    /// Entry points verified before the temporary world was discarded.
    pub spawns: BTreeSet<String>,
}

// The built-in rehearsal exercises the actual export path. A running game
// uses its own MapRuntime, keeping the private directory for its lifetime.
struct Rehearsal {
    directory: tempfile::TempDir,
    spawns: BTreeSet<String>,
}

impl MapRuntime for Rehearsal {
    fn restore(&mut self, world: PrivateWorld<'_>) -> Result<()> {
        world
            .maps
            .export(world.revision, &self.directory.path().join("world"))
    }

    fn load_spawn(&mut self, id: &str, _: &crate::Spawn) -> Result<()> {
        // The shared terrain validator already decoded every required chunk.
        self.spawns.insert(id.into());
        Ok(())
    }
}

/// In-memory test adapter. Each launch owns a distinct copy of gameplay data.
#[derive(Default)]
pub struct MemoryRuntime {
    /// Manifest the adapter restored.
    pub revision: Option<BlobId>,
    /// Writable test overlay.
    pub metadata: Option<MapMetadata>,
    /// Spawns that finished loading.
    pub loaded: BTreeSet<String>,
    /// Simulate a restore failure.
    pub fail_restore: bool,
    /// Simulate delayed spawn chunks.
    pub delayed: BTreeSet<String>,
}

impl MapRuntime for MemoryRuntime {
    fn restore(&mut self, world: PrivateWorld<'_>) -> Result<()> {
        if self.fail_restore {
            return Err(invalid("restore", "private world restoration failed"));
        }
        self.revision = Some(world.revision);
        self.metadata = Some(world.metadata);
        self.loaded.clear();
        Ok(())
    }

    fn load_spawn(&mut self, id: &str, _: &crate::Spawn) -> Result<()> {
        if self.delayed.contains(id) {
            return Err(invalid(format!("/spawns/{id}"), "spawn chunk is not ready"));
        }
        self.loaded.insert(id.to_owned());
        Ok(())
    }
}

impl MapStore {
    // Read the same pinned TOML and use the same size limit as the node.
    // Parse only the settings involved in selection. Diagnostics must never
    // include an offending line from a server configuration.
    fn lobby_diameter(&self, configuration: BlobId) -> Result<u32> {
        #[derive(Deserialize)]
        struct Config {
            server: Server,
        }
        #[derive(Deserialize)]
        struct Server {
            #[serde(default)]
            lobby: Lobby,
        }
        #[derive(Default, Deserialize)]
        struct Lobby {
            border_diameter: Option<u32>,
        }
        let bytes = self
            .store
            .blobs()
            .clone()
            .with_max_bytes(1 << 20)
            .get(configuration)?;
        let malformed = || {
            invalid(
                "manifest.configuration",
                "choose a server configuration with a valid lobby border",
            )
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| malformed())?;
        let config: Config = toml::from_str(text).map_err(|_| malformed())?;
        Ok(config
            .server
            .lobby
            .border_diameter
            .unwrap_or(atoll_types::play::LobbyBorder::DEFAULT_DIAMETER))
    }

    /// Pick the smallest sufficient world, then break ties by stable IDs.
    /// Full graph verification belongs to [Self::prepare_instance], off the writer.
    pub fn resolve_map(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        sources: &[MapSource],
        roster: &Roster,
        runtime: ReleaseRuntime,
    ) -> Result<ResolvedMap> {
        self.resolve_checked(tx, scope, sources, roster, runtime, |_| Ok(()))
    }

    /// Select a world for delivery to a managed arena or development server.
    /// A smaller variant that cannot be delivered must not hide a playable one.
    pub fn resolve_arena(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        sources: &[MapSource],
        roster: &Roster,
        runtime: ReleaseRuntime,
    ) -> Result<ResolvedMap> {
        self.resolve_checked(tx, scope, sources, roster, runtime, |selection| {
            self.check_arena_delivery(selection.revision)
        })
    }

    /// Resolve a static lobby against the same publication, roster and
    /// runtime checks as an arena. Skip variants whose starts do not fit
    /// the pinned server configuration or whose lighting cannot be baked.
    /// A writer may only consume light already prepared by a reader.
    pub fn resolve_lobby(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        sources: &[MapSource],
        roster: &Roster,
        runtime: ReleaseRuntime,
        configuration: BlobId,
    ) -> Result<ResolvedMap> {
        let diameter = self.lobby_diameter(configuration)?;
        self.resolve_checked(tx, scope, sources, roster, runtime, |selection| {
            let source = selection.revision;
            let metadata = self.metadata(source)?;
            crate::lobby_time(&metadata.fields)?;
            crate::lobby_view_distance(&metadata.fields)?;
            metadata.check_lobby_starts(diameter)?;
            self.check_arena_delivery(source)?;
            let delivery = self.lobby_revision(source, tx.is_writer())?;
            if source != delivery {
                selection.lighting = Some((source, delivery));
            }
            Ok(())
        })
    }

    fn resolve_checked(
        &self,
        tx: &impl ReadTransaction,
        scope: &str,
        sources: &[MapSource],
        roster: &Roster,
        runtime: ReleaseRuntime,
        check: impl Fn(&mut ResolvedMap) -> Result<()>,
    ) -> Result<ResolvedMap> {
        if roster.players == 0
            || !roster.teams.is_empty()
                && roster.teams.values().map(|n| u64::from(*n)).sum::<u64>()
                    != u64::from(roster.players)
        {
            return Err(invalid("roster", "invalid player or team count"));
        }
        // A damaged variant must not keep another one from starting. A cold
        // cache says nothing about the variant. Retry outside the writer
        // instead of silently assigning a different world.
        let skip = |choice: &MapSource, release: MapReleaseId, error: WorldError| {
            let map = choice.map;
            let reason = match error {
                WorldError::Store(_) | WorldError::LightingRequired => return Err(error),
                WorldError::Invalid { reason, .. } => reason,
                _ => "stored data is missing or damaged",
            };
            tracing::warn!(%map, %release, %error, "skipped a map variant that cannot start");
            Ok(WorldError::Undeliverable {
                map: catalog::record(tx, scope, map)?.value.name,
                variant: match &choice.selector {
                    MapSelector::Release(id) => format!("release {id}"),
                    MapSelector::Channel(name) => format!("channel \"{name}\", release {release}"),
                },
                reason,
            })
        };
        let mut refusal = None;
        let mut choices = Vec::new();
        let mut heads = ChannelHeads::new();
        for source in sources {
            let (record, channel) = source.resolve(tx, scope)?;
            if let Some((name, generation)) = &channel {
                heads
                    .entry(source.map)
                    .or_default()
                    .insert(name.clone(), (*generation, record.id));
            }
            let profile = &record.profile.profile;
            let deps = &profile.target.dependencies;
            if profile.runtime_digest != runtime.runtime_digest
                || profile.game != runtime.game
                || deps.pack != runtime.pack
                || deps.registry != runtime.registry
            {
                continue;
            }
            let revision = record.candidate.revision;
            let documents = self
                .manifest(revision)
                .and_then(|manifest| Ok((manifest, self.metadata(revision)?)));
            let (manifest, metadata) = match documents {
                Ok(documents) => documents,
                Err(error) => {
                    let error = skip(source, record.id, error)?;
                    refusal.get_or_insert(error);
                    continue;
                }
            };
            let capabilities = manifest.dependencies.capabilities;
            if !capabilities.is_subset(&roster.capabilities) {
                continue;
            }
            if roster.fits(&metadata) && profile.check_metadata(&metadata).is_ok() {
                choices.push((
                    metadata.players.max,
                    source,
                    ResolvedMap {
                        scope: scope.into(),
                        map: source.map,
                        release: record.id,
                        revision,
                        capabilities,
                        registry: deps.registry,
                        channel,
                        heads: ChannelHeads::new(),
                        lighting: None,
                    },
                ));
            }
        }
        choices.sort_by_key(|(max, _, choice)| {
            (*max, choice.map, choice.release, choice.channel.clone())
        });
        let mut tried = HashSet::new();
        for (_, source, mut choice) in choices {
            if !tried.insert(choice.revision) {
                continue;
            }
            match check(&mut choice) {
                Ok(()) => {
                    choice.heads = heads;
                    return Ok(choice);
                }
                Err(error) => {
                    let error = skip(source, choice.release, error)?;
                    refusal.get_or_insert(error);
                }
            }
        }
        Err(refusal.unwrap_or_else(|| {
            invalid(
                "sources",
                "no released variant fits the roster, team layout, spawn capacity and runtime",
            )
        }))
    }

    /// Reserve a single generation in the same writer as the assignment.
    pub fn pin_instance(
        tx: &mut WriteTx,
        instance: InstanceId,
        generation: u64,
        resolved: &ResolvedMap,
    ) -> Result<()> {
        Self::pin_instances(tx, &[(instance, generation)], resolved)
    }

    /// Pin a batch of starts from one reconciliation. Check the selection
    /// and rewrite the collection index only once for the entire batch.
    pub fn pin_instances(
        tx: &mut WriteTx,
        lifetimes: &[(InstanceId, u64)],
        resolved: &ResolvedMap,
    ) -> Result<()> {
        resolved.recheck(tx)?;
        let pin = InstancePin {
            map: resolved.map,
            release: resolved.release,
            revision: resolved.delivery_revision(),
            reviewed: resolved.lighting.map(|(source, _)| source),
            capabilities: resolved.capabilities.clone(),
            ready: false,
            scope: resolved.scope.clone(),
        };
        let mut active = tx.get(ACTIVE, &())?.map(|r| r.value).unwrap_or_default();
        for &key in lifetimes {
            if key.1 == 0 || !active.insert(key) {
                return Err(WorldError::Conflict);
            }
            tx.put(INSTANCES, &key, &pin, Some(0))?;
        }
        tx.put(ACTIVE, &(), &active, None)?;
        Ok(())
    }

    /// Read the original assignment without consulting its channel.
    pub fn instance_pin(
        tx: &impl ReadTransaction,
        instance: InstanceId,
        generation: u64,
    ) -> Result<Option<InstancePin>> {
        Ok(tx.get(INSTANCES, &(instance, generation))?.map(|r| r.value))
    }

    /// Drop only the finished generation's pin in the controller transaction.
    pub fn unpin_instance(tx: &mut WriteTx, instance: InstanceId, generation: u64) -> Result<()> {
        let key = (instance, generation);
        if tx.delete(INSTANCES, &key, None)? {
            let mut active = tx.get(ACTIVE, &())?.ok_or(WorldError::Conflict)?.value;
            active.remove(&key);
            tx.put(ACTIVE, &(), &active, None)?;
        }
        Ok(())
    }

    fn restore(
        &self,
        revision: BlobId,
        profile: &crate::ValidationProfile,
        runtime: &mut impl MapRuntime,
    ) -> Result<()> {
        self.validate_published(revision, profile)?;
        let metadata = self.metadata(revision)?;
        let spawns = metadata.spawns.clone();
        runtime.restore(PrivateWorld {
            maps: self,
            revision,
            metadata,
        })?;
        for (id, spawn) in spawns {
            runtime.load_spawn(&id, &spawn)?;
        }
        Ok(())
    }

    pub(crate) fn pinned_profile(
        &self,
        instance: InstanceId,
        generation: u64,
        revision: BlobId,
    ) -> Result<(BlobId, crate::ValidationProfile)> {
        let (pin, record) = self.store.read(|tx| {
            let pin = Self::instance_pin(tx, instance, generation)?.ok_or(WorldError::NotFound)?;
            let record = release::release(tx, &pin.scope, pin.map, pin.release)?;
            Ok((pin, record))
        })?;
        if pin.revision != revision || record.candidate.revision != pin.source() {
            return Err(WorldError::Conflict);
        }
        Ok((pin.source(), record.profile.profile))
    }

    /// Commit authenticated remote preparation in the same transaction as
    /// the owning generation's Ready transition.
    pub fn confirm_arena(
        tx: &mut WriteTx,
        instance: InstanceId,
        generation: u64,
        revision: BlobId,
    ) -> Result<()> {
        let key = (instance, generation);
        let mut row = tx.get(INSTANCES, &key)?.ok_or(WorldError::Conflict)?;
        if row.value.revision != revision {
            return Err(WorldError::Conflict);
        }
        if !row.value.ready {
            row.value.ready = true;
            tx.put(INSTANCES, &key, &row.value, Some(row.version))?;
        }
        Ok(())
    }

    /// Verify every object and finish private initialization before reporting
    /// readiness. A concurrent exit or replacement fences the completion.
    pub fn prepare_instance(
        &self,
        instance: InstanceId,
        generation: u64,
        runtime: &mut impl MapRuntime,
    ) -> Result<InstancePin> {
        let key = (instance, generation);
        let (mut row, release) = self.store.read(|tx| {
            let row = tx.get(INSTANCES, &key)?.ok_or(WorldError::NotFound)?;
            let pin = &row.value;
            let record = release::release(tx, &pin.scope, pin.map, pin.release)?;
            Ok((row, record))
        })?;
        if row.value.ready || row.value.source() != release.candidate.revision {
            return Err(WorldError::Conflict);
        }
        let mut restore = || self.restore(row.value.revision, &release.profile.profile, runtime);
        if let Some(source) = row.value.reviewed {
            // A local runtime exports by digest from the store itself. Stage
            // its derived objects after checking the publication off the writer.
            self.validate_published(source, &release.profile.profile)?;
            self.with_lobby_copy(source, row.value.revision, restore)?;
        } else {
            restore()?;
        }
        row.value.ready = true;
        self.store.write(|tx| {
            tx.put(INSTANCES, &key, &row.value, Some(row.version))?;
            Ok(())
        })?;
        Ok(row.value)
    }

    /// Start an isolated review copy using the exact frozen source. The
    /// adapter owns its temporary state. No branch or live assignment changes.
    pub fn playtest(
        &self,
        scope: &str,
        actor: &str,
        key: CandidateKey,
        runtime: &mut impl MapRuntime,
    ) -> Result<()> {
        let profile = self.store.read(|tx| {
            let entry = release::index(tx, scope, key.map)?;
            self.candidate_view(tx, scope, actor, key)?;
            self.authorize_map(tx, scope, key.map, actor, MapAction::Review, key.revision)?;
            Ok(entry.profile.ok_or(WorldError::Conflict)?.profile)
        })?;
        self.restore(key.revision, &profile, runtime)
    }

    /// Verify a frozen playtest source and materialize an isolated, disposable
    /// directory. A successful check does not mark any live instance ready.
    pub fn check_playtest(
        &self,
        scope: &str,
        actor: &str,
        key: CandidateKey,
    ) -> Result<PlaytestCheck> {
        let mut rehearsal = Rehearsal {
            directory: tempfile::tempdir()?,
            spawns: BTreeSet::new(),
        };
        self.playtest(scope, actor, key, &mut rehearsal)?;
        rehearsal.directory.close()?;
        Ok(PlaytestCheck {
            key,
            spawns: rehearsal.spawns,
        })
    }
}
