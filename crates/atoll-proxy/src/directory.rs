//! Ordered, immutable backend snapshots. No directory I/O on socket tasks.

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::Arc,
};

use atoll_routing::{CompiledPolicy, Replica};
use atoll_types::{GroupId, InstanceId};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::ProxyError;

/// A single replica lifetime. Unknown occupancy is distinct from zero.
/// Static entries explicitly attest readiness. Managed publishers must only set
/// it after authenticated registration, reachability and engine readiness.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    /// Trusted routing group. Required for moderated placements.
    pub group: Option<GroupId>,
    /// Control-plane instance identifier. Required for moderated placements.
    pub instance: Option<InstanceId>,
    /// Stable replica identifier.
    pub replica: String,
    /// Optional group name for standalone replicas without a trusted group ID.
    /// A control-plane group ID takes precedence for routing and sanctions.
    #[serde(default)]
    pub routing_group: String,
    /// Monotonic lifetime number for this replica.
    pub generation: u64,
    /// Trusted destination, independent of the client's handshake host.
    #[serde(deserialize_with = "crate::config::address")]
    pub endpoint: SocketAddr,
    /// Eligible for new connections in this generation.
    pub ready: bool,
    /// Reachable according to the directory.
    #[serde(default = "default_true")]
    pub online: bool,
    /// Maintenance or access policy blocks this destination.
    #[serde(default)]
    pub blocked: bool,
    /// Runtime or health checks have failed.
    #[serde(default)]
    pub failed: bool,
    /// Accept automatic fallback and placement from limbo. Defaults to true
    /// for the standalone lobby configuration.
    #[serde(default = "default_true")]
    pub lobby: bool,
    /// Keep existing sessions, refuse all new assignments.
    #[serde(default)]
    pub draining: bool,
    /// Java protocol number, defaulting to the workspace pin.
    #[serde(default = "default_protocol")]
    pub protocol: i32,
    /// Maximum simultaneous connections.
    pub capacity: u32,
    /// Relative weight for lobby distribution.
    #[serde(default = "default_weight")]
    pub weight: u32,
    /// Seats pending in the directory.
    #[serde(default)]
    pub pending: u32,
    /// Runtime occupancy includes this proxy's sessions for managed backends.
    #[serde(skip)]
    pub includes_local: bool,
    /// Connections already in use, including spectators.
    pub connections: Option<u32>,
    /// Optional maximum number of active players.
    pub participant_limit: Option<u32>,
    /// Active players reported in the directory.
    pub participants: Option<u32>,
    /// Optional maximum number of spectators, within the connection limit.
    pub spectator_limit: Option<u32>,
    /// Spectator holds reported by the directory.
    #[serde(default)]
    pub spectator_pending: u32,
    /// Unix time in seconds. Static entries can omit the lease.
    pub lease_until: Option<u64>,
    /// Gameplay phase reported by the runtime.
    pub phase: Option<String>,
    /// The process belongs to one round and takes no ordinary login.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    /// Capabilities reported by this generation.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Release currently served.
    pub release: Option<String>,
    /// The engine runs inside this process and has no control-plane
    /// assignment. Its seats come from the listener's own standalone
    /// authority, and it gets plain Velocity forwarding without a handoff
    /// proof. A proxy behind a shared network authority never routes to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hosted: bool,
}

fn default_true() -> bool {
    true
}
fn default_weight() -> u32 {
    1
}
fn default_protocol() -> i32 {
    atoll_wire::PROTOCOL_VERSION
}

impl Backend {
    /// A ready, empty static destination.
    pub fn ready(replica: &str, generation: u64, endpoint: SocketAddr, capacity: u32) -> Self {
        Self {
            group: None,
            instance: None,
            replica: replica.into(),
            routing_group: String::new(),
            generation,
            endpoint,
            ready: true,
            online: true,
            blocked: false,
            failed: false,
            lobby: true,
            draining: false,
            protocol: atoll_wire::PROTOCOL_VERSION,
            capacity,
            weight: 1,
            pending: 0,
            includes_local: false,
            connections: Some(0),
            participant_limit: None,
            participants: None,
            spectator_limit: None,
            spectator_pending: 0,
            lease_until: None,
            phase: None,
            exclusive: false,
            capabilities: Vec::new(),
            release: None,
            hosted: false,
        }
    }

    /// An engine that this process hosts itself. Only an explicit move names
    /// it: it takes no lobby or fallback traffic. Raise the generation when
    /// the same instance returns after a removal.
    pub fn hosted(
        group: GroupId,
        instance: InstanceId,
        generation: u64,
        endpoint: SocketAddr,
        capacity: u32,
    ) -> Self {
        Self {
            group: Some(group),
            instance: Some(instance),
            lobby: false,
            hosted: true,
            ..Self::ready(&instance.to_string(), generation, endpoint, capacity)
        }
    }

    /// Attach an authority-supplied endpoint to a managed directory entry.
    /// Moderated publishers must supply the trusted group and instance separately.
    pub fn from_replica(replica: Replica, endpoint: SocketAddr) -> Self {
        Self {
            group: None,
            instance: None,
            endpoint,
            includes_local: true,
            replica: replica.replica,
            routing_group: replica.group,
            generation: replica.generation,
            ready: replica.ready,
            online: replica.online,
            blocked: replica.blocked,
            failed: replica.failed,
            lobby: replica.lobby,
            draining: replica.draining,
            protocol: replica.protocol,
            capacity: replica.capacity,
            weight: replica.weight,
            pending: replica.pending,
            connections: replica.connections,
            participant_limit: replica.participant_limit,
            participants: replica.participants,
            spectator_limit: replica.spectator_limit,
            spectator_pending: replica.spectator_pending,
            lease_until: replica.lease_until,
            phase: replica.phase,
            exclusive: replica.exclusive,
            release: replica.release,
            capabilities: Vec::new(),
            hosted: false,
        }
    }

    pub(crate) fn effective_group(&self) -> String {
        self.group
            .map_or_else(|| self.routing_group.clone(), |id| id.to_string())
    }

    /// Raw directory counts. Only the admission authority merges held and
    /// confirmed seats, once for ranking and again during atomic allocation.
    pub(crate) fn candidate(&self) -> Replica {
        Replica {
            replica: self.replica.clone(),
            group: self.effective_group(),
            generation: self.generation,
            ready: self.ready,
            online: self.online,
            blocked: self.blocked,
            failed: self.failed,
            lobby: self.lobby,
            draining: self.draining,
            protocol: self.protocol,
            capacity: self.capacity,
            weight: self.weight,
            pending: self.pending,
            connections: self.connections,
            participant_limit: self.participant_limit,
            participants: self.participants,
            spectator_limit: self.spectator_limit,
            spectator_pending: self.spectator_pending,
            lease_until: self.lease_until,
            phase: self.phase.clone(),
            exclusive: self.exclusive,
            release: self.release.clone(),
        }
    }
}

/// A complete view and its compiled policy, atomically replaced on publication.
#[derive(Debug)]
pub struct Snapshot {
    revision: u64,
    backends: Vec<Backend>,
    pub(crate) policy: Arc<CompiledPolicy>,
}

impl Snapshot {
    /// Build a complete revision. A replica can appear at most once.
    pub fn new(revision: u64, backends: Vec<Backend>) -> Result<Self, ProxyError> {
        let mut ids = HashSet::new();
        if backends.len() > 4096
            || backends.iter().any(|b| {
                b.replica.trim().is_empty()
                    || b.replica.len() > 128
                    || !ids.insert(&b.replica)
                    || b.generation == 0
                    || b.endpoint.port() == 0
                    || b.endpoint.ip().is_unspecified()
                    || b.group.is_some() != b.instance.is_some()
            })
        {
            return Err(ProxyError::Config("invalid or duplicate backend"));
        }
        Ok(Self {
            revision,
            backends,
            policy: Arc::default(),
        })
    }

    /// Publish this validated policy together with the corresponding directory.
    #[must_use]
    pub fn with_policy(mut self, policy: Arc<CompiledPolicy>) -> Self {
        self.policy = policy;
        self
    }

    /// Active routing policy revision, independent of the directory revision.
    pub fn policy_revision(&self) -> u64 {
        self.policy.revision()
    }

    /// Source revision in the authority's order.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Current replicas in configured order.
    pub fn backends(&self) -> &[Backend] {
        &self.backends
    }
}

/// A nonblocking snapshot lookup. Implementations perform synchronization and
/// external requests outside this interface.
pub trait BackendDirectory: Send + Sync {
    /// Fetch the latest complete view for this login.
    fn snapshot(&self) -> Arc<Snapshot>;

    /// Subscribe to complete snapshots for live pack changes. Static
    /// directories only provide the pin read at configuration time.
    fn pack_updates(&self) -> Option<watch::Receiver<Arc<Snapshot>>> {
        None
    }
}

/// Fixed backend list for a standalone installation.
pub struct StaticDirectory(Arc<Snapshot>);

impl StaticDirectory {
    /// Validate a configured list without contacting any endpoints.
    pub fn new(backends: Vec<Backend>) -> Result<Self, ProxyError> {
        Ok(Self(Arc::new(Snapshot::new(0, backends)?)))
    }
}

impl BackendDirectory for StaticDirectory {
    fn snapshot(&self) -> Arc<Snapshot> {
        self.0.clone()
    }
}

/// A single writer for the control-plane subscription. Only complete
/// snapshots are accepted, so a reconnect or skipped revision cannot lose a
/// removal. Retain the last generation across removals to fence late reports.
pub struct DirectoryPublisher {
    sender: watch::Sender<Arc<Snapshot>>,
    generations: HashMap<String, u64>,
}

/// The receive side of an ordered directory feed.
pub struct LiveDirectory(watch::Receiver<Arc<Snapshot>>);

impl BackendDirectory for LiveDirectory {
    fn pack_updates(&self) -> Option<watch::Receiver<Arc<Snapshot>>> {
        Some(self.0.clone())
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        let current = self.0.borrow().clone();
        if self.0.has_changed().is_err() {
            return Arc::new(Snapshot {
                revision: current.revision,
                backends: Vec::new(),
                policy: current.policy.clone(),
            });
        }
        current
    }
}

impl DirectoryPublisher {
    /// Establish the initial snapshot and reader together.
    pub fn new(initial: Snapshot) -> (Self, LiveDirectory) {
        let generations = initial
            .backends
            .iter()
            .map(|b| (b.replica.clone(), b.generation))
            .collect();
        let (sender, receiver) = watch::channel(Arc::new(initial));
        (
            Self {
                sender,
                generations,
            },
            LiveDirectory(receiver),
        )
    }

    /// Reject stale snapshots as a whole. A removed replica must return with
    /// a newer generation. Revisions may jump because every view is complete.
    pub fn replace(&mut self, next: Snapshot) -> Result<(), ProxyError> {
        let current = self.sender.borrow().clone();
        let active: HashSet<_> = current.backends.iter().map(|b| &b.replica).collect();
        if next.revision <= current.revision
            || next.policy_revision() < current.policy_revision()
            || next.backends.iter().any(|b| {
                self.generations.get(&b.replica).is_some_and(|old| {
                    b.generation < *old || (b.generation == *old && !active.contains(&b.replica))
                })
            })
        {
            return Err(ProxyError::Config("stale backend revision or generation"));
        }
        for b in &next.backends {
            self.generations.insert(b.replica.clone(), b.generation);
        }
        if next.policy_revision() != current.policy_revision() {
            tracing::info!(
                revision = next.policy_revision(),
                "Activated routing policy"
            );
        }
        self.sender.send_replace(Arc::new(next));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn lobby() -> Backend {
        Backend::ready("lobby", 1, (Ipv4Addr::LOCALHOST, 25566).into(), 5)
    }

    #[test]
    fn a_hosted_backend_takes_no_lobby_traffic_and_old_files_have_none()
    -> Result<(), Box<dyn std::error::Error>> {
        let instance = InstanceId::generate();
        let endpoint = (Ipv4Addr::LOCALHOST, 25567).into();
        let hosted = Backend::hosted(GroupId::generate(), instance, 3, endpoint, 8);
        assert!(hosted.hosted && !hosted.lobby && !hosted.includes_local);
        assert_eq!(hosted.replica, instance.to_string());
        assert_eq!((hosted.generation, hosted.connections), (3, Some(0)));
        Snapshot::new(1, vec![hosted.clone()])?;
        let text = serde_json::to_value(&hosted)?;
        assert_eq!(text["hosted"], true);
        assert_eq!(serde_json::from_value::<Backend>(text)?, hosted);

        let text = serde_json::to_value(lobby())?;
        assert!(text.get("hosted").is_none());
        assert!(!serde_json::from_value::<Backend>(text)?.hosted);
        Ok(())
    }

    #[test]
    fn routing_and_sanctions_share_the_trusted_group() -> Result<(), ProxyError> {
        let mut backend = lobby();
        backend.routing_group = "standalone".into();
        assert_eq!(backend.candidate().group, "standalone");
        let group = GroupId::generate();
        backend.group = Some(group);
        assert!(Snapshot::new(1, vec![backend.clone()]).is_err());
        backend.instance = Some(InstanceId::generate());
        let snapshot = Snapshot::new(1, vec![backend])?;
        assert_eq!(snapshot.backends()[0].candidate().group, group.to_string());
        Ok(())
    }

    #[test]
    fn managed_occupancy_includes_the_listener_but_static_counts_are_external()
    -> Result<(), Box<dyn std::error::Error>> {
        use atoll_control::admission::Authority;
        use atoll_routing::seats::{Member, RequestId};
        use atoll_types::{PlayerId, players::SessionEpoch};
        use uuid::Uuid;
        let mut backend = lobby();
        backend.connections = Some(2);
        backend.pending = 1;
        backend.spectator_limit = Some(2);
        backend.participants = Some(2);
        let replica = backend.candidate();
        let authority = Authority::standalone();
        let member = Member {
            player: PlayerId(Uuid::from_u128(1)),
            epoch: SessionEpoch::generate(),
            reference: None,
        };
        let claim = authority.reserve(
            RequestId::generate(),
            member,
            &Default::default(),
            &replica,
            false,
        )?;
        authority.redeem(&claim)?;
        authority.confirm(&claim, member.epoch)?;
        let pressure = authority.pressure(PlayerId(Uuid::from_u128(2)))?;
        let mut external = replica.clone();
        pressure.apply(&mut external, backend.includes_local);
        assert_eq!(external.connections, Some(3));
        let managed = Backend::from_replica(replica.clone(), backend.endpoint);
        let mut observed = managed.candidate();
        pressure.apply(&mut observed, managed.includes_local);
        assert_eq!(observed, replica);
        Ok(())
    }

    #[test]
    fn policy_and_directory_revisions_cannot_move_backwards()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = CompiledPolicy::compile(4, &atoll_routing::RuleSet::default())?;
        let (mut publisher, reader) = DirectoryPublisher::new(Snapshot::new(1, vec![lobby()])?);
        let before = reader.snapshot();
        publisher.replace(Snapshot::new(2, vec![lobby()])?.with_policy(Arc::new(policy)))?;
        assert_eq!(before.policy_revision(), 0);
        assert_eq!(reader.snapshot().policy_revision(), 4);
        assert!(publisher.replace(Snapshot::new(3, vec![lobby()])?).is_err());
        assert_eq!(reader.snapshot().revision(), 2);
        Ok(())
    }

    #[test]
    fn full_views_recover_skipped_revisions_and_fence_replaced_replicas() -> Result<(), ProxyError>
    {
        let (mut publisher, reader) = DirectoryPublisher::new(Snapshot::new(1, vec![lobby()])?);
        let before = reader.snapshot();
        publisher.replace(Snapshot::new(4, vec![])?)?;
        assert!(reader.snapshot().backends().is_empty());
        assert_eq!(before.backends(), &[lobby()]);
        assert!(publisher.replace(Snapshot::new(5, vec![lobby()])?).is_err());
        let next = Backend {
            generation: 2,
            ..lobby()
        };
        publisher.replace(Snapshot::new(6, vec![next])?)?;
        assert!(publisher.replace(Snapshot::new(5, vec![])?).is_err());
        assert!(publisher.replace(Snapshot::new(7, vec![lobby()])?).is_err());
        assert_eq!(reader.snapshot().revision(), 6);
        drop(publisher);
        assert!(reader.snapshot().backends().is_empty());
        Ok(())
    }

    #[test]
    fn readiness_counts_and_leases_are_independent() {
        let available = |b: &Backend, pending| {
            let mut candidate = b.candidate();
            candidate.pending = pending;
            let request = atoll_routing::RouteRequest {
                protocol: atoll_wire::PROTOCOL_VERSION,
                ..Default::default()
            };
            CompiledPolicy::default()
                .evaluate(&request, &[candidate], 1)
                .selected
                .is_some()
        };
        let mut b = lobby();
        b.participant_limit = Some(1);
        assert!(!available(&b, 0));
        b.participants = Some(0);
        assert!(available(&b, 0));
        assert!(!available(&b, 1));
        b.participant_limit = None;
        b.connections = Some(4);
        assert!(available(&b, 0));
        assert!(!available(&b, 1));
        b.connections = Some(5);
        assert!(!available(&b, 0));
        b.connections = None;
        assert!(!available(&b, 0));
        b.connections = Some(0);
        b.ready = false;
        assert!(!available(&b, 0));
        b.ready = true;
        b.lease_until = Some(0);
        assert!(!available(&b, 0));
        assert!(StaticDirectory::new(vec![b.clone(), b]).is_err());
    }
}
