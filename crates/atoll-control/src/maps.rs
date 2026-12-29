//! Map bindings extend an immutable template revision. New generations
//! follow channels and confirm their own pin before admitting players.

use std::collections::BTreeMap;

use atoll_store::{BlobId, ReadTransaction, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, TemplateId, Timestamp,
};
use atoll_world::{
    ChannelChange, MapId, MapSelector, MapSource, MapStore, ReleaseRuntime, ResolvedMap, Roster,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Assignment, Boundary, Change, Desired, GroupKind, Manifest, Phase, Prepared, PublishTemplate,
    Query, Revision, RuntimeRequirements, conflict, forbidden, invalid, missing,
    repository::{NETWORKS, Snapshot},
};

type Key = (NetworkId, TemplateId, u64);
type Lifetime = (InstanceId, u64);
const BINDINGS: Table<Key, Binding> = Table::new("control.map_bindings", 1);

mod lobby;
pub use lobby::{bind_lobby_map, lobby_map};
pub(crate) use lobby::{
    checked_following_binding, followed_revision, following_binding, published_lobby,
};

/// Check the sparse revision index before allocating a lit match. No chunk
/// payloads need to be decoded or materialized to determine the footprint.
pub fn check_lit_match(store: &Store, revision: BlobId) -> Result<(), ApiError> {
    let maps = MapStore::new(store.clone());
    let mut bounds = atoll_types::play::LitMap::default();
    for &id in maps.manifest(revision)?.regions.values() {
        let index = maps.index(id)?;
        if index.dimension == "minecraft:overworld"
            && index.kind == atoll_world::chunk::ChunkKind::Terrain
        {
            for &slot in index.slots.keys() {
                bounds
                    .include(index.region, usize::from(slot))
                    .map_err(|error| ApiError::new(ErrorCode::InvalidInput, error.to_string()))?;
            }
        }
    }
    Ok(())
}

// Map releases are verified by MapStore, not the raw artifact store. Check
// the same profile the node will see, including the resolved requirements.
fn select(
    store: &Store,
    tx: &impl ReadTransaction,
    manifest: &Manifest,
    scope: &str,
    sources: &[MapSource],
    roster: &Roster,
    runtime: ReleaseRuntime,
) -> Result<ResolvedMap, ApiError> {
    let maps = MapStore::new(store.clone());
    let map = if manifest.check_profile()? == GroupKind::Lobby {
        maps.resolve_lobby(tx, scope, sources, roster, runtime, manifest.configuration)?
    } else {
        maps.resolve_arena(tx, scope, sources, roster, runtime)?
    };
    let mut resolved = manifest.clone();
    resolved.map = Some(map.delivery_revision());
    resolved
        .required_capabilities
        .extend(map.capabilities.clone());
    let kind = resolved.check_profile()?;
    map_distro(kind)?;
    if kind == GroupKind::Dev
        || (kind == GroupKind::Arena
            && resolved
                .required_capabilities
                .contains(crate::DYNAMIC_LIGHT_CAPABILITY))
    {
        check_lit_match(store, map.revision)?;
    }
    Ok(map)
}

fn lighting(map: &ResolvedMap) -> serde_json::Value {
    let action = if map.revision == map.delivery_revision() {
        "Reuse the complete sky and block light saved in this map."
    } else {
        "Bake sky and block light off the servers for a private copy. Keep the approved map unchanged."
    };
    json!({"action":action,"reviewed":map.revision,"delivery":map.delivery_revision()})
}

fn map_distro(distro: GroupKind) -> Result<(), ApiError> {
    if matches!(distro, GroupKind::Lobby | GroupKind::Arena | GroupKind::Dev) {
        return Ok(());
    }
    Err(invalid(
        "template.manifest.distro",
        "Choose lobby, arena or dev for a published map",
    ))
}

pub(crate) fn reject_raw_map(manifest: &Manifest) -> Result<(), ApiError> {
    if manifest.map.is_some() {
        return Err(invalid(
            "manifest.map",
            "Use map.template.publish to select a reviewed map release or channel",
        ));
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Binding {
    scope: String,
    sources: Vec<MapSource>,
    roster: Roster,
    // Frozen by the template's content release. Avoid scanning all of its
    // artifacts each time a map channel is previewed.
    registry: Option<BlobId>,
}

impl Binding {
    pub(crate) fn publication(
        self,
        template: PublishTemplate,
    ) -> Result<(PublishMapTemplate, Boundary), ApiError> {
        let scope = if self.scope == "local" {
            Boundary::Installation
        } else if self.scope == format!("network:{}", template.network_id) {
            Boundary::Network(template.network_id)
        } else {
            return Err(forbidden());
        };
        Ok((
            PublishMapTemplate {
                template,
                sources: self.sources,
                roster: self.roster,
            },
            scope,
        ))
    }

    fn preview_change(&mut self, change: &ChannelChange) -> bool {
        let mut affected = false;
        for source in &mut self.sources {
            if source.map == change.map
                && matches!(&source.selector, MapSelector::Channel(name) if name == &change.channel)
            {
                source.selector = MapSelector::Release(change.release);
                affected = true;
            }
        }
        affected
    }
}

fn project(scope: Boundary, network: NetworkId) -> Result<String, ApiError> {
    scope.network(network)?;
    match scope {
        Boundary::Installation => Ok("local".into()),
        Boundary::Network(id) => Ok(format!("network:{id}")),
        _ => Err(forbidden()),
    }
}

/// Publish a process revision together with its immutable map selectors.
/// The caller must authorize every source in the authenticated map project.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishMapTemplate {
    /// Process inputs with the legacy raw map digest left unset.
    pub template: PublishTemplate,
    /// Allowed release variants or channels, resolved at every new allocation.
    pub sources: Vec<MapSource>,
    /// Match requirements and capabilities available to the runtime.
    pub roster: Roster,
}

/// The immutable map selection contract of one published process revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MapTemplate {
    /// Exact process inputs.
    pub template: Revision,
    /// Stable release or channel selectors, independent of channel movement.
    pub sources: Vec<MapSource>,
    /// Match and runtime requirements.
    pub roster: Roster,
}

impl Change for PublishMapTemplate {
    type Output = MapTemplate;

    fn prepare_apply(&self, store: &Store, scope: Boundary) {
        if self.template.manifest.distro == "lobby" {
            self.prepare_maps(store, scope);
        }
    }

    fn component(&self) -> bool {
        self.template.component()
    }

    fn secret_grants(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        self.template.secret_grants(tx, scope)
    }

    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        _: Timestamp,
    ) -> Result<Prepared<MapTemplate>, ApiError> {
        let network = self.template.network_id;
        let project = project(scope, network)?;
        let manifest = &self.template.manifest;
        let distro = manifest.check_profile()?;
        map_distro(distro)?;
        if manifest.map.is_some() {
            return Err(invalid(
                "template.manifest.map",
                "Omit the raw map pin and select the map in sources",
            ));
        }
        let limits = RuntimeRequirements::from(manifest);
        if self.roster.players > limits.connection_limit.min(limits.participant_limit) {
            return Err(invalid(
                "roster.players",
                "Roster exceeds template connection or participant capacity",
            ));
        }
        distro.check_capabilities(&self.roster.capabilities, "roster.capabilities")?;
        let (mut state, template, runtime) = self.template.publication(tx, store, scope)?;
        let registry = runtime.registry;
        let selected = select(
            store,
            tx,
            manifest,
            &project,
            &self.sources,
            &self.roster,
            runtime,
        )?;
        let key = (network, template.template_id, template.revision);
        state.maps.binding = Some((
            key,
            Binding {
                scope: project,
                sources: self.sources.clone(),
                roster: self.roster.clone(),
                registry,
            },
        ));
        let output = MapTemplate {
            template,
            sources: self.sources.clone(),
            roster: self.roster.clone(),
        };
        let mut impact = Impact {
            resources: vec![key.1.to_string(), selected.map.to_string()],
            changes: json!({"revision": output, "current_selection": selected}),
            ..Impact::default()
        };
        if distro == GroupKind::Lobby {
            impact.changes["lighting"] = lighting(&selected);
        }
        Ok(state.prepare(output, impact))
    }
}

/// Inspect the original selectors without resolving mutable channel heads.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapTemplateRef {
    /// Owning network.
    pub network_id: NetworkId,
    /// Published template.
    pub template_id: TemplateId,
    /// One-based published revision.
    pub revision: u64,
}

impl MapTemplateRef {
    fn load(
        &self,
        tx: &impl ReadTransaction,
        scope: Boundary,
    ) -> Result<(Binding, Manifest), ApiError> {
        let project = project(scope, self.network_id)?;
        let key = (self.network_id, self.template_id, self.revision);
        let binding = tx
            .get(BINDINGS, &key)?
            .filter(|record| record.value.scope == project)
            .ok_or_else(|| missing("Unknown map template revision"))?
            .value;
        let state = Snapshot::load(tx, self.network_id)?;
        let manifest = state
            .desired
            .manifest(self.template_id, self.revision)?
            .clone();
        Ok((binding, manifest))
    }

    /// Preview the choice for a new allocation without reserving any lifetime.
    /// Callers must authorize each original map selector in this snapshot.
    pub fn resolve(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
    ) -> Result<ResolvedMap, ApiError> {
        let (binding, manifest) = self.load(tx, scope)?;
        select(
            store,
            tx,
            &manifest,
            &binding.scope,
            &binding.sources,
            &binding.roster,
            manifest.release_runtime(binding.registry),
        )
    }
}

impl Query for MapTemplateRef {
    type Output = MapTemplate;

    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<MapTemplate, ApiError> {
        let (binding, manifest) = self.load(tx, scope)?;
        Ok(MapTemplate {
            template: Revision {
                template_id: self.template_id,
                revision: self.revision,
                manifest,
            },
            sources: binding.sources,
            roster: binding.roster,
        })
    }
}

/// Check the proposed head against each affected template, including any
/// alternative variants. Return the groups and their production flags so a
/// channel with an innocuous name cannot bypass a production review.
pub fn affected_groups(
    tx: &impl ReadTransaction,
    store: &Store,
    scope: &str,
    change: &ChannelChange,
) -> Result<Vec<(GroupId, bool)>, ApiError> {
    let mut groups = Vec::new();
    let Some(networks) = tx.get(NETWORKS, &())? else {
        return Ok(groups);
    };
    for network in networks.value.into_keys() {
        if scope != "local" && scope != format!("network:{network}") {
            continue;
        }
        let state = Snapshot::load(tx, network)?;
        let mut consumers = BTreeMap::new();
        for group in state.desired.groups.values() {
            let key = (network, group.template_id, group.revision);
            consumers.entry(key).or_insert_with(Vec::new).push(group);
        }
        for (key, consumers) in consumers {
            let Some(mut binding) = tx.get(BINDINGS, &key)?.map(|r| r.value) else {
                continue;
            };
            if binding.scope != scope || !binding.preview_change(change) {
                continue;
            }
            let manifest = state.desired.manifest(key.1, key.2)?;
            select(
                store,
                tx,
                manifest,
                scope,
                &binding.sources,
                &binding.roster,
                manifest.release_runtime(binding.registry),
            )?;
            for group in consumers {
                let environment = state
                    .desired
                    .environments
                    .get(&group.environment)
                    .ok_or_else(|| missing("Unknown deployment environment"))?;
                groups.push((group.id, environment.production));
            }
        }
    }
    groups.sort_unstable();
    Ok(groups)
}

// Each reconciliation describes starts from only one group. Resolve exactly
// once and write the pins alongside the assignments, even for automatic retries.
#[derive(Default)]
pub(crate) struct MapChanges {
    binding: Option<(Key, Binding)>,
    start: Option<(ResolvedMap, Vec<Lifetime>)>,
    retire: Option<Lifetime>,
    ready: Option<(Lifetime, BlobId)>,
    automatic: Option<Automatic>,
}

struct Automatic {
    key: Key,
    lobby: Option<ResolvedMap>,
}

impl MapChanges {
    // A cold lobby bake can take much longer than placement. Retain only
    // the selection, never the reader's proposed lifetimes or reservations.
    pub(crate) fn for_scaling(
        tx: &impl ReadTransaction,
        store: &Store,
        desired: &Desired,
        group: &crate::Group,
        actions: &[crate::Action],
    ) -> Result<Self, ApiError> {
        let mut maps = Self::default();
        if group.kind == GroupKind::Lobby
            && let Some(first) = actions
                .iter()
                .find(|a| matches!(a, crate::Action::Start(_)))
        {
            maps.reserve(tx, store, desired, std::iter::once(first.assignment()))?;
        }
        maps.automatic = Some(Automatic {
            key: (desired.network.id, group.template_id, group.revision),
            lobby: maps.start.take().map(|(map, _)| map),
        });
        Ok(maps)
    }

    pub(crate) fn selection_current(&self, tx: &impl ReadTransaction) -> Result<bool, ApiError> {
        let Some(map) = self
            .automatic
            .as_ref()
            .and_then(|staged| staged.lobby.as_ref())
        else {
            return Ok(true);
        };
        match map.recheck(tx) {
            Ok(()) => Ok(true),
            Err(atoll_world::WorldError::Conflict) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn reserve<'a>(
        &mut self,
        tx: &impl ReadTransaction,
        store: &Store,
        desired: &Desired,
        mut starts: impl Iterator<Item = &'a Assignment>,
    ) -> Result<(), ApiError> {
        let Some(first) = starts.next() else {
            return Ok(());
        };
        let key = (desired.network.id, first.template_id, first.revision);
        let manifest = desired.manifest(first.template_id, first.revision)?;
        reject_raw_map(manifest)?;
        let runtime = manifest.validate_runtime(store, key.0)?;
        let binding = tx.get(BINDINGS, &key)?;
        let resolved = if let Some(staged) = self.automatic.take()
            && manifest.check_profile()? == GroupKind::Lobby
        {
            // A binding is immutable for this key. pin_instances checks the
            // selected map, source revision and every channel head on commit.
            if staged.key != key || staged.lobby.is_some() != binding.is_some() {
                return Err(conflict("The lobby map changed while preparing its light"));
            }
            staged.lobby
        } else if let Some(binding) = binding {
            let binding = binding.value;
            Some(select(
                store,
                tx,
                manifest,
                &binding.scope,
                &binding.sources,
                &binding.roster,
                runtime,
            )?)
        } else {
            None
        };
        if let Some(resolved) = resolved {
            let lifetimes = std::iter::once(first)
                .chain(starts)
                .map(|a| (a.id, a.generation))
                .collect();
            self.start = Some((resolved, lifetimes));
        }
        Ok(())
    }

    pub(crate) fn confirm_arena(
        &mut self,
        tx: &impl ReadTransaction,
        a: &Assignment,
        revision: BlobId,
    ) -> Result<(), ApiError> {
        if !MapStore::instance_pin(tx, a.id, a.generation)?
            .is_some_and(|pin| pin.revision == revision)
        {
            return Err(conflict("Missing published arena map pin"));
        }
        self.ready = Some(((a.id, a.generation), revision));
        Ok(())
    }

    pub(crate) fn report(
        &mut self,
        tx: &impl ReadTransaction,
        network: NetworkId,
        a: &Assignment,
        phase: Phase,
    ) -> Result<(), ApiError> {
        if phase == Phase::Ready && self.ready.is_none() {
            require_ready(tx, network, a)?;
        } else if phase.terminal()
            && tx
                .get(BINDINGS, &(network, a.template_id, a.revision))?
                .is_some()
        {
            self.retire = Some((a.id, a.generation));
        }
        Ok(())
    }

    pub(crate) fn restart(
        &mut self,
        tx: &impl ReadTransaction,
        store: &Store,
        desired: &Desired,
        next: &Assignment,
    ) -> Result<bool, ApiError> {
        if self.retire.is_none() {
            return Ok(true);
        }
        match self.reserve(tx, store, desired, std::iter::once(next)) {
            Ok(()) => Ok(true),
            // A confirmed exit must remove the old generation from admission
            // even if the new one cannot start from the current channel.
            Err(error)
                if matches!(
                    error.code,
                    ErrorCode::Conflict | ErrorCode::InvalidInput | ErrorCode::NotFound
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn describe(&self, impact: &mut Impact) {
        if let Some((selected, _)) = &self.start {
            impact.changes["map"] = json!(selected);
            if selected.revision != selected.delivery_revision() {
                impact.changes["lighting"] = lighting(selected);
            }
            impact.resources.push(selected.map.to_string());
        }
    }

    pub(crate) fn commit(&self, tx: &mut WriteTx) -> Result<(), ApiError> {
        if let Some((key, binding)) = &self.binding {
            tx.put(BINDINGS, key, binding, Some(0))?;
        }
        if let Some(((id, generation), revision)) = self.ready {
            MapStore::confirm_arena(tx, id, generation, revision)?;
        }
        if let Some((id, generation)) = self.retire {
            MapStore::unpin_instance(tx, id, generation)?;
        }
        if let Some((selected, lifetimes)) = &self.start {
            MapStore::pin_instances(tx, lifetimes, selected)?;
        }
        Ok(())
    }
}

pub(crate) fn require_ready(
    tx: &impl ReadTransaction,
    network: NetworkId,
    a: &Assignment,
) -> Result<(), ApiError> {
    if tx
        .get(BINDINGS, &(network, a.template_id, a.revision))?
        .is_some()
        && !MapStore::instance_pin(tx, a.id, a.generation)?.is_some_and(|pin| pin.ready)
    {
        return Err(conflict(
            "Wait for verified private world and spawn readiness",
        ));
    }
    Ok(())
}

pub(crate) fn has_binding(
    tx: &impl ReadTransaction,
    network: NetworkId,
    template: TemplateId,
    revision: u64,
) -> Result<bool, ApiError> {
    Ok(tx.get(BINDINGS, &(network, template, revision))?.is_some())
}

/// Whether servers that already run would get the very same map from another
/// template revision. A channel can move while its binding stays the same, so
/// compare what a new server would load with what each server has loaded.
/// Only a lobby is compared: it keeps nothing but the reviewed world.
pub(crate) fn same_map<'a>(
    store: &Store,
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: &crate::Group,
    target: u64,
    manifest: &Manifest,
    mut running: impl Iterator<Item = &'a Assignment>,
) -> Result<bool, ApiError> {
    let load = |revision| tx.get(BINDINGS, &(network, group.template_id, revision));
    let (before, after) = match (load(group.revision)?, load(target)?) {
        (None, None) => return Ok(true),
        (Some(before), Some(after)) => (before.value, after.value),
        _ => return Ok(false),
    };
    if group.kind != GroupKind::Lobby
        || before.scope != after.scope
        || before.sources != after.sources
        || before.roster != after.roster
        || before.registry != after.registry
    {
        return Ok(false);
    }
    let next = select(
        store,
        tx,
        manifest,
        &after.scope,
        &after.sources,
        &after.roster,
        manifest.release_runtime(after.registry),
    )?;
    running.try_fold(true, |same, a| {
        let pin = MapStore::instance_pin(tx, a.id, a.generation)?;
        Ok(same
            && pin.is_some_and(|pin| {
                pin.map == next.map
                    && pin.source() == next.revision
                    && pin.revision == next.delivery_revision()
                    && pin.capabilities == next.capabilities
            }))
    })
}

/// The permanent map ID and, only for a relit delivery, the reviewed
/// revision that scenes target. Only the delivery is a fetchable artifact.
pub(crate) fn assigned_map(
    tx: &impl ReadTransaction,
    a: &Assignment,
) -> Result<(Option<MapId>, Option<BlobId>), ApiError> {
    let Some(pin) = MapStore::instance_pin(tx, a.id, a.generation)? else {
        return Ok((None, None));
    };
    let source = pin.source();
    Ok((Some(pin.map), (source != pin.revision).then_some(source)))
}

pub(crate) fn assigned_manifest(
    tx: &impl ReadTransaction,
    desired: &Desired,
    a: &Assignment,
) -> Result<Manifest, ApiError> {
    let mut manifest = desired.manifest(a.template_id, a.revision)?.clone();
    let key = (desired.network.id, a.template_id, a.revision);
    if tx.get(BINDINGS, &key)?.is_some() {
        let pin = MapStore::instance_pin(tx, a.id, a.generation)?
            .ok_or_else(|| conflict("Missing assignment map pin"))?;
        manifest.map = Some(pin.revision);
        manifest.required_capabilities.extend(pin.capabilities);
    }
    Ok(manifest)
}

#[test]
fn lit_match_size_counts_holes_in_the_revision_index() {
    use atoll_store::Storage as _;
    use atoll_world::{ChunkObject, Generator, RegionIndex, chunk::ChunkKind};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let maps = MapStore::new(store.clone());
    let base = maps.stage_new(Generator::Void).unwrap();
    let mut manifest = maps.manifest(base.id()).unwrap();
    let put = |bytes: Vec<u8>| store.blobs().put(&bytes).unwrap();
    let chunk = ChunkObject {
        blob: put(Vec::new()),
        compression: 0,
        external: false,
        timestamp: 0,
    };
    for last in [23, 24] {
        let index = RegionIndex {
            dimension: "minecraft:overworld".into(),
            kind: ChunkKind::Terrain,
            native: true,
            region: [0, 0],
            slots: [(0, chunk.clone()), (last, chunk.clone())].into(),
        };
        manifest.regions.insert(
            "region/r.0.0.pump".into(),
            put(serde_json::to_vec(&index).unwrap()),
        );
        let revision = put(serde_json::to_vec(&manifest).unwrap());
        assert_eq!(check_lit_match(&store, revision).is_ok(), last == 23);
    }
}
