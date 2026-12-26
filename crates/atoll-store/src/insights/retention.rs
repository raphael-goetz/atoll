use super::*;
use players::{CHANGES, MINUTES, SKETCH};

// A shorter policy takes effect immediately. Only the scheduled, audited
// privacy sweep physically deletes rows and advances the second watermark.
#[derive(Serialize, Deserialize)]
struct Window {
    visible: i64,
    swept: i64,
}

const FLOOR: Table<(), Window> = Table::new("insights.floor", 1);

/// All projection tables, including the open-case secondary index.
pub const TABLES: &[&str] = &[
    BUCKETS.name,
    SEEN.name,
    LIVE.name,
    INITIALIZED.name,
    OPEN.name,
    COUNTS.name,
    CASES.name,
    CHANGES.name,
    MINUTES.name,
    SKETCH.name,
    FLOOR.name,
];

pub(super) fn floor(tx: &impl ReadTransaction) -> Result<i64> {
    Ok(tx.get(FLOOR, &())?.map_or(i64::MIN, |r| r.value.visible))
}

fn boundary(now: Timestamp, days: u32) -> i64 {
    let today = now.into_jiff().as_second().div_euclid(DAY);
    (today + 1 - i64::from(days.clamp(1, 90))) * DAY
}

/// Earliest UTC bucket still available for an initial session import.
pub fn retention_floor(tx: &impl ReadTransaction, now: Timestamp) -> Result<Timestamp> {
    timestamp(now, floor(tx)?.max(boundary(now, 90)))
}

/// Fence imports, new writes and reads at the configured retention boundary.
/// A longer policy cannot restore history that was previously excluded.
pub fn restrict_history(tx: &mut impl WriteTransaction, now: Timestamp, days: u32) -> Result<()> {
    let visible = boundary(now, days);
    let current = tx.get(FLOOR, &())?.map(|r| r.value);
    if current
        .as_ref()
        .is_none_or(|window| visible > window.visible)
    {
        let swept = current.map_or(i64::MIN, |window| window.swept);
        tx.put(FLOOR, &(), &Window { visible, swept }, None)?;
    }
    Ok(())
}

fn pending(tx: &impl ReadTransaction, now: Timestamp, days: u32) -> Result<Option<i64>> {
    let cutoff = boundary(now, days);
    let Some(row) = tx.get(FLOOR, &())? else {
        return Ok(Some(cutoff));
    };
    let target = cutoff.max(row.value.visible);
    Ok((target > row.value.swept).then_some(target))
}

// Sweep only on a new UTC date or when the policy gets shorter. Advancing
// the floor in the deletion transaction fences retries of expired facts.
#[derive(Default)]
struct Expired {
    buckets: Vec<Period>,
    receipts: Vec<BlobId>,
    populations: Vec<Scope>,
    changes: Vec<(Scope, i64)>,
    minutes: Vec<(Scope, i64)>,
    pages: Vec<(Scope, i64, u16)>,
    cases: Vec<BlobId>,
}

impl Expired {
    fn collect(tx: &impl ReadTransaction, cutoff: i64) -> Result<Self> {
        let mut due = Self::default();
        tx.visit(BUCKETS, |k, _| {
            if k.2 < cutoff {
                due.buckets.push(k);
            }
            Ok(())
        })?;
        tx.visit(SEEN, |k, r| {
            if r.value.until < cutoff {
                due.receipts.push(k);
            }
            Ok(())
        })?;
        tx.visit(LIVE, |k, r| {
            if r.value.online == 0 && r.value.last < cutoff {
                due.populations.push(k);
            }
            Ok(())
        })?;
        tx.visit(CHANGES, |k, _| {
            if k.1 < cutoff {
                due.changes.push(k);
            }
            Ok(())
        })?;
        tx.visit(MINUTES, |k, _| {
            if k.1 < cutoff {
                due.minutes.push(k);
            }
            Ok(())
        })?;
        tx.visit(SKETCH, |k, _| {
            if k.1 < cutoff {
                due.pages.push(k);
            }
            Ok(())
        })?;
        tx.visit(CASES, |k, r| {
            if r.value.closed.is_some_and(|at| at < cutoff) {
                due.cases.push(k);
            }
            Ok(())
        })?;
        Ok(due)
    }

    fn len(&self) -> usize {
        self.buckets.len()
            + self.receipts.len()
            + self.populations.len()
            + self.changes.len()
            + self.minutes.len()
            + self.pages.len()
            + self.cases.len()
    }
}

/// Count expired projection rows under the network history policy.
pub fn expired(tx: &impl ReadTransaction, now: Timestamp, days: u32) -> Result<usize> {
    let Some(cutoff) = pending(tx, now, days)? else {
        return Ok(0);
    };
    Ok(Expired::collect(tx, cutoff)?.len())
}

/// Prune history, retaining live population and unresolved cases.
pub fn retain(tx: &mut impl WriteTransaction, now: Timestamp, days: u32) -> Result<usize> {
    let Some(cutoff) = pending(tx, now, days)? else {
        return Ok(0);
    };
    let due = Expired::collect(tx, cutoff)?;
    let count = due.len();
    for key in due.buckets {
        tx.delete(BUCKETS, &key, None)?;
    }
    for key in due.receipts {
        tx.delete(SEEN, &key, None)?;
    }
    for key in due.populations {
        tx.delete(LIVE, &key, None)?;
    }
    for key in due.changes {
        tx.delete(CHANGES, &key, None)?;
    }
    for key in due.minutes {
        tx.delete(MINUTES, &key, None)?;
    }
    for key in due.pages {
        tx.delete(SKETCH, &key, None)?;
    }
    for key in due.cases {
        tx.delete(CASES, &key, None)?;
    }
    tx.put(
        FLOOR,
        &(),
        &Window {
            visible: cutoff,
            swept: cutoff,
        },
        None,
    )?;
    Ok(count)
}
