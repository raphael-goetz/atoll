//! Ephemeral evidence for one network. The trusted host supplies this handle
//! to the audited registry. Never take a participant, investigation grant or
//! network from an unverified request. Step 84 owns durable case storage.

use std::{
    collections::{BTreeMap, BTreeSet, LinkedList},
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

/// Maximum live entries from one sender in each independently retained channel.
pub const MAX_PER_AUTHOR: usize = 256;
const REPORT_BYTES: usize = 220 * 1024;
const REPORT_MESSAGES: usize = 8;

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

/// One approved public message for the staff chat stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamItem {
    /// Buffer sequence. Resume after it.
    pub cursor: u64,
    /// Redacted delivery record.
    pub record: DeliveryRecord,
    /// Distinct approved display texts, in delivery order. Never held text.
    pub texts: Vec<String>,
}

/// One page of [History::public_since].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamPage {
    /// Matching messages in capture order.
    pub items: Vec<StreamItem>,
    /// Cursor to resume from. Covers scanned entries the filter skipped.
    pub next: u64,
    /// Entries after the requested cursor have expired or been evicted, or the
    /// history started over since. `next` is below the cursor only in the
    /// second case; the page then starts at the oldest entry.
    pub gap: bool,
}

// In-flight reports pin immutable encoded bytes while the buffer rotates.
#[derive(Clone)]
struct Entry {
    id: MessageId,
    sender: PlayerRef,
    at: Timestamp,
    bytes: Arc<[u8]>,
}

impl Entry {
    fn cost(&self) -> usize {
        // Charge both indexes, conservatively counting an author header per entry.
        size_of::<(u64, Self)>()
            + size_of::<(PlayerRef, LinkedList<u64>)>()
            + size_of::<u64>()
            + 4 * size_of::<usize>()
            + self.bytes.len()
    }

    fn decode(&self) -> Result<Evidence, ApiError> {
        serde_json::from_slice(&self.bytes).map_err(|_| unavailable())
    }
}

struct Buffer {
    limit: Window,
    // Sequence order also breaks ties when messages share a timestamp.
    // Sequences only grow until the host restarts, which starts over at one.
    next: u64,
    entries: BTreeMap<u64, Entry>,
    authors: BTreeMap<PlayerRef, LinkedList<u64>>,
    bytes: usize,
}

impl Buffer {
    fn new(limit: Window) -> Self {
        Self {
            limit,
            next: 1,
            entries: BTreeMap::new(),
            authors: BTreeMap::new(),
            bytes: 0,
        }
    }

    // Global and per-author eviction both remove that author's oldest entry.
    fn evict(&mut self, sequence: u64) {
        if let Some(entry) = self.entries.remove(&sequence) {
            self.bytes -= entry.cost();
            if let Some(ids) = self.authors.get_mut(&entry.sender) {
                let removed = ids.pop_front();
                debug_assert_eq!(removed, Some(sequence));
                if ids.is_empty() {
                    self.authors.remove(&entry.sender);
                }
            }
        }
    }

    fn expire(&mut self, now: Timestamp) {
        let age = Duration::from_secs(u64::from(self.limit.seconds));
        while let Some((&sequence, entry)) = self.entries.first_key_value()
            && now
                .duration_since(entry.at)
                .is_some_and(|elapsed| elapsed >= age)
        {
            self.evict(sequence);
        }
    }

    fn push(&mut self, evidence: &Evidence) -> Result<(), ApiError> {
        let record = &evidence.dispatch.record;
        self.expire(record.at);
        if self
            .entries
            .last_key_value()
            .is_some_and(|(_, entry)| entry.at > record.at)
        {
            return Err(unavailable());
        }
        let sequence = self.next;
        self.next = sequence.checked_add(1).ok_or_else(unavailable)?;
        let entry = Entry {
            id: record.id,
            sender: record.sender,
            at: record.at,
            bytes: serde_json::to_vec(evidence)
                .map_err(|_| unavailable())?
                .into(),
        };
        let cost = entry.cost();
        let max = self.limit.bytes as usize;
        if cost > max {
            return Ok(());
        }
        if let Some(ids) = self.authors.get(&record.sender)
            && ids.len() >= MAX_PER_AUTHOR
            && let Some(&first) = ids.front()
        {
            self.evict(first);
        }
        while self.bytes > max - cost {
            let (&first, _) = self.entries.first_key_value().ok_or_else(unavailable)?;
            self.evict(first);
        }
        self.bytes += cost;
        self.authors
            .entry(record.sender)
            .or_default()
            .push_back(sequence);
        self.entries.insert(sequence, entry);
        Ok(())
    }

    // Drop what these players sent and take them off the recipient lists of
    // what others sent.
    fn forget(&mut self, players: &BTreeSet<PlayerRef>) -> Result<(), ApiError> {
        for player in players {
            for sequence in self.authors.remove(player).unwrap_or_default() {
                if let Some(entry) = self.entries.remove(&sequence) {
                    self.bytes -= entry.cost();
                }
            }
        }
        let names: Vec<String> = players.iter().map(ToString::to_string).collect();
        for entry in self.entries.values_mut() {
            // Decode only what mentions one of them.
            let text = std::str::from_utf8(&entry.bytes).map_err(|_| unavailable())?;
            if !names.iter().any(|name| text.contains(name)) {
                continue;
            }
            let mut evidence = entry.decode()?;
            strip(&mut evidence, players);
            let before = entry.cost();
            entry.bytes = serde_json::to_vec(&evidence)
                .map_err(|_| unavailable())?
                .into();
            self.bytes = self.bytes - before + entry.cost();
        }
        Ok(())
    }

    fn get(&self, id: MessageId, now: Timestamp) -> Option<&Entry> {
        self.entries
            .values()
            .rev()
            .find(|entry| entry.at <= now && entry.id == id)
    }
}

struct Buffers {
    revision: u64,
    public: Buffer,
    private: BTreeMap<String, Buffer>,
    // Erased players. A session that outlives the erasure for a moment must
    // not refill the buffers.
    erased: BTreeSet<PlayerRef>,
}

fn strip(evidence: &mut Evidence, players: &BTreeSet<PlayerRef>) {
    let dispatch = &mut evidence.dispatch;
    dispatch.displayed.retain_mut(|shown| {
        shown.recipients.retain(|player| !players.contains(player));
        !shown.recipients.is_empty()
    });
    // A report seals the surviving variants and checks this count against
    // their recipients. A bystander's erasure must not invalidate that seal.
    let recipients: usize = dispatch.displayed.iter().map(|d| d.recipients.len()).sum();
    dispatch.record.delivered = u32::try_from(recipients).unwrap_or(u32::MAX);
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
                revision: config.revision,
                public: Buffer::new(config.public_window),
                private: private_buffers(config),
                erased: BTreeSet::new(),
            })),
        }
    }

    fn lock(&self, network: NetworkId) -> Result<MutexGuard<'_, Buffers>, ApiError> {
        if self.network != network {
            return Err(denied());
        }
        self.buffers.lock().map_err(|_| unavailable())
    }

    /// The listener must catch up with committed capture changes before
    /// granting access to a private message.
    pub fn revision(&self, network: NetworkId) -> Result<u64, ApiError> {
        Ok(self.lock(network)?.revision)
    }

    pub(crate) fn install(&self, config: &Configuration, missed: bool) -> Result<(), ApiError> {
        let mut buffers = self.lock(self.network)?;
        // A disabled, resized or recreated capture must never inherit older data.
        if buffers.public.limit != config.public_window || missed {
            let next = buffers.public.next;
            buffers.public = Buffer::new(config.public_window);
            buffers.public.next = next;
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
        buffers.revision = config.revision;
        Ok(())
    }

    /// Drop the messages of erased players and their entries as recipients of
    /// other messages. Supply every current row of [crate::privacy::erased].
    /// Until a row is pruned, nothing about that player is captured again.
    pub fn forget(&self, network: NetworkId, erased: &BTreeSet<PlayerRef>) -> Result<(), ApiError> {
        let mut buffers = self.lock(network)?;
        let new: BTreeSet<_> = erased.difference(&buffers.erased).copied().collect();
        if !new.is_empty() {
            buffers.public.forget(&new)?;
            for buffer in buffers.private.values_mut() {
                buffer.forget(&new)?;
            }
        }
        // Remember them only after every buffer succeeded, so a failure retries.
        buffers.erased.clone_from(erased);
        Ok(())
    }

    pub(crate) fn capture(&self, policy: Retention, evidence: &Evidence) -> Result<(), ApiError> {
        let mut buffers = self.lock(self.network)?;
        if buffers.erased.contains(&evidence.dispatch.record.sender) {
            return Ok(());
        }
        let stripped = (!buffers.erased.is_empty()).then(|| {
            let mut copy = evidence.clone();
            strip(&mut copy, &buffers.erased);
            copy
        });
        let evidence = stripped.as_ref().unwrap_or(evidence);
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

    /// Network whose buffers this handle holds.
    pub fn network(&self) -> NetworkId {
        self.network
    }

    /// Highest sequence assigned in the public buffer, zero before the first
    /// message. A live reader compares it with its cursor to learn of news.
    pub fn latest(&self, network: NetworkId) -> Result<u64, ApiError> {
        Ok(self.lock(network)?.public.next - 1)
    }

    /// Approved public messages after `after` in capture order, at most
    /// `limit`. Rejected and held attempts are skipped; held text is never
    /// returned. `gap` reports that entries after the cursor have expired or
    /// been evicted. A cursor above the newest sequence is from before a host
    /// restart: it is a gap too, and the page starts at the oldest entry. The
    /// caller applies access checks and audit.
    pub fn public_since(
        &self,
        network: NetworkId,
        after: u64,
        limit: usize,
        mut keep: impl FnMut(&DeliveryRecord) -> bool,
        now: Timestamp,
    ) -> Result<StreamPage, ApiError> {
        // Copy the shared bytes under the lock, decode after releasing it.
        let (after, entries, gap, through) = {
            let mut buffers = self.lock(network)?;
            buffers.public.expire(now);
            let latest = buffers.public.next - 1;
            let restarted = after > latest;
            let after = if restarted { 0 } else { after };
            let mut through = latest;
            let entries: Vec<(u64, Entry)> = buffers
                .public
                .entries
                .range(after.saturating_add(1)..)
                .take_while(|(seq, entry)| {
                    if entry.at > now {
                        through = **seq - 1;
                        return false;
                    }
                    true
                })
                .map(|(seq, entry)| (*seq, entry.clone()))
                .collect();
            (after, entries, restarted, through)
        };
        let mut page = StreamPage {
            items: Vec::new(),
            next: after,
            gap,
        };
        for (cursor, entry) in entries {
            if page.items.len() >= limit {
                break;
            }
            // Every scanned entry advances the cursor, matching or not, so a
            // filtered reader never rescans the same window.
            page.gap |= cursor != page.next.saturating_add(1);
            page.next = cursor;
            let evidence = entry.decode()?;
            let dispatch = evidence.dispatch;
            if dispatch.displayed.is_empty() || !keep(&dispatch.record) {
                continue;
            }
            let mut texts: Vec<String> = Vec::new();
            for shown in dispatch.displayed {
                if !texts.contains(&shown.display.text) {
                    texts.push(shown.display.text);
                }
            }
            page.items.push(StreamItem {
                cursor,
                record: dispatch.record,
                texts,
            });
        }
        if page.items.len() < limit && page.next < through {
            page.gap = true;
            page.next = through;
        }
        Ok(page)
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
            .values()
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
        Self::freeze(self.public(network, id, now)?, reporter, case_id, now)?.ok_or_else(missing)
    }

    // Pin one author's bounded entries under one lock. Decode, verify
    // delivery and seal the copies after releasing the lock.
    fn public_by_author(
        &self,
        network: NetworkId,
        subject: PlayerRef,
        now: Timestamp,
    ) -> Result<Vec<Entry>, ApiError> {
        let mut buffers = self.lock(network)?;
        let buffer = &mut buffers.public;
        buffer.expire(now);
        let Some(ids) = buffer.authors.get(&subject) else {
            return Ok(Vec::new());
        };
        Ok(ids
            .iter()
            .rev()
            .filter_map(|id| buffer.entries.get(id))
            .filter(|entry| entry.at <= now)
            .cloned()
            .collect())
    }

    /// Preserve distinct cited sources in request order at one point in
    /// buffer history. Ignore unrelated, expired and undelivered messages.
    pub fn freeze_cited_public(
        &self,
        network: NetworkId,
        reporter: PlayerRef,
        subject: PlayerRef,
        statement: CaseId,
        ids: &[MessageId],
        now: Timestamp,
    ) -> Result<Vec<CaseSnapshot>, ApiError> {
        if ids.len() > atoll_moderation::cases::MAX_EVIDENCE {
            return Err(ApiError::new(ErrorCode::InvalidInput, "Too many sources"));
        }
        let entries = self.public_by_author(network, subject, now)?;
        let mut seen = BTreeSet::new();
        let mut snapshots = Vec::new();
        for id in ids {
            if seen.insert(*id)
                && let Some(entry) = entries.iter().find(|entry| entry.id == *id)
                && let Some(snapshot) = Self::freeze(entry.decode()?, reporter, statement, now)?
            {
                snapshots.push(snapshot);
            }
        }
        Ok(snapshots)
    }

    /// Freeze up to eight recent public messages by this subject that the
    /// reporter received. The encoded array fits within 220 KiB. Never expose
    /// the snapshots themselves to the reporter.
    pub fn freeze_recent_public(
        &self,
        network: NetworkId,
        reporter: PlayerRef,
        subject: PlayerRef,
        statement: CaseId,
        now: Timestamp,
    ) -> Result<Vec<CaseSnapshot>, ApiError> {
        let entries = self.public_by_author(network, subject, now)?;
        let mut snapshots = Vec::new();
        let mut remaining = REPORT_BYTES - 2; // JSON array brackets
        for entry in entries {
            if entry.bytes.len() > remaining {
                continue;
            }
            let Some(snapshot) = Self::freeze(entry.decode()?, reporter, statement, now)? else {
                continue;
            };
            let size = serde_json::to_vec(&snapshot)
                .map_err(|_| unavailable())?
                .len()
                + usize::from(!snapshots.is_empty());
            if size > remaining {
                continue;
            }
            remaining -= size;
            snapshots.push(snapshot);
            if snapshots.len() == REPORT_MESSAGES {
                break;
            }
        }
        Ok(snapshots)
    }

    fn freeze(
        evidence: Evidence,
        reporter: PlayerRef,
        case_id: CaseId,
        now: Timestamp,
    ) -> Result<Option<CaseSnapshot>, ApiError> {
        if !evidence
            .dispatch
            .displayed
            .iter()
            .any(|d| d.recipients.contains(&reporter))
        {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(&(case_id, now, &evidence)).map_err(|_| unavailable())?;
        Ok(Some(CaseSnapshot {
            case_id,
            frozen_at: now,
            evidence,
            digest: blake3::hash(&bytes).to_hex().to_string(),
        }))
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
