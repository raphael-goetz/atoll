//! Durable enforcement for a single proxy and network. Keep one cache owner
//! per local store and network. Apply only authenticated authority messages.
//! After each page recheck affected sessions, including address matches. Call
//! [EdgeCache::reconcile] periodically on idle links and after reconnect.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp,
    moderation::{
        AddressRange, Check, CheckContext, PolicyDecision, Restriction, SanctionId, SanctionKind,
    },
    players::PlayerRef,
};
use serde::{Deserialize, Serialize};

use crate::{
    feed::{Feed, Page, Projection, Snapshot, gap},
    policy,
};

const PROGRESS: Table<NetworkId, Progress> = Table::new("moderation.edge.progress", 1);
pub(crate) const SUBJECT: Table<(NetworkId, u64), PlayerRef> =
    Table::new("moderation.edge.subject", 1);
pub(crate) const POLICY: Table<(NetworkId, PlayerRef), Projection> =
    Table::new("moderation.edge.policy", 1);
pub(crate) const DELIVERED: Table<(NetworkId, SanctionId), ()> =
    Table::new("moderation.edge.delivered", 1);

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Progress {
    cursor: u64,
    required: u64,
    verified_at: Option<Timestamp>,
    subjects: u64,
    #[serde(default)]
    retired: u64,
}

/// Whether the last durable view is caught up and fresh.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    /// Confirmed through the latest observed authority head.
    Synchronized,
    /// The last verified view is still within the configured grace period.
    Disconnected,
    /// A known gap or partial page must be repaired first.
    CatchingUp,
    /// No verified view, clock rollback or freshness deadline reached.
    Stale,
}

/// Enforcement result including the reason for a freshness denial.
pub struct EdgeDecision {
    /// Final policy. An unverified admission always has `allowed == false`.
    pub policy: PolicyDecision,
    /// Synchronization at check time.
    pub status: Status,
    /// A verification failure independently prevented admission.
    pub unverified: bool,
}

/// One mute of the asking player that is in force.
#[derive(Clone)]
pub struct Mute {
    /// The decision, to tell a new mute from a known one.
    pub id: SanctionId,
    /// Channels it closes.
    pub channels: BTreeSet<String>,
    /// The explanation written for the player, in the player's language.
    pub message: String,
    /// When it ends by itself.
    pub until: Option<Timestamp>,
}

/// An edge cannot issue or reverse a sanction. Only the authority can change
/// policy. Writes persist progress and one-shot deliveries before returning.
pub struct EdgeCache {
    store: Store,
    network: NetworkId,
    freshness: Duration,
    progress: Progress,
    version: u64,
    connected: bool,
    policies: BTreeMap<PlayerRef, Projection>,
    ranges: BTreeMap<AddressRange, BTreeSet<PlayerRef>>,
    // A previous link can still have an expired projection until retention.
    ban_sources: BTreeMap<PlayerRef, BTreeMap<PlayerRef, Vec<Restriction>>>,
    consumed: BTreeSet<SanctionId>,
}

impl EdgeCache {
    /// Reopen a dedicated local store. A restart cannot extend freshness or
    /// claim synchronization without a fresh authority read.
    pub fn open(store: Store, network: NetworkId, freshness: Duration) -> Result<Self, ApiError> {
        let (version, progress, policies, consumed) = store.write(|tx| {
            let (version, progress) = tx
                .get(PROGRESS, &network)?
                .map(|r| (r.version, r.value))
                .unwrap_or_default();
            let mut policies = BTreeMap::new();
            for index in 0..progress.subjects {
                let subject = tx.get(SUBJECT, &(network, index))?.ok_or_else(gap)?.value;
                let entry = tx.get(POLICY, &(network, subject))?.ok_or_else(gap)?.value;
                policies.insert(subject, entry);
            }
            validate_snapshot(&policies, progress.cursor, progress.retired)?;
            // Older caches kept delivery claims after revocation. They can
            // never be needed again once their projection has been replaced.
            let live = notices(policies.values());
            let mut consumed = BTreeSet::new();
            let mut stale = Vec::new();
            tx.visit(DELIVERED, |(owner, id), _| {
                if owner == network {
                    if live.contains(&id) {
                        consumed.insert(id);
                    } else {
                        stale.push(id);
                    }
                }
                Ok(())
            })?;
            for id in stale {
                tx.delete(DELIVERED, &(network, id), None)?;
            }
            Ok((version, progress, policies, consumed))
        })?;
        let mut edge = Self {
            store,
            network,
            freshness,
            progress,
            version,
            connected: false,
            policies: BTreeMap::new(),
            ranges: BTreeMap::new(),
            ban_sources: BTreeMap::new(),
            consumed,
        };
        edge.update_index(policies);
        Ok(edge)
    }

    /// The last fully applied cursor, safe to acknowledge or resume from.
    pub fn cursor(&self) -> u64 {
        self.progress.cursor
    }

    /// Mark loss of the authority immediately. Local expiry and live checks
    /// continue even after the freshness deadline.
    pub fn disconnect(&mut self) {
        self.connected = false;
    }

    /// A known hole never counts as synchronized, even across a restart.
    pub fn status(&self, now: Timestamp) -> Status {
        if self.cursor() < self.progress.required {
            Status::CatchingUp
        } else if self
            .progress
            .verified_at
            .and_then(|t| now.duration_since(t))
            .is_none_or(|age| age >= self.freshness)
        {
            Status::Stale
        } else if self.connected {
            Status::Synchronized
        } else {
            Status::Disconnected
        }
    }

    /// Install a complete view, rejecting rollback or an unaccounted absence.
    /// Successful installation is durable before any in-memory policy changes.
    pub fn install(&mut self, snapshot: Snapshot) -> Result<(), ApiError> {
        if snapshot.network != self.network || snapshot.head < self.progress.required {
            return Err(gap());
        }
        let mut missing = 0u64;
        if self.policies.iter().any(|(subject, old)| {
            if let Some(new) = snapshot.policies.get(subject) {
                new.revision < old.revision
                    || (new.revision == old.revision
                        && (new.restrictions != old.restrictions
                            || new.ban_partner != old.ban_partner))
            } else {
                // The old view was already checked against its cursor.
                missing += old.revision;
                false
            }
        }) || snapshot.retired < self.progress.retired
            || (missing != 0 && snapshot.retired - self.progress.retired <= missing)
            || validate_snapshot(&snapshot.policies, snapshot.head, snapshot.retired).is_err()
        {
            // Even a broken transfer tells us a later committed view exists.
            return self.record_gap(snapshot.head);
        }
        self.commit(
            snapshot.policies,
            snapshot.head,
            snapshot.head,
            Some(snapshot.as_of),
            Some(snapshot.retired),
        )
    }

    /// Apply a whole page or none of it. A duplicate prefix is harmless. A
    /// jump in either cursor or subject revision fences admissions until repair.
    pub fn apply(&mut self, page: Page) -> Result<(), ApiError> {
        if page.network != self.network {
            return Err(gap());
        }
        if page.head < self.cursor() || (page.head == self.cursor() && !page.changes.is_empty()) {
            return Ok(());
        }
        let mut updates = BTreeMap::new();
        let mut cursor = self.cursor();
        for change in page.changes {
            if change.cursor <= self.cursor() {
                continue;
            }
            let subject = change.subject;
            let previous = updates
                .get(&subject)
                .or_else(|| self.policies.get(&subject))
                .map_or(0, |p| p.revision);
            if cursor.checked_add(1) != Some(change.cursor)
                || change.cursor > page.head
                || previous.checked_add(1) != Some(change.projection.revision)
                || change.projection.ban_partner == Some(subject)
                || change
                    .projection
                    .restrictions
                    .iter()
                    .any(|r| r.subject != subject)
            {
                return self.record_gap(page.head);
            }
            cursor = change.cursor;
            updates.insert(subject, change.projection);
        }
        if cursor == self.cursor() && cursor < page.head {
            return self.record_gap(page.head);
        }
        self.commit(updates, cursor, page.head, Some(page.as_of), None)
    }

    fn record_gap(&mut self, head: u64) -> Result<(), ApiError> {
        self.connected = false;
        self.commit(BTreeMap::new(), self.cursor(), head, None, None)?;
        Err(gap())
    }

    /// Bootstrap, repair a gap via replay or snapshot, or refresh an idle
    /// cache. On error the last committed policies remain available offline.
    pub fn reconcile(&mut self, feed: &Feed) -> Result<(), ApiError> {
        self.disconnect();
        if self.progress.verified_at.is_none() {
            return self.install(feed.snapshot()?);
        }
        loop {
            let page = match feed.deltas(self.cursor()) {
                Ok(page) => page,
                Err(e) if e.code == ErrorCode::Conflict => return self.install(feed.snapshot()?),
                Err(e) => return Err(e),
            };
            if page.head < self.progress.required {
                return self.install(feed.snapshot()?);
            }
            match self.apply(page) {
                Ok(()) => {}
                Err(e) if e.code == ErrorCode::Conflict => return self.install(feed.snapshot()?),
                Err(e) => return Err(e),
            }
            if self.connected {
                return Ok(());
            }
        }
    }

    fn commit(
        &mut self,
        updates: BTreeMap<PlayerRef, Projection>,
        cursor: u64,
        head: u64,
        as_of: Option<Timestamp>,
        replacement: Option<u64>,
    ) -> Result<(), ApiError> {
        let network = self.network;
        // Even a failed local write leaves evidence that a newer policy
        // exists. Fence admissions in memory until a durable retry succeeds.
        self.connected = false;
        self.progress.required = self.progress.required.max(head);
        let mut next = self.progress;
        next.cursor = cursor;
        let mut obsolete = if let Some(retired) = replacement {
            next.subjects = 0;
            next.retired = retired;
            self.consumed.clone()
        } else {
            notices(
                updates
                    .keys()
                    .filter_map(|subject| self.policies.get(subject)),
            )
        };
        for id in notices(updates.values()) {
            obsolete.remove(&id);
        }
        let caught_up = cursor == next.required && as_of.is_some();
        if caught_up {
            next.verified_at = next.verified_at.max(as_of);
        }
        let version = self.store.write(|tx| {
            if replacement.is_some() {
                for subject in self.policies.keys().filter(|s| !updates.contains_key(s)) {
                    tx.delete(POLICY, &(network, *subject), None)?;
                }
                for index in updates.len() as u64..self.progress.subjects {
                    tx.delete(SUBJECT, &(network, index), None)?;
                }
            }
            for &id in &obsolete {
                tx.delete(DELIVERED, &(network, id), None)?;
            }
            for (&subject, projection) in &updates {
                if replacement.is_some() || !self.policies.contains_key(&subject) {
                    let expected = replacement.is_none().then_some(0);
                    tx.put(SUBJECT, &(network, next.subjects), &subject, expected)?;
                    next.subjects = next.subjects.checked_add(1).ok_or_else(gap)?;
                }
                tx.put(POLICY, &(network, subject), projection, None)?;
            }
            tx.put(PROGRESS, &network, &next, Some(self.version))
        })?;
        self.progress = next;
        self.version = version;
        self.connected = caught_up;
        for id in obsolete {
            self.consumed.remove(&id);
        }
        if replacement.is_some() {
            self.policies.clear();
            self.ranges.clear();
            self.ban_sources.clear();
        }
        self.update_index(updates);
        Ok(())
    }

    fn update_index(&mut self, policies: BTreeMap<PlayerRef, Projection>) {
        for (subject, projection) in policies {
            if let Some(old) = self.policies.remove(&subject) {
                if let Some(peer) = old.ban_partner
                    && let Some(sources) = self.ban_sources.get_mut(&peer)
                {
                    sources.remove(&subject);
                    if sources.is_empty() {
                        self.ban_sources.remove(&peer);
                    }
                }
                for range in old.restrictions.iter().filter_map(|r| r.address.as_ref()) {
                    if let Some(subjects) = self.ranges.get_mut(range) {
                        subjects.remove(&subject);
                        if subjects.is_empty() {
                            self.ranges.remove(range);
                        }
                    }
                }
            }
            for range in projection
                .restrictions
                .iter()
                .filter_map(|r| r.address.as_ref())
            {
                self.ranges.entry(*range).or_default().insert(subject);
            }
            if let Some(peer) = projection.ban_partner {
                let bans = crate::feed::pairs::shared_bans(&projection.restrictions, peer);
                self.ban_sources
                    .entry(peer)
                    .or_default()
                    .insert(subject, bans);
            }
            self.policies.insert(subject, projection);
        }
    }

    fn evaluate(&self, context: &CheckContext, now: Timestamp) -> PolicyDecision {
        let mut subjects = BTreeSet::from([context.subject]);
        if !self.ranges.is_empty() {
            if policy::verified_addresses(context) {
                for range in &context.addresses {
                    if let Some(matches) = self.ranges.get(range) {
                        subjects.extend(matches);
                    }
                }
            } else {
                // Incomplete identity must not bypass a possible address ban.
                subjects.extend(self.ranges.values().flatten());
            }
        }
        let linked = self.ban_sources.get(&context.subject);
        let terms = subjects
            .iter()
            .filter_map(|p| self.policies.get(p))
            .flat_map(|p| &p.restrictions)
            .filter(|r| !self.consumed.contains(&r.id))
            // The same ban can also match by address. Present it only once.
            .filter(|r| {
                !(r.kind == SanctionKind::Ban
                    && linked.is_some_and(|sources| sources.contains_key(&r.subject)))
            });
        let shared = linked
            .into_iter()
            .flat_map(|sources| sources.values().flatten());
        policy::evaluate(terms.chain(shared), context, now)
    }

    /// The mutes issued against this player that apply where they are now. A
    /// mute that reaches them only through a shared address belongs to
    /// somebody else, so its reason stays out.
    pub fn mutes(&self, context: &CheckContext, now: Timestamp) -> Vec<Mute> {
        let Some(own) = self.policies.get(&context.subject) else {
            return vec![];
        };
        let mut live = context.clone();
        live.check = Check::Live;
        let terms = own
            .restrictions
            .iter()
            .filter(|term| matches!(term.kind, SanctionKind::Mute { .. }));
        policy::evaluate(terms, &live, now)
            .effects
            .into_iter()
            .filter_map(|effect| {
                let SanctionKind::Mute { channels } = effect.kind else {
                    return None;
                };
                let term = own.restrictions.iter().find(|term| term.id == effect.id)?;
                Some(Mute {
                    id: effect.id,
                    channels,
                    message: effect.message,
                    until: term.expires_at,
                })
            })
            .collect()
    }

    /// Perform the final local check. Only live checks consume matching kick
    /// and warning effects, with durable deduplication across restart and replay.
    /// The host must disconnect only the epoch in the returned kick effect.
    pub fn check(
        &mut self,
        context: &CheckContext,
        now: Timestamp,
    ) -> Result<EdgeDecision, ApiError> {
        let status = self.status(now);
        let unverified =
            context.check.is_admission() && matches!(status, Status::CatchingUp | Status::Stale);
        let mut policy = self.evaluate(context, now);
        if matches!(context.check, Check::Live) {
            let ids: Vec<_> = policy
                .effects
                .iter()
                .filter(|effect| {
                    matches!(effect.kind, SanctionKind::Kick { .. } | SanctionKind::Warn)
                })
                .map(|effect| effect.id)
                .collect();
            if !ids.is_empty() {
                let duplicates = self.store.write(|tx| {
                    let mut duplicates = Vec::new();
                    for &id in &ids {
                        let key = (self.network, id);
                        if tx.get(DELIVERED, &key)?.is_some() {
                            duplicates.push(id);
                        } else {
                            tx.put(DELIVERED, &key, &(), Some(0))?;
                        }
                    }
                    Ok(duplicates)
                })?;
                if !duplicates.is_empty() {
                    self.consumed.extend(duplicates);
                    policy = self.evaluate(context, now);
                }
                self.consumed.extend(ids);
            }
        }
        policy.allowed &= !unverified;
        Ok(EdgeDecision {
            policy,
            status,
            unverified,
        })
    }
}

fn notices<'a>(policies: impl Iterator<Item = &'a Projection>) -> BTreeSet<SanctionId> {
    policies
        .flat_map(|projection| &projection.restrictions)
        .filter(|r| matches!(r.kind, SanctionKind::Warn | SanctionKind::Kick { .. }))
        .map(|r| r.id)
        .collect()
}

fn validate_snapshot(
    policies: &BTreeMap<PlayerRef, Projection>,
    head: u64,
    retired: u64,
) -> Result<(), ApiError> {
    let mut total = retired;
    for (subject, projection) in policies {
        if projection.revision == 0
            || projection.ban_partner == Some(*subject)
            || projection
                .restrictions
                .iter()
                .any(|r| r.subject != *subject)
        {
            return Err(gap());
        }
        total = total.checked_add(projection.revision).ok_or_else(gap)?;
    }
    // Every cursor represents a live revision, a retired revision or a reset.
    if total != head {
        return Err(gap());
    }
    Ok(())
}
