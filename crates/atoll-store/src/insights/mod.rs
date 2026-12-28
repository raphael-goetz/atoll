//! Transactional projections from confirmed source writes.
//! No dashboard query visits the event log or a player or ticket table.

mod players;
mod retention;

use std::{collections::BTreeMap, time::Duration};

use atoll_types::{
    CaseId, GroupId, NetworkId, PlayerId, Timestamp,
    insights::{
        Activity, Coverage, DailyPlayers, Oversight, OversightReport, PlayerPoint, Range, Timing,
    },
};
use serde::{Deserialize, Serialize};

use crate::{BlobId, Error, ReadTransaction, Result, Table, WriteTransaction};
use players::{Flow, Population};
use retention::{Entry, schedule};

pub use retention::{TABLES, cleanup_batch, cleanup_pending, expired, restrict_history, retain};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
type Scope = (NetworkId, Option<GroupId>);
type Period = (Scope, i64, i64);
const BUCKETS: Table<Period, Bucket> = Table::new("insights.buckets", 1);
const SEEN: Table<BlobId, Receipt> = Table::new("insights.receipts", 1);
const LIVE: Table<Scope, Population> = Table::new("insights.live", 1);
const START: Table<NetworkId, Timestamp> = Table::new("insights.start", 1);

// The open index is separate from all numeric buckets. It contains only
// references to cases that still require a decision, ordered oldest first.
type OpenKey = (NetworkId, (String, CaseId));
const OPEN: Table<OpenKey, Timestamp> = Table::new("insights.open", 1);
const COUNTS: Table<NetworkId, u64> = Table::new("insights.unresolved", 1);
const CASES: Table<BlobId, CaseState> = Table::new("insights.case_revisions", 1);

#[derive(Serialize, Deserialize)]
struct Receipt {
    until: i64,
    // Both ends must affect the same population even if the instance has
    // retired and its placement can no longer be resolved.
    group: Option<GroupId>,
}

#[derive(Serialize, Deserialize)]
struct CaseState {
    revision: u64,
    closed: Option<i64>,
}

/// Record the beginning of collection once, at network creation or startup.
pub fn start(tx: &mut impl WriteTransaction, network: NetworkId, now: Timestamp) -> Result<()> {
    if counted_since(tx, network)?.is_none() {
        tx.put(START, &network, &now, Some(0))?;
    }
    Ok(())
}

/// When this installation began collecting Insights for the network.
pub fn counted_since(tx: &impl ReadTransaction, network: NetworkId) -> Result<Option<Timestamp>> {
    Ok(tx.get(START, &network)?.map(|row| row.value))
}

/// Update the open count and drill-down index from an authoritative
/// snapshot. A late revision cannot undo a more recent decision.
pub fn case(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: CaseId,
    revision: u64,
    opened: Timestamp,
    unresolved: bool,
    at: Timestamp,
) -> Result<()> {
    let identity = BlobId::digest(&serde_json::to_vec(&(network, id))?);
    let prior = tx.get(CASES, &identity)?.map(|r| r.value);
    if prior.as_ref().is_some_and(|p| p.revision >= revision) {
        return Ok(());
    }
    let previously_closed = prior.as_ref().and_then(|state| state.closed);
    let was_open = prior.is_some_and(|p| p.closed.is_none());
    let expired = at.into_jiff().as_second() < retention::floor(tx)?;
    if expired && (unresolved || !was_open) {
        return Ok(());
    }
    if was_open != unresolved {
        let key = open_key(network, id, opened);
        let count = tx.get(COUNTS, &network)?.map_or(0, |row| row.value);
        let count = if unresolved {
            tx.put(OPEN, &key, &opened, Some(0))?;
            count.checked_add(1)
        } else {
            tx.delete(OPEN, &key, None)?;
            count.checked_sub(1)
        }
        .ok_or(Error::Corrupt("invalid unresolved case count"))?;
        tx.put(COUNTS, &network, &count, None)?;
    }
    if expired {
        tx.delete(CASES, &identity, None)?;
        return Ok(());
    }
    let closed = (!unresolved).then_some(at.into_jiff().as_second());
    schedule(tx, Entry::Case(identity), previously_closed, closed)?;
    tx.put(CASES, &identity, &CaseState { revision, closed }, None)?;
    Ok(())
}

fn open_key(network: NetworkId, id: CaseId, opened: Timestamp) -> OpenKey {
    // RFC3339 with variable precision does not sort within one second.
    let nanos = opened.into_jiff().as_nanosecond();
    let ordered = (nanos ^ i128::MIN) as u128;
    (network, (format!("{ordered:032x}"), id))
}

/// Drop everything kept about a case when the authoritative one is deleted.
/// It is resolved, except when an erasure is repeated in an older copy of the
/// store. An appeal can later open a new timeline under the same case ID.
pub fn forget_case(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: CaseId,
    opened: Timestamp,
) -> Result<()> {
    if tx.delete(OPEN, &open_key(network, id, opened), None)? {
        let count = tx
            .get(COUNTS, &network)?
            .and_then(|row| row.value.checked_sub(1))
            .ok_or(Error::Corrupt("invalid unresolved case count"))?;
        tx.put(COUNTS, &network, &count, None)?;
    }
    let identity = BlobId::digest(&serde_json::to_vec(&(network, id))?);
    if let Some(state) = tx.get(CASES, &identity)? {
        schedule(tx, Entry::Case(identity), state.value.closed, None)?;
        tx.delete(CASES, &identity, None)?;
    }
    Ok(())
}

/// All unresolved case IDs, oldest first. Only fetch these after checking case access.
pub fn open_cases(tx: &impl ReadTransaction, network: NetworkId) -> Result<Vec<CaseId>> {
    let mut ids = Vec::new();
    tx.visit_group(OPEN, &network, |(_, id), _| {
        ids.push(id);
        Ok(())
    })?;
    Ok(ids)
}

/// A source transition. Player identity is consumed only by the day sketch.
#[derive(Clone, Copy)]
pub enum Fact {
    /// A session generation started.
    Enter {
        /// Used in memory to update distinct counts.
        player: PlayerId,
        /// Backend group, absent in limbo.
        group: Option<GroupId>,
    },
    /// A generation ended, including at a transfer.
    Leave {
        /// Used only in memory to count sessions crossing midnight.
        player: PlayerId,
        /// Original start of this generation.
        started_at: Timestamp,
        /// Group the generation entered.
        group: Option<GroupId>,
    },
    /// A ticket left the queue.
    Queue {
        /// Target group, if any.
        group: Option<GroupId>,
        /// Whole seconds waiting.
        seconds: u64,
        /// Left before admission.
        abandoned: bool,
    },
    /// Whole seconds to first reply.
    FirstReply(u64),
    /// Whole seconds to the end of one support cycle.
    Resolution(u64),
    /// A further report joined the case.
    RepeatReport,
    /// Appeal upheld the sanction.
    Upheld,
    /// Appeal reduced the sanction.
    Reduced,
    /// Appeal lifted the sanction.
    Lifted,
    /// A sanction was revoked or reduced.
    Reversal,
    /// A filter result was overridden.
    FilterOverride,
    /// A delivery failed permanently.
    DeliveryFailure,
    /// An authorized economy adjustment committed.
    EconomyAdjustment,
}

impl Fact {
    // Stable namespaces. A transfer has an exit and an entry, and an appeal
    // can produce both an outcome and a reversal.
    fn kind(self) -> &'static str {
        match self {
            Self::Enter { .. } => "enter",
            Self::Leave { .. } => "leave",
            Self::Queue { .. } => "queue",
            Self::FirstReply(_) => "reply",
            Self::Resolution(_) => "resolution",
            Self::RepeatReport => "report",
            Self::Upheld | Self::Reduced | Self::Lifted => "appeal",
            Self::Reversal => "reversal",
            Self::FilterOverride => "filter",
            Self::DeliveryFailure => "delivery",
            Self::EconomyAdjustment => "economy",
        }
    }

    fn group(self) -> Option<GroupId> {
        match self {
            Self::Enter { group, .. } | Self::Leave { group, .. } | Self::Queue { group, .. } => {
                group
            }
            _ => None,
        }
    }
}

const BOUNDS: [u64; 26] = [
    0, 1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 300, 600, 900, 1800, 3600, 7200, 14_400,
    43_200, 86_400, 259_200, 604_800, 2_592_000,
];

#[derive(Default, Serialize, Deserialize)]
struct Histogram {
    bins: [u64; BOUNDS.len() + 1],
    max: u64,
}

impl Histogram {
    fn add(&mut self, seconds: u64) {
        self.bins[BOUNDS.partition_point(|&limit| limit < seconds)] += 1;
        self.max = self.max.max(seconds);
    }

    fn merge(&mut self, other: &Self) {
        for (total, sample) in self.bins.iter_mut().zip(other.bins) {
            *total += sample;
        }
        self.max = self.max.max(other.max);
    }

    fn timing(&self) -> Timing {
        let samples = self.bins.iter().sum::<u64>();
        let percentile = |p: u64| {
            let mut rank = (samples * p).div_ceil(100);
            if rank == 0 {
                return None;
            }
            for (i, &count) in self.bins.iter().enumerate() {
                if count >= rank {
                    return Some(BOUNDS.get(i).copied().unwrap_or(self.max));
                }
                rank -= count;
            }
            None
        };
        Timing {
            samples,
            median_seconds: percentile(50),
            p90_seconds: percentile(90),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Bucket {
    // At most 60 minutes in an hour, or 24 hours in a day.
    parts: BTreeMap<u8, Flow>,
    unique: players::Distinct,
    queue: Histogram,
    abandoned: u64,
    first_reply: Histogram,
    resolution: Histogram,
    oversight: Oversight,
}

impl Bucket {
    fn add(&mut self, fact: Fact) {
        match fact {
            Fact::Enter { .. } | Fact::Leave { .. } => {}
            Fact::Queue {
                abandoned: true, ..
            } => self.abandoned += 1,
            Fact::Queue { seconds, .. } => self.queue.add(seconds),
            Fact::FirstReply(seconds) => self.first_reply.add(seconds),
            Fact::Resolution(seconds) => self.resolution.add(seconds),
            Fact::RepeatReport => self.oversight.repeat_reports += 1,
            Fact::Upheld => self.oversight.upheld += 1,
            Fact::Reduced => self.oversight.reduced += 1,
            Fact::Lifted => self.oversight.lifted += 1,
            Fact::Reversal => self.oversight.reversals += 1,
            Fact::FilterOverride => self.oversight.filter_overrides += 1,
            Fact::DeliveryFailure => self.oversight.delivery_failures += 1,
            Fact::EconomyAdjustment => self.oversight.economy_adjustments += 1,
        }
    }
}

/// Apply a fact once per network, event kind and stable source ID. Pass
/// the original event time on retries. The receipt and all affected buckets
/// commit or roll back with the authoritative transition.
pub fn record(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    id: impl Serialize,
    at: Timestamp,
    fact: Fact,
) -> Result<()> {
    // A disconnect from a previous version has no matching counted arrival.
    if let Some(start) = counted_since(tx, network)?
        && (at < start || matches!(fact, Fact::Leave { started_at, .. } if started_at < start))
    {
        return Ok(());
    }
    let second = at.into_jiff().as_second();
    let receipt = |kind: &str| -> Result<_> {
        Ok(BlobId::digest(&serde_json::to_vec(&(network, kind, &id))?))
    };
    if second < retention::floor(tx)? {
        // Expired history cannot create buckets. A delayed departure can
        // still close a live epoch which survived the sweep.
        if matches!(fact, Fact::Leave { .. }) {
            let enter = receipt("enter")?;
            if let Some(row) = tx.get(SEEN, &enter)?
                && row.value.until == i64::MAX
            {
                for group in std::iter::once(None).chain(row.value.group.map(Some)) {
                    let scope = (network, group);
                    let mut live = tx
                        .get(LIVE, &scope)?
                        .ok_or(Error::Corrupt("missing population"))?
                        .value;
                    live.online -= 1;
                    if live.online == 0 && live.last < retention::floor(tx)? {
                        tx.delete(LIVE, &scope, None)?;
                    } else {
                        if live.online == 0 {
                            schedule(tx, Entry::Population(scope), None, Some(live.last))?;
                        }
                        tx.put(LIVE, &scope, &live, None)?;
                    }
                }
                tx.delete(SEEN, &enter, None)?;
            }
        }
        return Ok(());
    }
    let key = receipt(fact.kind())?;
    if tx.get(SEEN, &key)?.is_some() {
        return Ok(());
    }
    // The arrival receipt lives until the corresponding departure expires.
    let mut stamp = Receipt {
        until: second,
        group: fact.group(),
    };
    match fact {
        Fact::Enter { .. } => {
            stamp.until = i64::MAX;
            if let Some(exit) = tx.get(SEEN, &receipt("leave")?)? {
                stamp = exit.value;
            }
        }
        Fact::Leave { .. } => {
            let enter = receipt("enter")?;
            if let Some(arrival) = tx.get(SEEN, &enter)? {
                stamp.group = arrival.value.group;
                schedule(tx, Entry::Receipt(enter), None, Some(second))?;
                tx.put(SEEN, &enter, &stamp, None)?;
            }
        }
        _ => {}
    };
    if stamp.until != i64::MAX {
        schedule(tx, Entry::Receipt(key), None, Some(stamp.until))?;
    }
    tx.put(SEEN, &key, &stamp, Some(0))?;
    for group in std::iter::once(None).chain(stamp.group.map(Some)) {
        let scope = (network, group);
        let hour = (scope, HOUR, second.div_euclid(HOUR) * HOUR);
        let day = (scope, DAY, second.div_euclid(DAY) * DAY);
        let mut hourly = writable_bucket(tx, hour)?;
        let mut daily = writable_bucket(tx, day)?;
        hourly.add(fact);
        daily.add(fact);
        if matches!(
            fact,
            Fact::Enter { .. } | Fact::Leave { .. } | Fact::Queue { .. }
        ) {
            players::project(tx, scope, at, fact, &mut hourly, &mut daily)?;
        }
        tx.put(BUCKETS, &hour, &hourly, None)?;
        tx.put(BUCKETS, &day, &daily, None)?;
    }
    Ok(())
}

fn writable_bucket(tx: &mut impl WriteTransaction, key: Period) -> Result<Bucket> {
    if let Some(row) = tx.get(BUCKETS, &key)? {
        return Ok(row.value);
    }
    schedule(tx, Entry::Bucket(key), None, Some(key.2))?;
    Ok(Bucket::default())
}

fn bucket(tx: &impl ReadTransaction, key: Period) -> Result<Bucket> {
    Ok(tx.get(BUCKETS, &key)?.map(|r| r.value).unwrap_or_default())
}

fn periods(range: Range, now: Timestamp, floor: i64) -> impl Iterator<Item = (i64, i64)> {
    let (width, count) = match range {
        Range::Hours24 => (HOUR, 24),
        Range::Days7 => (DAY, 7),
        Range::Days30 => (DAY, 30),
        Range::Days90 => (DAY, 90),
    };
    let end = now.into_jiff().as_second().div_euclid(width) * width;
    (0..count)
        .map(move |i| (width, end - i * width))
        .take_while(move |&(_, at)| at + width > floor)
}

fn timestamp(now: Timestamp, second: i64) -> Result<Timestamp> {
    let since = (now.into_jiff().as_second() - second) as u64;
    now.checked_sub(Duration::new(
        since,
        now.into_jiff().subsec_nanosecond() as u32,
    ))
    .ok_or(Error::Corrupt("invalid bucket timestamp"))
}

fn coverage(
    tx: &impl ReadTransaction,
    network: NetworkId,
    range: Range,
    now: Timestamp,
) -> Result<Coverage> {
    let (_, first) = periods(range, now, i64::MIN)
        .last()
        .ok_or(Error::Corrupt("empty Insights range"))?;
    let requested_from = timestamp(now, first)?;
    // Production operations require a registered network. A standalone
    // projection can also be replayed without a network directory.
    let counted_since = counted_since(tx, network)?.unwrap_or(requested_from);
    let floor = retention::floor(tx)?
        .max(first)
        .min(now.into_jiff().as_second());
    let from = timestamp(now, floor)?.max(counted_since).min(now);
    Ok(Coverage {
        counted_since,
        requested_from,
        from,
        as_of: now,
    })
}

/// Read at most 90 daily or 24 hourly summaries per selected scope.
pub fn activity(
    tx: &impl ReadTransaction,
    network: NetworkId,
    group: Option<GroupId>,
    range: Range,
    now: Timestamp,
) -> Result<Activity> {
    let scope = (network, group);
    let coverage = coverage(tx, network, range, now)?;
    let floor = retention::floor(tx)?;
    let mut groups = Vec::new();
    let mut online = 0;
    tx.visit_group(LIVE, &network, |id, row| {
        if id == group {
            online = row.value.online;
        }
        if let Some(id) = id
            && (row.value.last >= floor || row.value.online != 0)
        {
            groups.push(id);
        }
        Ok(())
    })?;
    let mut players = Vec::new();
    let mut unique = Vec::new();
    let mut totals = Bucket::default();
    let mut end = online;
    for (width, second) in periods(range, now, coverage.from.into_jiff().as_second()) {
        let sample = bucket(tx, (scope, width, second))?;
        let start = timestamp(now, second)?;
        let flow = Flow::summary(&sample.parts);
        end -= flow.delta;
        players.push(PlayerPoint {
            start,
            peak: (end + flow.peak).max(0) as u64,
        });
        if width == DAY {
            unique.push(DailyPlayers {
                start,
                estimated: sample.unique.estimate(end),
            });
        }
        totals.abandoned += sample.abandoned;
        totals.queue.merge(&sample.queue);
        let general = if group.is_some() {
            bucket(tx, ((network, None), width, second))?
        } else {
            sample
        };
        totals.first_reply.merge(&general.first_reply);
        totals.resolution.merge(&general.resolution);
    }
    if range == Range::Hours24 {
        let day = now.into_jiff().as_second().div_euclid(DAY) * DAY;
        let today = bucket(tx, (scope, DAY, day))?;
        let midnight = online - Flow::summary(&today.parts).delta;
        unique.push(DailyPlayers {
            start: timestamp(now, day)?,
            estimated: today.unique.estimate(midnight),
        });
    }
    players.reverse();
    unique.reverse();
    let mut oldest_seconds = None;
    tx.visit_group_prefix(OPEN, &network, 1, |_, row| {
        oldest_seconds = now.duration_since(row.value).map(|d| d.as_secs());
        Ok(())
    })?;
    Ok(Activity {
        coverage,
        online: online.max(0) as u64,
        peak: players.iter().map(|p| p.peak).max().unwrap_or_default(),
        players,
        unique,
        groups,
        queue: totals.queue.timing(),
        abandoned: totals.abandoned,
        unresolved: tx.get(COUNTS, &network)?.map_or(0, |row| row.value),
        oldest_seconds,
        first_reply: totals.first_reply.timing(),
        resolution: totals.resolution.timing(),
    })
}

/// Total only the privileged numeric counters for this network and range.
pub fn oversight(
    tx: &impl ReadTransaction,
    network: NetworkId,
    range: Range,
    now: Timestamp,
) -> Result<Oversight> {
    Ok(oversight_report(tx, network, range, now)?.counts)
}

/// Return the counts and their effective window from the same snapshot.
pub fn oversight_report(
    tx: &impl ReadTransaction,
    network: NetworkId,
    range: Range,
    now: Timestamp,
) -> Result<OversightReport> {
    let coverage = coverage(tx, network, range, now)?;
    let mut total = Oversight::default();
    for (width, second) in periods(range, now, coverage.from.into_jiff().as_second()) {
        let sample = bucket(tx, ((network, None), width, second))?.oversight;
        total.repeat_reports += sample.repeat_reports;
        total.upheld += sample.upheld;
        total.reduced += sample.reduced;
        total.lifted += sample.lifted;
        total.reversals += sample.reversals;
        total.filter_overrides += sample.filter_overrides;
        total.delivery_failures += sample.delivery_failures;
        total.economy_adjustments += sample.economy_adjustments;
    }
    Ok(OversightReport {
        coverage,
        counts: total,
    })
}

#[cfg(test)]
mod tests;
