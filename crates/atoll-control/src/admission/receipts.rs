//! Bounded replay fence for request IDs.
//!
//! A request ID is a ULID, so its own timestamp decides whether a receipt
//! can still exist. IDs dated before the replay window, or too far ahead of
//! the authority clock, are refused without a lookup. The refusal floor never
//! moves back, so a longer window or a clock step cannot readmit an ID whose
//! receipt was pruned. Every committed allocation prunes a small batch of
//! expired receipts. No maintenance job is required.

use std::collections::BTreeMap;

use atoll_routing::seats::{Limits, RequestId, SeatError};
use atoll_store::{ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{NetworkId, Timestamp};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use super::ResultSeat;

/// Tolerated lead of a caller's clock over the authority clock.
const AHEAD_MS: u64 = 5 * 60 * 1000;
/// Expired receipts removed by one committed allocation.
const PRUNE_BATCH: usize = 64;

// Point lookups by request ID. Only a digest of the committed inputs is kept,
// never player records, session material or the original routing inputs.
const RECEIPTS: Table<(NetworkId, RequestId), [u8; 32]> = Table::new("control.seat_receipts", 1);
// Insertion order, so that pruning never scans the receipt table.
const LOG: Table<(NetworkId, u64), RequestId> = Table::new("control.seat_receipt_log", 1);
const CURSOR: Table<NetworkId, Cursor> = Table::new("control.seat_receipt_cursor", 1);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Cursor {
    /// Oldest log sequence that may still reference a receipt.
    head: u64,
    /// Sequence of the next committed request.
    next: u64,
    /// Request IDs dated before this Unix millisecond are refused.
    floor_ms: u64,
}

fn store<T>(result: atoll_store::Result<T>) -> ResultSeat<T> {
    result.map_err(|_| SeatError::Unavailable)
}

fn issued_ms(id: RequestId) -> u64 {
    id.into_ulid().timestamp_ms()
}

/// Oldest accepted ID timestamp at `now`, never below an earlier floor, and
/// the authority's current Unix millisecond.
fn cutoff(limits: &Limits, now: Timestamp, floor_ms: u64) -> ResultSeat<(u64, u64)> {
    let now_ms =
        u64::try_from(now.into_jiff().as_millisecond()).map_err(|_| SeatError::Unavailable)?;
    let window = u64::from(limits.replay_seconds).saturating_mul(1000);
    Ok((now_ms.saturating_sub(window).max(floor_ms), now_ms))
}

fn admit(id: RequestId, (cutoff_ms, now_ms): (u64, u64)) -> ResultSeat<()> {
    let issued = issued_ms(id);
    if issued < cutoff_ms || issued > now_ms.saturating_add(AHEAD_MS) {
        return Err(SeatError::RequestExpired);
    }
    Ok(())
}

/// In-memory fence of a standalone authority.
#[derive(Debug, Default)]
pub(super) struct Receipts {
    digests: BTreeMap<RequestId, [u8; 32]>,
    floor_ms: u64,
}

impl Receipts {
    /// Refuse an ID outside the window, else return its committed digest.
    pub(super) fn get(
        &self,
        id: RequestId,
        limits: &Limits,
        now: Timestamp,
    ) -> ResultSeat<Option<[u8; 32]>> {
        admit(id, cutoff(limits, now, self.floor_ms)?)?;
        Ok(self.digests.get(&id).copied())
    }

    /// Record a committed ID after dropping every expired receipt.
    pub(super) fn insert(
        &mut self,
        id: RequestId,
        digest: [u8; 32],
        limits: &Limits,
        now: Timestamp,
    ) -> ResultSeat<()> {
        let (cutoff_ms, _) = cutoff(limits, now, self.floor_ms)?;
        self.floor_ms = cutoff_ms;
        // ULIDs order by timestamp first. Keep everything at or after the cutoff.
        let first = RequestId::from_ulid(Ulid::from_parts(cutoff_ms, 0));
        self.digests = self.digests.split_off(&first);
        self.digests.insert(id, digest);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.digests.len()
    }
}

fn cursor(tx: &impl ReadTransaction, network: NetworkId) -> ResultSeat<(Cursor, Option<u64>)> {
    Ok(
        store(tx.get(CURSOR, &network))?.map_or((Cursor::default(), None), |row| {
            (row.value, Some(row.version))
        }),
    )
}

/// Refuse an ID outside the window, else return its committed digest.
pub(super) fn get(
    tx: &impl ReadTransaction,
    network: NetworkId,
    id: RequestId,
    limits: &Limits,
    now: Timestamp,
) -> ResultSeat<Option<[u8; 32]>> {
    let (cursor, _) = cursor(tx, network)?;
    admit(id, cutoff(limits, now, cursor.floor_ms)?)?;
    Ok(store(tx.get(RECEIPTS, &(network, id)))?.map(|row| row.value))
}

/// Record a committed ID in the same transaction as its effect and prune up
/// to one batch of expired receipts in insertion order.
pub(super) fn insert(
    tx: &mut WriteTx,
    network: NetworkId,
    id: RequestId,
    digest: [u8; 32],
    limits: &Limits,
    now: Timestamp,
) -> ResultSeat<()> {
    let (mut cursor, version) = cursor(&*tx, network)?;
    let (cutoff_ms, _) = cutoff(limits, now, cursor.floor_ms)?;
    cursor.floor_ms = cutoff_ms;
    for _ in 0..PRUNE_BATCH {
        if cursor.head >= cursor.next {
            break;
        }
        let key = (network, cursor.head);
        if let Some(row) = store(tx.get(LOG, &key))? {
            // An ID dated later than the cutoff keeps its place. Anything
            // behind it is refused by timestamp until its turn comes.
            if issued_ms(row.value) >= cutoff_ms {
                break;
            }
            store(tx.delete(RECEIPTS, &(network, row.value), None))?;
            store(tx.delete(LOG, &key, None))?;
        }
        cursor.head += 1;
    }
    // The authority commits partial writes of a failed action, so write the
    // receipt last. An earlier failure leaves at most a log entry without a
    // receipt, which pruning skips, and a later insert reuses its slot.
    store(tx.put(LOG, &(network, cursor.next), &id, None))?;
    cursor.next += 1;
    store(tx.put(CURSOR, &network, &cursor, Some(version.unwrap_or(0))))?;
    store(tx.put(RECEIPTS, &(network, id), &digest, Some(0)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store};

    use super::*;

    fn limits(replay_seconds: u32) -> Limits {
        Limits {
            replay_seconds,
            ..Limits::default()
        }
    }

    /// An ID minted at `at`, as a caller with that clock would.
    fn minted(at: Timestamp) -> RequestId {
        let ms = u64::try_from(at.into_jiff().as_millisecond()).unwrap();
        RequestId::from_ulid(Ulid::from_parts(
            ms,
            RequestId::generate().into_ulid().random(),
        ))
    }

    fn after(start: Timestamp, seconds: u64) -> Timestamp {
        start.checked_add(Duration::from_secs(seconds)).unwrap()
    }

    #[test]
    fn memory_fence_refuses_expired_ids_and_prunes_on_insert() {
        let start = Timestamp::now();
        let window = limits(60);
        let mut fence = Receipts::default();
        let ids: Vec<_> = (0..5).map(|i| minted(after(start, i * 20))).collect();
        for (i, &id) in ids.iter().enumerate() {
            let now = after(start, i as u64 * 20);
            assert_eq!(fence.get(id, &window, now), Ok(None));
            fence.insert(id, [i as u8; 32], &window, now).unwrap();
            assert_eq!(fence.get(id, &window, now), Ok(Some([i as u8; 32])));
        }
        // At 80 s the window starts at 20 s, so only the first ID was pruned.
        assert_eq!(fence.len(), 4);
        let now = after(start, 81);
        assert_eq!(
            fence.get(ids[0], &window, now),
            Err(SeatError::RequestExpired)
        );
        assert_eq!(
            fence.get(ids[1], &window, now),
            Err(SeatError::RequestExpired)
        );
        assert_eq!(fence.get(ids[2], &window, now), Ok(Some([2; 32])));
        fence.insert(minted(now), [9; 32], &window, now).unwrap();
        assert_eq!(fence.len(), 4);
        // A longer window or a clock step back cannot readmit pruned IDs.
        assert_eq!(
            fence.get(ids[1], &limits(3600), now),
            Err(SeatError::RequestExpired)
        );
        assert_eq!(
            fence.get(ids[1], &window, after(start, 30)),
            Err(SeatError::RequestExpired)
        );
        // IDs dated far ahead of the authority clock are refused too.
        let ahead = minted(after(now, 301));
        assert_eq!(
            fence.get(ahead, &window, now),
            Err(SeatError::RequestExpired)
        );
        assert_eq!(fence.get(minted(after(now, 299)), &window, now), Ok(None));
    }

    #[test]
    fn store_fence_prunes_in_batches_and_keeps_its_floor_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let network = NetworkId::generate();
        let start = Timestamp::now();
        let window = limits(60);
        let early: Vec<_> = (0..PRUNE_BATCH + 6).map(|_| minted(start)).collect();
        {
            let store = Store::open(dir.path()).unwrap();
            store
                .write(|tx| {
                    for &id in &early {
                        insert(tx, network, id, [1; 32], &window, start).unwrap();
                    }
                    assert_eq!(
                        get(&*tx, network, early[0], &window, start),
                        Ok(Some([1; 32]))
                    );
                    Ok(())
                })
                .unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        let later = after(start, 61);
        let first = minted(later);
        let rows = |tx: &WriteTx| {
            early
                .iter()
                .filter(|&&id| tx.get(RECEIPTS, &(network, id)).unwrap().is_some())
                .count()
        };
        store
            .write(|tx| {
                assert_eq!(
                    get(&*tx, network, early[0], &window, later),
                    Err(SeatError::RequestExpired)
                );
                // One allocation removes one batch of expired receipts.
                insert(tx, network, first, [2; 32], &window, later).unwrap();
                assert_eq!(rows(tx), 6);
                insert(tx, network, minted(later), [3; 32], &window, later).unwrap();
                assert_eq!(rows(tx), 0);
                let (cursor, _) = cursor(&*tx, network).unwrap();
                assert_eq!(
                    (cursor.head, cursor.next),
                    (early.len() as u64, early.len() as u64 + 2)
                );
                assert!(tx.get(LOG, &(network, 0)).unwrap().is_none());
                Ok(())
            })
            .unwrap();
        // The floor survives a restart, a longer window and a clock step back.
        let store = {
            drop(store);
            Store::open(dir.path()).unwrap()
        };
        store
            .read(|tx| {
                assert_eq!(
                    get(tx, network, early[1], &limits(3600), start),
                    Err(SeatError::RequestExpired)
                );
                assert_eq!(get(tx, network, first, &window, later), Ok(Some([2; 32])));
                Ok(())
            })
            .unwrap();
    }
}
