//! Trusted, network-local enforcement reads. The durable journal defines order.
//! The outbox wakes waiters without putting sanction terms into general events.
//! A host crossing a process boundary must authenticate the edge and bind its
//! network before granting access to snapshots, replay or live delivery.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{EventStream, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, NetworkId, Timestamp, moderation::Restriction, players::PlayerRef,
};
use serde::{Deserialize, Serialize};

pub mod pairs;
pub(crate) mod privacy;

const TOPIC: &str = "moderation.policy.changed";
const HEAD: Table<NetworkId, u64> = Table::new("moderation.head", 1);
const SUBJECT_COUNT: Table<NetworkId, u64> = Table::new("moderation.subject_count", 1);
const SUBJECTS: Table<(NetworkId, u64), PlayerRef> = Table::new("moderation.subjects", 1);
const CURRENT: Table<(NetworkId, PlayerRef), Projection> = Table::new("moderation.current", 1);
const RANGE_SUBJECTS: Table<NetworkId, BTreeSet<PlayerRef>> =
    Table::new("moderation.range_subjects", 1);
const JOURNAL: Table<(NetworkId, u64), Change> = Table::new("moderation.changes", 1);
const PAGE_SIZE: u64 = 128;

/// A complete replacement for one player's unrevoked terms. An empty set
/// still carries its revision to fence late deliveries after revocation.
#[derive(Clone, Serialize, Deserialize)]
pub struct Projection {
    /// Also enforce this subject's bans on this consenting account. Other
    /// restrictions, including one-shot actions, remain strictly personal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ban_partner: Option<PlayerRef>,
    /// Revision of the player's decision history.
    pub revision: u64,
    /// Includes timed terms. The edge applies start and expiry locally.
    pub restrictions: Vec<Restriction>,
}

/// One committed change in a network's journal.
#[derive(Clone, Serialize, Deserialize)]
pub struct Change {
    /// First change is one, with no gaps even across subjects.
    pub cursor: u64,
    /// Player whose projection changed.
    pub subject: PlayerRef,
    /// Full replacement, including restrictions unaffected by the decision.
    pub projection: Projection,
}

/// A bounded page read atomically with the authority's high water mark.
#[derive(Clone, Serialize, Deserialize)]
pub struct Page {
    /// Network this cursor belongs to.
    pub network: NetworkId,
    /// Last change visible at the authority, possibly beyond this page.
    pub head: u64,
    /// Conservative freshness boundary, sampled before opening the read.
    pub as_of: Timestamp,
    /// Consecutive changes, empty for an up-to-date heartbeat.
    pub changes: Vec<Change>,
}

/// Complete materialized state at one network cursor.
#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    /// Network that owns the policy.
    pub network: NetworkId,
    /// Resume strictly after this cursor.
    pub head: u64,
    /// Revisions and reset cursors retired by privacy compaction. No subject
    /// identifiers are needed to verify the remaining projection counts.
    #[serde(default)]
    pub retired: u64,
    /// Start of the authority read.
    pub as_of: Timestamp,
    /// Includes the last revision even for players without active restrictions.
    pub policies: BTreeMap<PlayerRef, Projection>,
}

pub(crate) fn gap() -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Enforcement feed requires reconciliation",
    )
}

fn subject_count(tx: &impl ReadTransaction, network: NetworkId) -> Result<u64, ApiError> {
    Ok(tx.get(SUBJECT_COUNT, &network)?.map_or(0, |row| row.value))
}

fn indexed(
    tx: &impl ReadTransaction,
    network: NetworkId,
    index: u64,
) -> Result<(PlayerRef, Projection), ApiError> {
    let subject = tx.get(SUBJECTS, &(network, index))?.ok_or_else(gap)?.value;
    Ok((
        subject,
        tx.get(CURRENT, &(network, subject))?.ok_or_else(gap)?.value,
    ))
}

pub(crate) fn for_subject(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
) -> Result<Vec<Restriction>, ApiError> {
    Ok(tx
        .get(CURRENT, &(network, subject))?
        .map(|row| row.value.restrictions)
        .unwrap_or_default())
}

pub(crate) fn revision(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
) -> Result<u64, ApiError> {
    Ok(tx
        .get(CURRENT, &(network, subject))?
        .map_or(0, |row| row.value.revision))
}

// A staff preview needs this player and any secondary address selectors.
// Avoid decoding every other player's projection for an ordinary lookup.
pub(crate) fn restrictions(
    tx: &impl ReadTransaction,
    network: NetworkId,
    subject: PlayerRef,
) -> Result<Vec<Restriction>, ApiError> {
    let mut result = for_subject(tx, network, subject)?;
    let partner = pairs::partner(tx, network, subject)?;
    if let Some(other) = partner {
        result.extend(pairs::shared_bans(
            &for_subject(tx, network, other)?,
            subject,
        ));
    }
    if let Some(ranges) = tx.get(RANGE_SUBJECTS, &network)? {
        for other in ranges.value {
            if other != subject {
                let entry = tx.get(CURRENT, &(network, other))?.ok_or_else(gap)?;
                result.extend(entry.value.restrictions.into_iter().filter(|r| {
                    r.address.is_some()
                        && !(partner == Some(other)
                            && r.kind == atoll_types::moderation::SanctionKind::Ban)
                }));
            }
        }
    }
    Ok(result)
}

fn head(tx: &impl ReadTransaction, network: NetworkId) -> Result<u64, ApiError> {
    Ok(tx.get(HEAD, &network)?.map_or(0, |row| row.value))
}

pub(crate) fn publish(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    subject: PlayerRef,
    revision: u64,
    restrictions: Vec<Restriction>,
) -> Result<(), ApiError> {
    let key = (network, subject);
    let old = tx.get(CURRENT, &key)?;
    let previous = old.as_ref().map_or(0, |row| row.value.revision);
    if previous.checked_add(1) != Some(revision)
        || restrictions.iter().any(|r| r.subject != subject)
    {
        return Err(gap());
    }
    let has_range = |terms: &[Restriction]| terms.iter().any(|r| r.address.is_some());
    let indexed = old.is_some_and(|row| has_range(&row.value.restrictions));
    if indexed != has_range(&restrictions) {
        let mut subjects = tx
            .get(RANGE_SUBJECTS, &network)?
            .map(|row| row.value)
            .unwrap_or_default();
        if indexed {
            subjects.remove(&subject);
        } else {
            subjects.insert(subject);
        }
        tx.put(RANGE_SUBJECTS, &network, &subjects, None)?;
    }
    if previous == 0 {
        let index = subject_count(tx, network)?;
        tx.put(SUBJECTS, &(network, index), &subject, Some(0))?;
        tx.put(
            SUBJECT_COUNT,
            &network,
            &index.checked_add(1).ok_or_else(gap)?,
            None,
        )?;
    }
    let ban_partner = if restrictions
        .iter()
        .any(|r| r.kind == atoll_types::moderation::SanctionKind::Ban)
    {
        pairs::partner(tx, network, subject)?
    } else {
        None
    };
    let projection = Projection {
        ban_partner,
        revision,
        restrictions,
    };
    let cursor = head(tx, network)?.checked_add(1).ok_or_else(gap)?;
    tx.put(CURRENT, &key, &projection, None)?;
    tx.put(
        JOURNAL,
        &(network, cursor),
        &Change {
            cursor,
            subject,
            projection,
        },
        Some(0),
    )?;
    tx.put(HEAD, &network, &cursor, None)?;
    tx.append(TOPIC, (network, cursor))?;
    Ok(())
}

/// In-process authority for one authenticated network. Synchronous reads
/// belong on a blocking worker when called from an asynchronous host.
#[derive(Clone)]
pub struct Feed {
    store: Store,
    network: NetworkId,
}

impl Feed {
    /// Use the same store as the sanction operations.
    pub fn new(store: Store, network: NetworkId) -> Self {
        Self { store, network }
    }

    /// Take one consistent cut, including decisions committed during bootstrap
    /// either here or in the subsequent stream, never between the two.
    pub fn snapshot(&self) -> Result<Snapshot, ApiError> {
        let network = self.network;
        let as_of = Timestamp::now();
        Ok(self.store.read(|tx| {
            let mut policies = BTreeMap::new();
            for index in 0..subject_count(tx, network)? {
                let (subject, projection) = indexed(tx, network, index)?;
                policies.insert(subject, projection);
            }
            Ok(Snapshot {
                network,
                head: head(tx, network)?,
                retired: privacy::compaction(tx, network)?.retired,
                as_of,
                policies,
            })
        })?)
    }

    /// Fetch at most 128 changes strictly after a persisted cursor. Poll this
    /// on idle connections before the edge's freshness deadline. A cursor
    /// predating privacy compaction returns [ErrorCode::Conflict]. Install a
    /// fresh [Self::snapshot] before resuming delivery.
    pub fn deltas(&self, after: u64) -> Result<Page, ApiError> {
        Ok(self.read_page(after)?.0)
    }

    fn read_page(&self, after: u64) -> Result<(Page, u64), ApiError> {
        let network = self.network;
        let as_of = Timestamp::now();
        Ok(self.store.read(|tx| {
            let head = head(tx, network)?;
            if after > head {
                return Err(gap().into());
            }
            let mut changes = Vec::new();
            for offset in 1..=(head - after).min(PAGE_SIZE) {
                let cursor = after + offset;
                let entry = tx.get(JOURNAL, &(network, cursor))?.ok_or_else(gap)?;
                if entry.value.cursor != cursor {
                    return Err(gap().into());
                }
                changes.push(entry.value);
            }
            Ok((
                Page {
                    network,
                    head,
                    as_of,
                    changes,
                },
                tx.outbox_tail()?,
            ))
        })?)
    }

    /// Resume from the last durably applied cursor. On a failed delivery
    /// create a new subscription at that cursor to retry the page.
    pub fn subscribe(&self, after: u64) -> Subscription {
        Subscription {
            feed: self.clone(),
            after,
        }
    }
}

/// A resumable, bounded stream with no per-consumer queue of policy bodies.
pub struct Subscription {
    feed: Feed,
    after: u64,
}

impl Subscription {
    /// Wait for a nonempty page. Cancelling the wait does not skip changes.
    /// On [ErrorCode::Conflict], reconcile and subscribe at the new cursor.
    /// The outbox tail and page share a snapshot, closing the read/listen race.
    pub async fn recv(&mut self) -> Result<Page, ApiError> {
        loop {
            let feed = self.feed.clone();
            let after = self.after;
            let (page, tail) = tokio::task::spawn_blocking(move || feed.read_page(after))
                .await
                .map_err(atoll_store::Error::from)??;
            if let Some(last) = page.changes.last() {
                self.after = last.cursor;
                return Ok(page);
            }
            let mut events = self.feed.store.subscribe_from(tail);
            loop {
                let event = events.recv().await?.ok_or_else(|| {
                    ApiError::new(ErrorCode::Unavailable, "Enforcement authority offline")
                })?;
                if event.topic == TOPIC {
                    let (network, _): (NetworkId, u64) =
                        serde_json::from_value(event.payload).map_err(atoll_store::Error::from)?;
                    if network == self.feed.network {
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        time::{Duration, Instant},
    };

    use atoll_types::{
        moderation::{
            AddressRange, Check, CheckContext, Explanation, SanctionId, SanctionKind, SanctionScope,
        },
        players::SessionEpoch,
    };
    use tokio::{task::JoinSet, time::timeout};

    use super::*;
    use crate::edge::{EdgeCache, Status};

    type TestResult = Result<(), Box<dyn Error>>;
    const WINDOW: Duration = Duration::from_secs(30);

    fn term(subject: PlayerRef, kind: SanctionKind) -> Restriction {
        Restriction {
            id: SanctionId::generate(),
            subject,
            kind,
            address: None,
            address_exemptions: Default::default(),
            scope: SanctionScope::Network,
            explanation: Explanation::plain("Test policy"),
            starts_at: Timestamp::now(),
            expires_at: None,
        }
    }

    fn issue(store: &Store, network: NetworkId, term: Restriction) -> atoll_store::Result<()> {
        store.write(|tx| {
            publish(tx, network, term.subject, 1, vec![term])?;
            Ok(())
        })
    }

    #[test]
    fn linked_bans_survive_replay_but_do_not_share_warnings_or_outlive_revocation() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let feed = Feed::new(store.clone(), network);
        let local = Store::open(dir.path().join("edge"))?;
        let mut edge = EdgeCache::open(local.clone(), network, WINDOW)?;
        let first = PlayerRef::generate();
        let second = PlayerRef::generate();
        let now = Timestamp::now();
        store.write(|tx| {
            pairs::link(tx, network, first, second, now)?;
            assert_eq!(pairs::partner(tx, network, second)?, Some(first));
            assert_eq!(pairs::partner(tx, NetworkId::generate(), first)?, None);
            Ok(())
        })?;
        let live = CheckContext::new(second, Check::Live);
        let warn = term(first, SanctionKind::Warn);
        issue(&store, network, warn.clone())?;
        edge.install(feed.snapshot()?)?;
        assert!(
            edge.check(&live, Timestamp::now())?
                .policy
                .effects
                .is_empty()
        );
        let mut ban = term(first, SanctionKind::Ban);
        ban.starts_at = now.checked_add(WINDOW).unwrap();
        let start = ban.starts_at;
        store.write(|tx| {
            publish(tx, network, first, 2, vec![warn, ban])?;
            assert!(!pairs::unlink(tx, network, second, now)?);
            assert!(privacy::has_restriction(tx, network, second, now)?);
            Ok(())
        })?;
        edge.apply(feed.deltas(edge.cursor())?)?;
        assert!(edge.check(&live, now)?.policy.allowed);
        let denied = edge.check(&live, start)?.policy;
        assert!(!denied.allowed);
        assert_eq!(denied.effects.len(), 1);
        assert_eq!(denied.effects[0].message, "A linked account is banned.");
        drop(edge);
        let mut edge = EdgeCache::open(local, network, WINDOW)?;
        assert!(!edge.check(&live, start)?.policy.allowed);
        let mut changed = feed.snapshot()?;
        changed.policies.get_mut(&first).unwrap().ban_partner = None;
        assert!(edge.install(changed).is_err());
        edge.install(feed.snapshot()?)?;
        assert!(!edge.check(&live, start)?.policy.allowed);
        store.write(|tx| {
            publish(tx, network, first, 3, vec![])?;
            assert!(pairs::unlink(tx, network, first, start)?);
            assert_eq!(pairs::partner(tx, network, second)?, None);
            Ok(())
        })?;
        edge.apply(feed.deltas(edge.cursor())?)?;
        assert!(edge.check(&live, start)?.policy.allowed);
        Ok(())
    }

    #[test]
    fn erasing_a_link_does_not_lift_a_scheduled_ban_or_keep_it_past_expiry() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let first = PlayerRef::generate();
        let second = PlayerRef::generate();
        let mut ban = term(second, SanctionKind::Ban);
        let now = Timestamp::now();
        let start = now.checked_add(WINDOW).unwrap();
        let end = start.checked_add(WINDOW).unwrap();
        ban.starts_at = start;
        ban.expires_at = Some(end);
        store.write(|tx| {
            pairs::link(tx, network, first, second, now)?;
            publish(tx, network, second, 1, vec![ban])?;
            assert!(!pairs::erase(tx, network, first, now)?);
            pairs::retain(tx, start)?;
            assert_eq!(pairs::partner(tx, network, first)?, Some(second));
            let terms = restrictions(tx, network, first)?;
            let live = CheckContext::new(first, Check::Live);
            assert!(!crate::policy::evaluate(&terms, &live, start).allowed);
            assert!(crate::policy::evaluate(&terms, &live, end).allowed);
            pairs::retain(tx, end)?;
            assert_eq!(pairs::partner(tx, network, second)?, None);
            assert!(!privacy::has_restriction(tx, network, first, end)?);
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn erasure_replaces_durable_edges_without_replaying_forgotten_subjects() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let local = Store::open(dir.path().join("edge"))?;
        let mut edge = EdgeCache::open(local.clone(), network, WINDOW)?;
        let erased = PlayerRef::generate();
        let other = PlayerRef::generate();
        let notice = term(erased, SanctionKind::Warn);
        let notice_id = notice.id;
        let mut ban = term(other, SanctionKind::Ban);
        ban.address = Some(AddressRange {
            ipv6: false,
            prefix: 24,
            token: [24; 32],
        });
        ban.address_exemptions.insert(erased);
        issue(&store, network, notice)?;
        issue(&store, network, ban)?;
        let old = feed.snapshot()?;
        let stale_page = feed.deltas(0)?;
        edge.install(old.clone())?;
        let live = CheckContext::new(erased, Check::Live);
        assert_eq!(edge.check(&live, Timestamp::now())?.policy.effects.len(), 1);
        let claim = (network, notice_id);
        assert!(
            local
                .read(|tx| tx.get(crate::edge::DELIVERED, &claim))?
                .is_some()
        );

        let purge = |tx: &mut atoll_store::WriteTx| {
            privacy::purge(tx, network, &[notice_id].into(), &[erased].into())
        };
        let aborted = store.write(|tx| {
            purge(tx)?;
            Err::<(), _>(gap().into())
        });
        assert!(aborted.is_err());
        assert_eq!(feed.snapshot()?.head, old.head);
        assert_eq!(feed.deltas(0)?.changes.len(), 2);
        store.write(|tx| Ok(purge(tx)?))?;
        let reset = feed.snapshot()?;
        assert_eq!(reset.policies.len(), 1);
        assert_eq!(reset.policies[&other].revision, 2);
        assert!(
            reset.policies[&other].restrictions[0]
                .address_exemptions
                .is_empty()
        );
        assert!(feed.deltas(0).is_err());
        assert!(feed.deltas(old.head).is_err());
        assert!(store.read(|tx| tx.scan(JOURNAL))?.is_empty());
        store.write(|tx| Ok(purge(tx)?))?;
        assert_eq!(feed.snapshot()?.head, reset.head);

        // Reset metadata cannot authorize dropping a still-live ban.
        let mut incomplete = reset.clone();
        incomplete.policies.remove(&other);
        assert!(edge.install(incomplete).is_err());
        edge.reconcile(&feed)?;
        assert_eq!(edge.cursor(), reset.head);
        assert!(edge.install(old).is_err());
        edge.apply(stale_page.clone())?;
        let login = CheckContext::new(other, Check::Login);
        assert!(!edge.check(&login, Timestamp::now())?.policy.allowed);
        drop(edge);
        local.read(|tx| {
            assert!(tx.get(crate::edge::DELIVERED, &claim)?.is_none());
            assert!(tx.get(crate::edge::POLICY, &(network, erased))?.is_none());
            assert_eq!(tx.scan(crate::edge::SUBJECT)?.len(), 1);
            assert_eq!(
                tx.get(crate::edge::SUBJECT, &(network, 0))?.unwrap().value,
                other
            );
            Ok(())
        })?;
        drop(local);
        let mut edge = EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW)?;
        edge.apply(stale_page)?;
        assert!(
            edge.check(&live, Timestamp::now())?
                .policy
                .effects
                .is_empty()
        );
        assert!(!edge.check(&login, Timestamp::now())?.policy.allowed);
        let next = PlayerRef::generate();
        issue(&store, network, term(next, SanctionKind::Ban))?;
        edge.apply(feed.deltas(reset.head)?)?;
        assert_eq!(edge.cursor(), reset.head + 1);
        assert_eq!(feed.snapshot()?.policies.len(), 2);
        Ok(())
    }

    #[test]
    fn ordinary_retention_scrubs_replay_but_keeps_live_revision_fences() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let player = PlayerRef::generate();
        let exempt = PlayerRef::generate();
        let notice = term(player, SanctionKind::Warn);
        let mut ban = term(player, SanctionKind::Ban);
        let now = Timestamp::now();
        ban.starts_at = now.checked_add(WINDOW).unwrap();
        let expiry = ban.starts_at.checked_add(WINDOW).unwrap();
        ban.expires_at = Some(expiry);
        ban.address = Some(AddressRange {
            ipv6: false,
            prefix: 16,
            token: [16; 32],
        });
        ban.address_exemptions.insert(exempt);
        let standing = |at| store.read(|tx| Ok(privacy::has_restriction(tx, network, player, at)?));
        issue(&store, network, notice.clone())?;
        assert!(!standing(now)?);
        store.write(|tx| {
            publish(tx, network, player, 2, vec![notice.clone(), ban.clone()])?;
            Ok(())
        })?;
        assert!(standing(now)?);
        assert!(!standing(expiry)?);
        let local = Store::open(dir.path().join("edge"))?;
        let mut edge = EdgeCache::open(local.clone(), network, WINDOW)?;
        edge.reconcile(&feed)?;
        let live = CheckContext::new(player, Check::Live);
        assert_eq!(edge.check(&live, now)?.policy.effects.len(), 1);
        store.write(|tx| {
            privacy::purge(tx, network, &[notice.id].into(), &[exempt, player].into())?;
            Ok(())
        })?;
        let replay = feed.deltas(0)?;
        assert_eq!(replay.changes.len(), 3);
        assert!(replay.changes[0].projection.restrictions.is_empty());
        for change in &replay.changes[1..] {
            let terms = &change.projection.restrictions;
            assert_eq!(terms.len(), 1);
            assert_eq!(terms[0].id, ban.id);
            assert!(terms[0].address_exemptions.is_empty());
        }
        edge.apply(replay)?;
        assert_eq!(edge.cursor(), 3);
        assert!(local.read(|tx| tx.scan(crate::edge::DELIVERED))?.is_empty());
        assert!(!edge.check(&live, ban.starts_at)?.policy.allowed);
        store.write(|tx| {
            privacy::purge(tx, network, &[ban.id].into(), &BTreeSet::new())?;
            Ok(())
        })?;
        edge.reconcile(&feed)?;
        assert!(edge.check(&live, ban.starts_at)?.policy.allowed);
        let last = feed.snapshot()?;
        assert_eq!(last.retired, 0);
        assert_eq!(last.policies[&player].revision, 4);
        assert!(last.policies[&player].restrictions.is_empty());
        assert!(
            store
                .read(|tx| Ok(restrictions(tx, network, exempt)?))?
                .is_empty()
        );
        Ok(())
    }

    #[tokio::test]
    async fn journal_survives_restart_and_aborted_writes_never_advance_it() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let other = PlayerRef::generate();
        let snapshot = {
            let store = Store::open(dir.path())?;
            issue(&store, network, term(player, SanctionKind::Ban))?;
            let snapshot = Feed::new(store.clone(), network).snapshot()?;
            assert_eq!(snapshot.head, 1);
            let aborted = store.write(|tx| {
                publish(tx, network, player, 2, vec![])?;
                Err::<(), _>(gap().into())
            });
            assert!(aborted.is_err());
            // Unrelated outbox events and other networks consume no local cursor.
            issue(
                &store,
                NetworkId::generate(),
                term(other, SanctionKind::Ban),
            )?;
            issue(&store, network, term(other, SanctionKind::Ban))?;
            store.write(|tx| {
                publish(tx, network, player, 2, vec![])?;
                Ok(())
            })?;
            snapshot
        };
        let feed = Feed::new(Store::open(dir.path())?, network);
        let mut subscriber = feed.subscribe(snapshot.head);
        let page = timeout(Duration::from_secs(5), subscriber.recv()).await??;
        assert_eq!(page.head, 3);
        assert_eq!(
            page.changes
                .iter()
                .map(|c| (c.cursor, c.subject, c.projection.revision))
                .collect::<Vec<_>>(),
            [(2, other, 1), (3, player, 2)]
        );
        assert!(page.changes[1].projection.restrictions.is_empty());
        assert_eq!(feed.snapshot()?.policies[&player].revision, 2);
        Ok(())
    }

    #[test]
    fn holes_fence_admission_across_restart_and_repair_by_replay_or_snapshot() -> TestResult {
        let authority = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let other = PlayerRef::generate();
        let login = CheckContext::new(player, Check::Login);
        let store = Store::open(authority.path())?;
        let feed = Feed::new(store.clone(), network);
        let open = || EdgeCache::open(Store::open(local.path())?, network, WINDOW);
        let mut cache = open()?;
        cache.reconcile(&feed)?;
        let old = feed.snapshot()?;
        issue(&store, network, term(player, SanctionKind::Ban))?;
        issue(&store, network, term(other, SanctionKind::Ban))?;
        let intact = feed.deltas(0)?;
        let mut reversed = intact.clone();
        reversed.changes.reverse();
        assert!(cache.apply(reversed).is_err());
        let mut skipped = intact.clone();
        skipped.changes.remove(0);
        assert!(cache.apply(skipped).is_err());
        let mut wrong_revision = intact.clone();
        wrong_revision.changes[1].projection.revision += 1;
        assert!(cache.apply(wrong_revision).is_err());
        assert_eq!(cache.cursor(), 0);
        assert!(cache.install(old).is_err());
        drop(cache);
        let mut cache = open()?;
        assert_eq!(cache.status(Timestamp::now()), Status::CatchingUp);
        assert!(cache.check(&login, Timestamp::now())?.unverified);
        cache.reconcile(&feed)?;
        cache.apply(intact)?;
        assert_eq!(cache.cursor(), 2);
        assert_eq!(cache.status(Timestamp::now()), Status::Synchronized);
        assert!(!cache.check(&login, Timestamp::now())?.policy.allowed);
        store.write(|tx| {
            publish(tx, network, player, 2, vec![])?;
            // Simulate unavailable journal history while the latest view survives.
            tx.delete(JOURNAL, &(network, 3), None)?;
            Ok(())
        })?;
        cache.reconcile(&feed)?;
        assert_eq!(cache.cursor(), 3);
        assert!(cache.check(&login, Timestamp::now())?.policy.allowed);
        assert!(
            !cache
                .check(&CheckContext::new(other, Check::Login), Timestamp::now())?
                .policy
                .allowed
        );
        Ok(())
    }

    #[test]
    fn incomplete_snapshot_fences_admissions_until_the_observed_head_is_repaired() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let feed = Feed::new(store.clone(), network);
        let open = || EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW);
        let first = PlayerRef::generate();
        let next = PlayerRef::generate();
        issue(&store, network, term(first, SanctionKind::Ban))?;
        let mut edge = open()?;
        edge.reconcile(&feed)?;
        issue(&store, network, term(next, SanctionKind::Ban))?;
        let mut incomplete = feed.snapshot()?;
        incomplete.policies.remove(&next);
        assert!(edge.install(incomplete).is_err());
        let login = CheckContext::new(next, Check::Login);
        assert!(edge.check(&login, Timestamp::now())?.unverified);
        drop(edge);
        let mut edge = open()?;
        assert_eq!(edge.status(Timestamp::now()), Status::CatchingUp);
        assert_eq!(edge.cursor(), 1);
        edge.reconcile(&feed)?;
        let result = edge.check(&login, Timestamp::now())?;
        assert_eq!(result.status, Status::Synchronized);
        assert!(!result.policy.allowed && !result.unverified);
        Ok(())
    }

    #[test]
    fn partial_replay_is_never_reported_as_current() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let mut edge = EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW)?;
        edge.reconcile(&feed)?;
        store.write(|tx| {
            for revision in 1..=PAGE_SIZE + 1 {
                publish(tx, network, player, revision, vec![])?;
            }
            Ok(())
        })?;
        edge.apply(feed.deltas(0)?)?;
        assert_eq!(edge.cursor(), PAGE_SIZE);
        assert_eq!(edge.status(Timestamp::now()), Status::CatchingUp);
        edge.apply(feed.deltas(edge.cursor())?)?;
        assert_eq!(edge.status(Timestamp::now()), Status::Synchronized);
        assert_eq!(edge.cursor(), PAGE_SIZE + 1);
        Ok(())
    }

    #[test]
    fn outage_honors_local_expiry_and_never_renews_a_stale_admission() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let other = PlayerRef::generate();
        let snapshot = {
            let store = Store::open(dir.path())?;
            let mut ban = term(player, SanctionKind::Ban);
            ban.expires_at = ban.starts_at.checked_add(Duration::from_secs(10));
            issue(&store, network, ban)?;
            issue(&store, network, term(other, SanctionKind::Ban))?;
            Feed::new(store, network).snapshot()?
        };
        let now = snapshot.as_of;
        let expiry = snapshot.policies[&player].restrictions[0]
            .expires_at
            .ok_or("no expiry")?;
        let deadline = now.checked_add(WINDOW).ok_or("no deadline")?;
        let login = CheckContext::new(player, Check::Login);
        let open = || EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW);
        let mut edge = open()?;
        assert!(edge.check(&login, now)?.unverified);
        edge.install(snapshot)?;
        edge.disconnect();
        assert_eq!(edge.status(now), Status::Disconnected);
        assert!(!edge.check(&login, now)?.policy.allowed);
        assert!(edge.check(&login, expiry)?.policy.allowed);
        drop(edge);
        let mut edge = open()?;
        for route in [
            Check::Login,
            Check::Reconnect,
            Check::Transfer,
            Check::Fallback,
        ] {
            let decision = edge.check(&CheckContext::new(player, route), deadline)?;
            assert_eq!(decision.status, Status::Stale);
            assert!(decision.unverified && !decision.policy.allowed);
        }
        assert!(
            edge.check(&CheckContext::new(player, Check::Live), deadline)?
                .policy
                .allowed
        );
        assert!(
            !edge
                .check(&CheckContext::new(other, Check::Live), deadline)?
                .policy
                .allowed
        );
        Ok(())
    }

    #[test]
    fn one_shot_notices_survive_replay_without_kicking_a_replacement() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let epoch = SessionEpoch::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let open = || EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW);
        let mut edge = open()?;
        edge.reconcile(&feed)?;
        let kick = term(player, SanctionKind::Kick { epoch });
        let warning = term(player, SanctionKind::Warn);
        store.write(|tx| {
            publish(tx, network, player, 1, vec![kick.clone()])?;
            publish(tx, network, player, 2, vec![kick, warning])?;
            Ok(())
        })?;
        let page = feed.deltas(0)?;
        edge.apply(page.clone())?;
        let mut live = CheckContext::new(player, Check::Live);
        live.epoch = Some(SessionEpoch::generate());
        let first = edge.check(&live, Timestamp::now())?.policy;
        assert!(first.allowed);
        assert_eq!(first.effects.len(), 1);
        assert_eq!(first.effects[0].kind, SanctionKind::Warn);
        live.epoch = Some(epoch);
        assert!(!edge.check(&live, Timestamp::now())?.policy.allowed);
        edge.apply(page)?;
        assert!(
            edge.check(&live, Timestamp::now())?
                .policy
                .effects
                .is_empty()
        );
        drop(edge);
        let mut edge = open()?;
        edge.install(feed.snapshot()?)?;
        assert!(
            edge.check(&live, Timestamp::now())?
                .policy
                .effects
                .is_empty()
        );
        live.epoch = Some(SessionEpoch::generate());
        assert!(edge.check(&live, Timestamp::now())?.policy.allowed);
        Ok(())
    }

    #[test]
    fn address_index_includes_other_subjects_and_removes_revoked_terms() -> TestResult {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let player = PlayerRef::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let mut edge = EdgeCache::open(Store::open(dir.path().join("edge"))?, network, WINDOW)?;
        let range = |prefix| AddressRange {
            ipv6: false,
            prefix,
            token: [prefix; 32],
        };
        let mut ban = term(player, SanctionKind::Ban);
        ban.address = Some(range(24));
        issue(&store, network, ban)?;
        edge.reconcile(&feed)?;
        let mut login = CheckContext::new(PlayerRef::generate(), Check::Login);
        assert!(edge.check(&login, Timestamp::now())?.policy.incomplete);
        login.addresses = (1..=32).map(range).collect();
        assert!(!edge.check(&login, Timestamp::now())?.policy.allowed);
        store.write(|tx| {
            publish(tx, network, player, 2, vec![])?;
            Ok(())
        })?;
        edge.reconcile(&feed)?;
        assert!(edge.check(&login, Timestamp::now())?.policy.allowed);
        Ok(())
    }

    /// Measures the slowest durable acknowledgement, including live policy
    /// evaluation on each edge. No transport or engine disconnect is simulated.
    #[tokio::test]
    #[ignore = "100 fan-outs to 32 independent on-disk caches"]
    async fn propagation_to_persistent_edges() -> TestResult {
        const EDGES: usize = 32;
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let store = Store::open(dir.path())?;
        let feed = Feed::new(store.clone(), network);
        let mut clients = Vec::new();
        for index in 0..EDGES {
            let local = Store::open(dir.path().join(format!("edge-{index}")))?;
            let mut cache = EdgeCache::open(local, network, WINDOW)?;
            cache.reconcile(&feed)?;
            clients.push((feed.subscribe(cache.cursor()), cache));
        }
        let mut samples = Vec::new();
        for expected in 1..=100 {
            let player = PlayerRef::generate();
            let mut workers = JoinSet::new();
            for (mut stream, mut cache) in clients.drain(..) {
                workers.spawn(async move {
                    let page = stream.recv().await?;
                    tokio::task::spawn_blocking(move || {
                        cache.apply(page)?;
                        assert_eq!(cache.cursor(), expected);
                        let live = CheckContext::new(player, Check::Live);
                        let result = cache.check(&live, Timestamp::now())?;
                        assert!(!result.policy.allowed && !result.unverified);
                        assert_eq!(result.status, Status::Synchronized);
                        Ok::<_, ApiError>((stream, cache))
                    })
                    .await
                    .map_err(atoll_store::Error::from)?
                });
            }
            tokio::task::yield_now().await;
            let ban = term(player, SanctionKind::Ban);
            // Include the authority commit itself in the measured interval.
            let started = Instant::now();
            issue(&store, network, ban)?;
            timeout(Duration::from_secs(5), async {
                while let Some(reply) = workers.join_next().await {
                    clients.push(reply??);
                }
                Ok::<_, Box<dyn Error>>(())
            })
            .await??;
            assert_eq!(clients.len(), EDGES);
            samples.push(started.elapsed());
        }
        samples.sort_unstable();
        eprintln!(
            "{EDGES} edges, 100 commits, last acknowledgement p50 {:?}, p99 {:?}, max {:?}",
            samples[49], samples[98], samples[99]
        );
        assert!(samples[98] < Duration::from_secs(1));
        Ok(())
    }
}
