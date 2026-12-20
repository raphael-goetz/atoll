//! Ordered, immutable backend snapshots. No directory I/O on socket tasks.

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use atoll_types::{GroupId, InstanceId};
use serde::Deserialize;
use tokio::sync::watch;

use crate::ProxyError;

/// A single replica lifetime. Unknown occupancy is distinct from zero.
/// Static entries explicitly attest readiness. Managed publishers must only set
/// it after authenticated registration, reachability and engine readiness.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    /// Trusted routing group. Required for moderated placements.
    pub group: Option<GroupId>,
    /// Control-plane instance identifier. Required for moderated placements.
    pub instance: Option<InstanceId>,
    /// Stable replica identifier.
    pub replica: String,
    /// Monotonic lifetime number for this replica.
    pub generation: u64,
    /// Trusted destination, independent of the client's handshake host.
    #[serde(deserialize_with = "crate::config::address")]
    pub endpoint: SocketAddr,
    /// Eligible for new connections in this generation.
    pub ready: bool,
    /// Accept automatic fallback and placement from limbo. Defaults to true
    /// for the standalone lobby configuration.
    #[serde(default = "default_lobby")]
    pub lobby: bool,
    /// Keep existing sessions, refuse all new assignments.
    #[serde(default)]
    pub draining: bool,
    /// Java protocol number, defaulting to the workspace pin.
    #[serde(default = "default_protocol")]
    pub protocol: i32,
    /// Maximum simultaneous connections.
    pub capacity: u32,
    /// Connections already in use outside this proxy, including spectators.
    pub connections: Option<u32>,
    /// Optional maximum number of active players.
    pub participant_limit: Option<u32>,
    /// Active players outside this proxy.
    pub participants: Option<u32>,
    /// Unix time in seconds. Static entries can omit the lease.
    pub lease_until: Option<u64>,
    /// Gameplay phase reported by the runtime.
    pub phase: Option<String>,
    /// Capabilities reported by this generation.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Release currently served.
    pub release: Option<String>,
}

fn default_lobby() -> bool {
    true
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
            generation,
            endpoint,
            ready: true,
            lobby: true,
            draining: false,
            protocol: atoll_wire::PROTOCOL_VERSION,
            capacity,
            connections: Some(0),
            participant_limit: None,
            participants: None,
            lease_until: None,
            phase: None,
            capabilities: Vec::new(),
            release: None,
        }
    }

    pub(crate) fn available(&self, assigned: u32) -> bool {
        self.ready
            && !self.draining
            && self.protocol == atoll_wire::PROTOCOL_VERSION
            && !self
                .phase
                .as_deref()
                .is_some_and(|phase| phase.eq_ignore_ascii_case("draining"))
            && self
                .connections
                .is_some_and(|count| assigned < self.capacity.saturating_sub(count))
            && self.participant_limit.is_none_or(|limit| {
                self.participants
                    .is_some_and(|count| assigned < limit.saturating_sub(count))
            })
            && self.lease_until.is_none_or(|expiry| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .is_ok_and(|age| age.as_secs() < expiry)
            })
    }
}

/// A complete view in selection order, atomically replaced on publication.
#[derive(Debug)]
pub struct Snapshot {
    revision: u64,
    backends: Vec<Backend>,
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
        Ok(Self { revision, backends })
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

/// A single writer for a future control-plane subscription. Only complete
/// snapshots are accepted, so a reconnect or skipped revision cannot lose a
/// removal. Retain the last generation across removals to fence late reports.
pub struct DirectoryPublisher {
    sender: watch::Sender<Arc<Snapshot>>,
    generations: HashMap<String, u64>,
}

/// The receive side of an ordered directory feed.
pub struct LiveDirectory(watch::Receiver<Arc<Snapshot>>);

impl BackendDirectory for LiveDirectory {
    fn snapshot(&self) -> Arc<Snapshot> {
        let current = self.0.borrow().clone();
        if self.0.has_changed().is_err() {
            return Arc::new(Snapshot {
                revision: current.revision,
                backends: Vec::new(),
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
        let mut b = lobby();
        b.participant_limit = Some(1);
        assert!(!b.available(0));
        b.participants = Some(0);
        assert!(b.available(0));
        assert!(!b.available(1));
        b.participant_limit = None;
        b.connections = Some(4);
        assert!(b.available(0));
        assert!(!b.available(1));
        b.connections = Some(5);
        assert!(!b.available(0));
        b.connections = None;
        assert!(!b.available(0));
        b.connections = Some(0);
        b.ready = false;
        assert!(!b.available(0));
        b.ready = true;
        b.lease_until = Some(0);
        assert!(!b.available(0));
        assert!(StaticDirectory::new(vec![b.clone(), b]).is_err());
    }
}
