//! A network is the placement serialization boundary. Status updates touch
//! only the latest observations and the affected instance's transition journal.

use std::collections::{BTreeMap, HashSet};

use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, GroupId, Impact, InstanceId, NetworkId, NodeId, Timestamp, TokenId};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{Desired, Network, Observed, Transition, conflict, forbidden, missing};

pub(crate) const NETWORKS: Table<(), BTreeMap<NetworkId, Network>> =
    Table::new("control.networks", 1);
pub(crate) const DESIRED: Table<NetworkId, Desired> = Table::new("control.desired", 1);
const OBSERVED: Table<NetworkId, Observed> = Table::new("control.observed", 1);
pub(crate) const HISTORY: Table<(NetworkId, InstanceId), Vec<Transition>> =
    Table::new("control.transitions", 1);

/// Parent group of each managed replica, including stopped instances.
/// A replica keeps its group across restarts and generation changes.
pub fn instance_groups(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> atoll_store::Result<BTreeMap<InstanceId, GroupId>> {
    let Some(desired) = tx.get(DESIRED, &network)? else {
        return Ok(BTreeMap::new());
    };
    Ok(desired
        .value
        .assignments
        .into_iter()
        .map(|(instance, placement)| (instance, placement.group_id))
        .collect())
}

/// All direct template pins, including prior revisions. Union with Kraken's
/// retained releases and other domains' roots before collecting blobs.
pub fn retained_blobs(tx: &impl ReadTransaction) -> Result<HashSet<BlobId>, ApiError> {
    let mut roots = HashSet::new();
    if let Some(networks) = tx.get(NETWORKS, &())? {
        for id in networks.value.keys() {
            let row = tx
                .get(DESIRED, id)?
                .ok_or_else(|| missing("Unknown network"))?;
            for template in row.value.templates.values() {
                for manifest in template.revisions.values() {
                    roots.extend(manifest.retained_blobs());
                }
            }
        }
    }
    Ok(roots)
}

/// Exact boundary derived from the authenticated principal, never request JSON.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boundary {
    /// Installation-wide management grant.
    Installation,
    /// Management of one network.
    Network(NetworkId),
    /// Management of an existing group only.
    Group(GroupId),
    /// Enrolled agent credential with a mandatory network restriction.
    Node(NetworkId, TokenId),
}

impl Boundary {
    pub(crate) fn network(self, id: NetworkId) -> Result<(), ApiError> {
        if self == Self::Installation || self == Self::Network(id) {
            Ok(())
        } else {
            Err(forbidden())
        }
    }

    pub(crate) fn group(self, network: NetworkId, group: GroupId) -> Result<(), ApiError> {
        if self == Self::Group(group) {
            Ok(())
        } else {
            self.network(network)
        }
    }

    pub(crate) fn agent(self, network: NetworkId) -> Result<TokenId, ApiError> {
        match self {
            Self::Node(id, token) if id == network => Ok(token),
            _ => Err(forbidden()),
        }
    }
}

/// A scoped read, executed on the registry's blocking worker.
pub trait Query: DeserializeOwned + JsonSchema + Send + 'static {
    /// Typed operation result.
    type Output: Serialize + JsonSchema + Send + 'static;

    /// Read one consistent snapshot after checking the boundary.
    fn query(&self, tx: &impl ReadTransaction, scope: Boundary) -> Result<Self::Output, ApiError>;
}

/// A command evaluated identically for dry-run, plan and transactional recheck.
pub trait Change: DeserializeOwned + JsonSchema + Send + 'static {
    /// Typed receipt.
    type Output: Clone + Serialize + JsonSchema + Send + Sync + 'static;

    /// Fields of `impact.changes` that a server reports all the time. A plan
    /// shows them and stays valid when they change.
    const REPORTED: &'static [&'static str] = &[];

    /// Whether only a person may decide about this change.
    const PERSON: bool = false;

    /// Whether servers may start a game component because of this change.
    fn component(&self) -> bool {
        false
    }

    /// Prepare immutable inputs before the registry opens its writer. Keep
    /// errors with the input until preview so a saved receipt can replay.
    fn prepare_apply(&self, _store: &Store, _scope: Boundary) {}

    /// Resolve possible lobby starts on a read snapshot. Only the immutable
    /// lighting result survives this preview. A retry receipt takes precedence
    /// over any error, and the writer rechecks placement and every selector.
    fn prepare_maps(&self, store: &Store, scope: Boundary) {
        let _ = store.read(|tx| {
            self.preview(tx, store, scope, Timestamp::now())?;
            Ok(())
        });
    }

    /// Preview a controller publication with its serving group identified.
    /// Only the content follower supplies this context. It is never a request field.
    fn preview_follow(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
        _step: &crate::FollowStep,
    ) -> Result<Prepared<Self::Output>, ApiError> {
        self.preview(tx, store, scope, now)
    }

    /// Names granted by publishing a revision or binding one to a service.
    /// Scaling and restarting an existing binding do not change its grants.
    /// Check the boundary before reading any state: this runs before
    /// [Self::preview], and its answer decides which grant a caller needs.
    fn secret_grants(
        &self,
        _: &impl ReadTransaction,
        _: Boundary,
    ) -> Result<Vec<String>, ApiError> {
        Ok(Vec::new())
    }

    /// Compute effects only. The caller must commit the rechecked decision
    /// inside the same transaction as its audit record and receipt.
    fn preview(
        &self,
        tx: &impl ReadTransaction,
        store: &Store,
        scope: Boundary,
        now: Timestamp,
    ) -> Result<Prepared<Self::Output>, ApiError>;
}

/// Retained revisions can be rebound without another template publication.
pub(crate) fn revision_grants(
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: GroupId,
    revision: u64,
) -> Result<Vec<String>, ApiError> {
    let desired = tx
        .get(DESIRED, &network)?
        .ok_or_else(|| missing("Unknown network"))?
        .value;
    let template = desired.group(group)?.template_id;
    Ok(desired.manifest(template, revision)?.secrets.clone())
}

/// A proposed change with internal writes kept out of the public preview.
pub struct Prepared<T> {
    /// Public, reviewable effects.
    pub impact: Impact,
    /// Private revision preconditions for the registry digest.
    pub observed: Value,
    pub(crate) sample: Option<Box<crate::HealthSample>>,
    pub(crate) partial: Option<Box<crate::health::PartialInventory>>,
    pub(crate) arena_activity: Option<InstanceId>,
    pub(crate) routing: Option<Box<crate::routing::PendingPublication>>,
    pub(crate) limits: Option<Box<crate::limits::PendingLimits>>,
    pub(crate) queues: Option<Box<crate::queues::PendingSettings>>,
    pub(crate) scaling: Option<crate::scaling::PendingEvents>,
    pub(crate) console: Option<Box<crate::access::PendingCommand>>,
    pub(crate) results: Option<Box<crate::results::PendingResults>>,
    output: T,
    snapshot: Snapshot,
}

impl<T> Prepared<T> {
    // Only the automatic controller can accept a partial batch of starts.
    // Keep every other conflict on the normal all-or-nothing commit path.
    pub(crate) fn defer_placement_shortage(&mut self) -> Option<ApiError> {
        self.snapshot
            .blocked
            .take_if(|error| crate::is_placement_shortage(error))
    }

    /// Before committing a writer drain, check all required names against
    /// the secret store in the same transaction as the placement decision.
    pub fn check_writer_secrets(
        &mut self,
        check: impl FnOnce(NetworkId, &crate::SecretGrant) -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        if let Some(grant) = &self.snapshot.writer_grant {
            check(self.snapshot.desired.network.id, grant)?;
            self.snapshot.writer_grant = None;
        }
        Ok(())
    }

    /// The same effects with another public answer.
    #[must_use]
    pub fn map<U>(self, answer: impl FnOnce(T) -> U) -> Prepared<U> {
        Prepared {
            impact: self.impact,
            observed: self.observed,
            sample: self.sample,
            partial: self.partial,
            arena_activity: self.arena_activity,
            routing: self.routing,
            limits: self.limits,
            queues: self.queues,
            scaling: self.scaling,
            console: self.console,
            results: self.results,
            output: answer(self.output),
            snapshot: self.snapshot,
        }
    }
}

impl<T: Clone> Prepared<T> {
    pub(crate) fn changes_desired_state(&self) -> Result<bool, ApiError> {
        if let Some(error) = &self.snapshot.blocked {
            return Err(error.clone());
        }
        Ok(self.snapshot.dirty)
    }

    /// Stage only the exact effects rechecked by the registry on this writer.
    pub fn commit(&self, tx: &mut WriteTx) -> Result<T, ApiError> {
        let s = &self.snapshot;
        if s.writer_grant.is_some() {
            return Err(conflict(
                "Check the replacement writer's secrets before draining",
            ));
        }
        self.changes_desired_state()?;
        let network = &s.desired.network;
        if s.dirty || !s.pending.is_empty() || self.sample.is_some() || self.routing.is_some() {
            crate::admission::invalidate(tx, network.id)?;
        }
        if let Some(version) = s.index_version {
            let mut index = tx
                .get(NETWORKS, &())?
                .map(|row| row.value)
                .unwrap_or_default();
            if s.desired_version == 0 {
                atoll_store::insights::start(tx, network.id, Timestamp::now())?;
            }
            index.insert(network.id, network.clone());
            tx.put(NETWORKS, &(), &index, Some(version))?;
        }
        if s.dirty {
            tx.put(DESIRED, &network.id, &s.desired, Some(s.desired_version))?;
        }
        if !s.pending.is_empty() {
            tx.put(OBSERVED, &network.id, &s.observed, Some(s.observed_version))?;
            for (id, entries) in &s.pending {
                let key = (network.id, *id);
                let mut history = tx
                    .get(HISTORY, &key)?
                    .map(|row| row.value)
                    .unwrap_or_default();
                history.extend_from_slice(entries);
                tx.put(HISTORY, &key, &history, None)?;
            }
        }
        if let Some(instance) = self.arena_activity {
            crate::scaling::reset_idle(tx, network.id, instance)?;
        }
        if let Some(partial) = &self.partial {
            partial.commit(tx)?;
        }
        if let Some(sample) = &self.sample {
            crate::scaling::record_idle(tx, sample, &s.desired)?;
            crate::results::starts::reload(tx, &s.desired, sample)?;
            sample.commit(tx)?;
        }
        if let Some(routing) = &self.routing {
            routing.commit(tx, network.id)?;
        }
        if let Some(limits) = &self.limits {
            limits.commit(tx, network.id)?;
        }
        if let Some(queues) = &self.queues {
            queues.commit(tx, network.id)?;
        }
        if let Some(scaling) = &self.scaling {
            scaling.commit(tx, network.id)?;
        }
        if let Some(console) = &self.console {
            console.record_game(tx, &s.desired)?;
            console.commit(tx)?;
        }
        if let Some(results) = &self.results {
            results.commit(tx)?;
        }
        s.maps.commit(tx)?;
        Ok(self.output.clone())
    }
}

pub(crate) struct Snapshot {
    pub maps: crate::maps::MapChanges,
    pub desired: Desired,
    pub observed: Observed,
    pub dirty: bool,
    pub blocked: Option<ApiError>,
    // A rollout step addresses one group and one target revision.
    pub writer_grant: Option<crate::SecretGrant>,
    desired_version: u64,
    observed_version: u64,
    index_version: Option<u64>,
    pending: BTreeMap<InstanceId, Vec<Transition>>,
}

impl Snapshot {
    pub(crate) fn create(network: Network, index_version: u64) -> Self {
        Self {
            maps: Default::default(),
            desired: Desired::new(network),
            observed: Observed::new(),
            dirty: true,
            blocked: None,
            writer_grant: None,
            desired_version: 0,
            observed_version: 0,
            index_version: Some(index_version),
            pending: BTreeMap::new(),
        }
    }

    pub(crate) fn load(tx: &impl ReadTransaction, id: NetworkId) -> Result<Self, ApiError> {
        let row = tx
            .get(DESIRED, &id)?
            .ok_or_else(|| missing("Unknown network"))?;
        let (observed_version, observed) = tx
            .get(OBSERVED, &id)?
            .map(|r| (r.version, r.value))
            .unwrap_or_default();
        let mut desired = row.value;
        desired.restore_dev_policy(&observed);
        Ok(Self {
            maps: Default::default(),
            desired,
            observed,
            dirty: false,
            blocked: None,
            writer_grant: None,
            desired_version: row.version,
            observed_version,
            index_version: None,
            pending: BTreeMap::new(),
        })
    }

    pub(crate) fn for_node(
        tx: &impl ReadTransaction,
        scope: Boundary,
        network: NetworkId,
        node: NodeId,
    ) -> Result<Self, ApiError> {
        let token = scope.agent(network)?;
        let state = Self::load(tx, network)?;
        if state
            .desired
            .nodes
            .get(&node)
            .is_none_or(|n| n.credential_id != token || n.enrollment_id.is_some())
        {
            return Err(forbidden());
        }
        Ok(state)
    }

    // ListNetworks reads a copy of the budget. Update it atomically with
    // desired state and bind the plan to the index revision we read.
    pub(crate) fn reindex_network(&mut self, tx: &impl ReadTransaction) -> Result<(), ApiError> {
        let index = tx
            .get(NETWORKS, &())?
            .filter(|row| row.value.contains_key(&self.desired.network.id))
            .ok_or_else(|| missing("Unknown network"))?;
        self.index_version = Some(index.version);
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn generation(&self) -> Result<u64, ApiError> {
        self.desired_version
            .checked_add(self.observed_version)
            .ok_or_else(|| conflict("Assignment cursor exhausted"))
    }

    pub(crate) fn record(&mut self, id: InstanceId, transition: Transition) {
        self.observed.insert(id, transition.clone());
        self.pending.entry(id).or_default().push(transition);
    }

    pub(crate) fn hide_placement_details(&mut self) {
        if let Some(error) = &mut self.blocked {
            crate::hide_placement_details(&mut error.message);
        }
    }

    // A caller can retain a mutation receipt after losing network.read.
    // Leave the full placement diagnosis to group.get and group.list.
    pub(crate) fn prepare_group(
        self,
        output: crate::Group,
        impact: Impact,
    ) -> Prepared<crate::Group> {
        self.prepare(output.without_placement_details(), impact)
    }

    pub(crate) fn prepare<T>(self, output: T, mut impact: Impact) -> Prepared<T> {
        self.maps.describe(&mut impact);
        // Make the exact grants visible on start, scale and rollout plans,
        // including revisions that differ from the group's current one.
        let mut grants = BTreeMap::new();
        for (id, transitions) in &self.pending {
            if transitions
                .iter()
                .any(|entry| entry.phase == crate::Phase::Assigned)
                && let Some(a) = self.desired.assignments.get(id)
                && let Ok(manifest) = self.desired.manifest(a.template_id, a.revision)
                && !manifest.secrets.is_empty()
            {
                grants.insert(*id, &manifest.secrets);
            }
        }
        if !grants.is_empty() && impact.changes.is_object() {
            impact.changes["service_secrets"] = json!(grants);
        }
        Prepared {
            observed: json!({
                "desired": self.desired_version,
                "observed": self.observed_version,
                "networks": self.index_version,
            }),
            sample: None,
            partial: None,
            arena_activity: None,
            routing: None,
            limits: None,
            queues: None,
            scaling: None,
            console: None,
            results: None,
            impact,
            output,
            snapshot: self,
        }
    }
}
