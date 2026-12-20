//! Ephemeral evidence for one network. The trusted host supplies this handle
//! to the audited registry. Never take a participant, investigation grant or
//! network from an unverified request. Step 84 owns durable case storage.

use std::{
    collections::{BTreeMap, LinkedList},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use atoll_types::{
    AccountId, ApiError, CaseId, ErrorCode, NetworkId, Timestamp,
    chat::{
        CaseSnapshot, Configuration, DeliveryRecord, Evidence, MessageId, ParticipantView,
        Retention, Window,
    },
    players::PlayerRef,
};

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Chat evidence unavailable")
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Chat evidence access denied")
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Chat evidence buffer unavailable")
}

/// Live case authority installed by the host for one request. A case number
/// in a query never creates this proof. No serialization or wildcard grant.
pub struct Investigation {
    /// Network owning the case.
    pub network: NetworkId,
    /// Currently authorized reviewer.
    pub investigator: AccountId,
    /// The investigation for which access was granted.
    pub case_id: CaseId,
    /// Exact permitted message, independent of channel membership changes.
    pub id: MessageId,
    /// Exclusive deadline, rechecked on access.
    pub expires_at: Timestamp,
}

/// Aggregate occupancy of a single rolling buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Occupancy {
    /// Live message count.
    pub entries: usize,
    /// Encoded payloads, timestamps, identifiers and queue nodes.
    pub bytes: usize,
}

// A compact boxed payload bounds retained allocation independently of string
// capacity, JSON escaping, number of recipients, and representation count.
// Linked nodes release their space on eviction, even after a one-off burst.
struct Entry {
    id: MessageId,
    at: Timestamp,
    bytes: Box<[u8]>,
}

impl Entry {
    fn cost(&self) -> usize {
        size_of::<Self>() + 2 * size_of::<usize>() + self.bytes.len()
    }

    fn decode(&self) -> Result<Evidence, ApiError> {
        serde_json::from_slice(&self.bytes).map_err(|_| unavailable())
    }
}

struct Buffer {
    limit: Window,
    entries: LinkedList<Entry>,
    bytes: usize,
}

impl Buffer {
    fn new(limit: Window) -> Self {
        Self {
            limit,
            entries: LinkedList::new(),
            bytes: 0,
        }
    }

    fn evict(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.bytes -= entry.cost();
        }
    }

    fn expire(&mut self, now: Timestamp) {
        let age = Duration::from_secs(u64::from(self.limit.seconds));
        while self.entries.front().is_some_and(|entry| {
            now.duration_since(entry.at)
                .is_some_and(|elapsed| elapsed >= age)
        }) {
            self.evict();
        }
    }

    fn push(&mut self, evidence: &Evidence) -> Result<(), ApiError> {
        let record = &evidence.dispatch.record;
        self.expire(record.at);
        if self
            .entries
            .back()
            .is_some_and(|entry| entry.at > record.at)
        {
            return Err(unavailable());
        }
        let entry = Entry {
            id: record.id,
            at: record.at,
            bytes: serde_json::to_vec(evidence)
                .map_err(|_| unavailable())?
                .into_boxed_slice(),
        };
        let cost = entry.cost();
        let max = self.limit.bytes as usize;
        if cost > max {
            return Ok(());
        }
        while self.bytes > max - cost {
            self.evict();
        }
        self.bytes += cost;
        self.entries.push_back(entry);
        Ok(())
    }

    fn get(&self, id: MessageId, now: Timestamp) -> Option<&Entry> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.at <= now && entry.id == id)
    }
}

struct Buffers {
    public: Buffer,
    private: BTreeMap<String, Buffer>,
}

/// Shared read handle. All user-facing accesses must pass through the registry
/// with its audit sink. Host maintenance and report preservation use this API directly.
#[derive(Clone)]
pub struct History {
    network: NetworkId,
    buffers: Arc<Mutex<Buffers>>,
}

impl History {
    pub(crate) fn new(network: NetworkId, config: &Configuration) -> Self {
        Self {
            network,
            buffers: Arc::new(Mutex::new(Buffers {
                public: Buffer::new(config.public_window),
                private: private_buffers(config),
            })),
        }
    }

    fn lock(&self, network: NetworkId) -> Result<MutexGuard<'_, Buffers>, ApiError> {
        if self.network != network {
            return Err(denied());
        }
        self.buffers.lock().map_err(|_| unavailable())
    }

    pub(crate) fn install(&self, config: &Configuration, missed: bool) -> Result<(), ApiError> {
        let mut buffers = self.lock(self.network)?;
        // A disabled, resized or recreated capture must never inherit older data.
        if buffers.public.limit != config.public_window || missed {
            buffers.public = Buffer::new(config.public_window);
        }
        let mut next = private_buffers(config);
        if !missed {
            for (name, buffer) in &mut next {
                if let Some(previous) = buffers.private.remove(name)
                    && previous.limit == buffer.limit
                {
                    *buffer = previous;
                }
            }
        }
        buffers.private = next;
        Ok(())
    }

    pub(crate) fn capture(&self, policy: Retention, evidence: &Evidence) -> Result<(), ApiError> {
        let mut buffers = self.lock(self.network)?;
        match policy {
            Retention::Public => buffers.public.push(evidence),
            Retention::Private(None) => Ok(()),
            Retention::Private(Some(_)) => buffers
                .private
                .get_mut(&evidence.dispatch.record.channel)
                .ok_or_else(unavailable)?
                .push(evidence),
        }
    }

    /// Run on the host's maintenance tick to release expired idle data.
    /// Reads enforce expiry even if the maintenance tick is delayed.
    pub fn expire(&self, now: Timestamp) -> Result<Occupancy, ApiError> {
        let mut buffers = self.lock(self.network)?;
        for buffer in buffers.private.values_mut() {
            buffer.expire(now);
        }
        buffers.public.expire(now);
        Ok(Occupancy {
            entries: buffers.public.entries.len(),
            bytes: buffers.public.bytes,
        })
    }

    /// Newest public records, with no captured text or private channel metadata.
    pub fn records(
        &self,
        network: NetworkId,
        limit: u16,
        now: Timestamp,
    ) -> Result<Vec<DeliveryRecord>, ApiError> {
        if !(1..=100).contains(&limit) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Supply a limit from 1 to 100",
            ));
        }
        let mut buffers = self.lock(network)?;
        buffers.public.expire(now);
        buffers
            .public
            .entries
            .iter()
            .rev()
            .filter(|entry| entry.at <= now)
            .take(usize::from(limit))
            .map(|entry| Ok(entry.decode()?.dispatch.record))
            .collect()
    }

    /// Resolve a public record to its actual presentations and recipients.
    pub fn public(
        &self,
        network: NetworkId,
        id: MessageId,
        now: Timestamp,
    ) -> Result<Evidence, ApiError> {
        let mut buffers = self.lock(network)?;
        buffers.public.expire(now);
        buffers.public.get(id, now).ok_or_else(missing)?.decode()
    }

    /// Freeze only a message actually delivered to the verified reporter.
    /// The copy is independent of the rolling buffer and never returned to the reporter.
    pub fn freeze_public(
        &self,
        network: NetworkId,
        reporter: PlayerRef,
        case_id: CaseId,
        id: MessageId,
        now: Timestamp,
    ) -> Result<CaseSnapshot, ApiError> {
        let evidence = self.public(network, id, now)?;
        if !evidence
            .dispatch
            .displayed
            .iter()
            .any(|d| d.recipients.contains(&reporter))
        {
            return Err(missing());
        }
        let bytes = serde_json::to_vec(&(case_id, now, &evidence)).map_err(|_| unavailable())?;
        Ok(CaseSnapshot {
            case_id,
            frozen_at: now,
            evidence,
            digest: blake3::hash(&bytes).to_hex().to_string(),
        })
    }

    fn private(
        &self,
        network: NetworkId,
        id: MessageId,
        now: Timestamp,
    ) -> Result<Evidence, ApiError> {
        let mut buffers = self.lock(network)?;
        for buffer in buffers.private.values_mut() {
            buffer.expire(now);
            if let Some(entry) = buffer.get(id, now) {
                return entry.decode();
            }
        }
        Err(missing())
    }

    /// Check the per-request grant against the authenticated staff identity and query.
    pub fn investigate(
        &self,
        network: NetworkId,
        actor: AccountId,
        case_id: CaseId,
        id: MessageId,
        grant: &Investigation,
        now: Timestamp,
    ) -> Result<Evidence, ApiError> {
        if grant.network != network
            || grant.investigator != actor
            || grant.case_id != case_id
            || grant.id != id
            || grant.expires_at <= now
        {
            return Err(denied());
        }
        self.private(network, id, now)
    }

    /// A verified participant sees only their own variant or the representations
    /// of their own sent message. No recipients, held bodies or hidden identities.
    pub fn participant(
        &self,
        network: NetworkId,
        player: PlayerRef,
        id: MessageId,
        now: Timestamp,
    ) -> Result<ParticipantView, ApiError> {
        let dispatch = self.private(network, id, now)?.dispatch;
        let displays: Vec<_> = dispatch
            .displayed
            .into_iter()
            .filter(|d| dispatch.record.sender == player || d.recipients.contains(&player))
            .map(|d| d.display)
            .collect();
        if displays.is_empty() {
            return Err(missing());
        }
        Ok(ParticipantView {
            id,
            at: dispatch.record.at,
            channel: dispatch.record.channel,
            displays,
        })
    }
}

fn private_buffers(config: &Configuration) -> BTreeMap<String, Buffer> {
    config
        .channels
        .iter()
        .filter_map(|channel| match channel.retention {
            Retention::Private(Some(limit)) => Some((channel.name.clone(), Buffer::new(limit))),
            _ => None,
        })
        .collect()
}
