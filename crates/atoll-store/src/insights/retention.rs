use super::*;
use players::{CHANGES, MINUTES, SKETCH};

const FLOOR: Table<(), i64> = Table::new("insights.floor", 1);

// The oldest day and its remaining entries form a durable work queue.
// Removing a data row and its index entry always commits together.
const DAYS: Table<((), String), (i64, usize)> = Table::new("insights.days", 1);
const DUE: Table<(i64, Entry), ()> = Table::new("insights.expiry", 1);
pub(super) const BATCH: usize = 1024;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Entry {
    Bucket(Period),
    Receipt(BlobId),
    Population(Scope),
    Changes((Scope, i64)),
    Minutes((Scope, i64)),
    Sketch((Scope, i64, u16)),
    Case(BlobId),
}

/// All projection tables, including the open-case and expiry indexes.
pub const TABLES: &[&str] = &[
    BUCKETS.name,
    SEEN.name,
    LIVE.name,
    START.name,
    OPEN.name,
    COUNTS.name,
    CASES.name,
    CHANGES.name,
    MINUTES.name,
    SKETCH.name,
    FLOOR.name,
    DAYS.name,
    DUE.name,
];

pub(super) fn floor(tx: &impl ReadTransaction) -> Result<i64> {
    Ok(tx.get(FLOOR, &())?.map_or(i64::MIN, |r| r.value))
}

fn boundary(now: Timestamp, days: u32) -> i64 {
    let today = now.into_jiff().as_second().div_euclid(DAY);
    (today + 1 - i64::from(days.clamp(1, 90))) * DAY
}

/// Fence new writes and reads at the configured retention boundary.
/// A longer policy cannot restore history that was previously excluded.
pub fn restrict_history(tx: &mut impl WriteTransaction, now: Timestamp, days: u32) -> Result<()> {
    let visible = boundary(now, days);
    if visible > floor(tx)? {
        tx.put(FLOOR, &(), &visible, None)?;
    }
    Ok(())
}

fn day_key(day: i64) -> ((), String) {
    // Pair keys are ordered by their JSON bytes.
    ((), format!("{:016x}", (day ^ i64::MIN) as u64))
}

fn day(at: i64) -> i64 {
    at.div_euclid(DAY) * DAY
}

fn subtract(tx: &mut impl WriteTransaction, day: i64, n: usize) -> Result<()> {
    let key = day_key(day);
    let remaining = tx
        .get(DAYS, &key)?
        .and_then(|row| row.value.1.checked_sub(n))
        .ok_or(Error::Corrupt("invalid Insights expiry count"))?;
    if remaining == 0 {
        tx.delete(DAYS, &key, None)?;
    } else {
        tx.put(DAYS, &key, &(day, remaining), None)?;
    }
    Ok(())
}

// The caller knows whether this is a new row and when the previous row
// expired. Repeated changes within the same day require no index writes.
pub(super) fn schedule(
    tx: &mut impl WriteTransaction,
    entry: Entry,
    previous: Option<i64>,
    next: Option<i64>,
) -> Result<()> {
    let (previous, next) = (previous.map(day), next.map(day));
    if previous == next {
        return Ok(());
    }
    if let Some(old) = previous {
        tx.delete(DUE, &(old, entry), None)?;
        subtract(tx, old, 1)?;
    }
    if let Some(new) = next {
        let key = day_key(new);
        let count = tx.get(DAYS, &key)?.map_or(0, |row| row.value.1);
        tx.put(DUE, &(new, entry), &(), Some(0))?;
        tx.put(
            DAYS,
            &key,
            &(new, count.checked_add(1).ok_or(Error::Exhausted)?),
            None,
        )?;
    }
    Ok(())
}

/// Count expiring data rows from one small counter per UTC day.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp, days: u32) -> Result<usize> {
    let cutoff = floor(tx)?.max(boundary(now, days));
    let mut total = 0usize;
    tx.visit(DAYS, |_, row| {
        if row.value.0 < cutoff {
            total = total.checked_add(row.value.1).ok_or(Error::Exhausted)?;
        }
        Ok(())
    })?;
    Ok(total)
}

fn oldest(tx: &impl ReadTransaction) -> Result<Option<i64>> {
    let cutoff = floor(tx)?;
    let mut first = None;
    tx.visit_group_prefix(DAYS, &(), 1, |_, row| {
        first = (row.value.0 < cutoff).then_some(row.value.0);
        Ok(())
    })?;
    Ok(first)
}

/// Whether a previous sweep still has physical cleanup to do.
pub fn cleanup_pending(tx: &impl ReadTransaction) -> Result<bool> {
    Ok(oldest(tx)?.is_some())
}

/// Delete at most 1,024 data rows and their corresponding index entries.
/// Commit and release the writer before asking for the next part.
pub fn cleanup_batch(tx: &mut impl WriteTransaction) -> Result<usize> {
    let Some(day) = oldest(tx)? else { return Ok(0) };
    let mut work = Vec::with_capacity(BATCH);
    tx.visit_group_prefix(DUE, &day, BATCH, |entry, _| {
        work.push(entry);
        Ok(())
    })?;
    let count = work.len();
    if count == 0 {
        return Err(Error::Corrupt("missing Insights expiry entries"));
    }
    for entry in work {
        match entry {
            Entry::Bucket(key) => tx.delete(BUCKETS, &key, None)?,
            Entry::Receipt(key) => tx.delete(SEEN, &key, None)?,
            Entry::Population(key) => tx.delete(LIVE, &key, None)?,
            Entry::Changes(key) => tx.delete(CHANGES, &key, None)?,
            Entry::Minutes(key) => tx.delete(MINUTES, &key, None)?,
            Entry::Sketch(key) => tx.delete(SKETCH, &key, None)?,
            Entry::Case(key) => tx.delete(CASES, &key, None)?,
        };
        tx.delete(DUE, &(day, entry), None)?;
    }
    subtract(tx, day, count)?;
    Ok(count)
}

/// Advance visibility and perform the first bounded part of the sweep.
pub fn retain(tx: &mut impl WriteTransaction, now: Timestamp, days: u32) -> Result<usize> {
    restrict_history(tx, now, days)?;
    cleanup_batch(tx)
}
