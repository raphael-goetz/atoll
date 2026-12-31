//! Keep failed deliveries visible across a restart. Store only host outbox
//! positions and installation generations. Neither the payload nor any guest
//! error belongs in this table or the operator's summary.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Result, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde::{Deserialize, Serialize};

const FAILURES: Table<(NetworkId, String), Failures> = Table::new("parts.failures", 1);
const MAX_PENDING: usize = 64;

#[derive(Default, Serialize, Deserialize)]
struct Failures {
    // Each event can be retried under a later generation. A late success
    // from an earlier generation must not hide a failure in the new one.
    queued: BTreeMap<u64, u64>,
    // Calls without an outbox position are retried by their own source.
    direct: Option<u64>,
}

/// What an operator has to know about the deliveries of a part. It names no
/// event, no player and nothing that the part itself said.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Health {
    /// Events and alarms that wait for another try.
    pub waiting: usize,
    /// The list of failed events has no room. The next one that fails holds
    /// up everything after it.
    pub stuck: bool,
    /// The last click failed. Only the player can try it again.
    pub click: bool,
}

impl Failures {
    fn generation(&self, sequence: Option<u64>) -> Option<u64> {
        match sequence {
            Some(id) => self.queued.get(&id).copied(),
            None => self.direct,
        }
    }
}

/// Keep a retry position in the transaction that acknowledges the event.
/// On overflow, refuse the acknowledgement without displacing earlier work.
pub fn record(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    generation: u64,
    sequence: Option<u64>,
) -> Result<()> {
    let key = (network, part.to_owned());
    let mut failures = tx
        .get(FAILURES, &key)?
        .map(|row| row.value)
        .unwrap_or_default();
    if failures
        .generation(sequence)
        .is_some_and(|last| last >= generation)
    {
        return Ok(());
    }
    if let Some(id) = sequence {
        if failures.queued.len() >= MAX_PENDING && !failures.queued.contains_key(&id) {
            return Err(ApiError::new(
                ErrorCode::RateLimited,
                "This part has too many waiting deliveries",
            )
            .into());
        }
        failures.queued.insert(id, generation);
    } else {
        failures.direct = Some(generation);
    }
    tx.put(FAILURES, &key, &failures, None)?;
    Ok(())
}

/// Clear only the matching position. An event with several consumers in
/// this part is successful once all of them have accepted the delivery.
pub fn clear(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    generation: u64,
    sequence: Option<u64>,
) -> Result<()> {
    let key = (network, part.to_owned());
    let Some(row) = tx.get(FAILURES, &key)? else {
        return Ok(());
    };
    let mut failures = row.value;
    if failures
        .generation(sequence)
        .is_none_or(|last| last > generation)
    {
        return Ok(());
    }
    if let Some(id) = sequence {
        failures.queued.remove(&id);
    } else {
        failures.direct = None;
    }
    if failures.queued.is_empty() && failures.direct.is_none() {
        tx.delete(FAILURES, &key, Some(row.version))?;
    } else {
        tx.put(FAILURES, &key, &failures, Some(row.version))?;
    }
    Ok(())
}

/// Keep whether the last click on each part worked. Usually it did, like the
/// one before. Then nothing changes and the click costs no second commit.
pub fn clicked(
    store: &Store,
    network: NetworkId,
    generation: u64,
    outcomes: &[(String, bool)],
) -> Result<()> {
    let news = store.read(|tx| {
        for (part, success) in outcomes {
            if !success || contains(tx, network, part, None)? {
                return Ok(true);
            }
        }
        Ok(false)
    })?;
    if !news {
        return Ok(());
    }
    store.write(|tx| {
        for (part, success) in outcomes {
            if *success {
                clear(tx, network, part, generation, None)?;
            } else {
                record(tx, network, part, generation, None)?;
            }
        }
        Ok(())
    })
}

/// Read a part's status without exposing the event or the retry cursor.
pub fn health(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<Health> {
    let failures = tx
        .get(FAILURES, &(network, part.to_owned()))?
        .map(|row| row.value)
        .unwrap_or_default();
    Ok(Health {
        waiting: failures.queued.len() + super::clock::failed(tx, network, part)?,
        stuck: failures.queued.len() >= MAX_PENDING,
        click: failures.direct.is_some(),
    })
}

/// Whether anything of this part did not work.
pub fn failed(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<bool> {
    Ok(health(tx, network, part)? != Health::default())
}

/// On replay only retry the parts that failed to consume this event.
pub fn contains(
    tx: &impl ReadTransaction,
    network: NetworkId,
    part: &str,
    sequence: Option<u64>,
) -> Result<bool> {
    Ok(tx
        .get(FAILURES, &(network, part.to_owned()))?
        .is_some_and(|row| row.value.generation(sequence).is_some()))
}

/// Read each failed event once, in outbox order. The worker keeps the times
/// of the next tries itself.
pub fn positions(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<Vec<u64>> {
    Ok(tx
        .get(FAILURES, &(network, part.to_owned()))?
        .map(|row| row.value.queued.into_keys().collect())
        .unwrap_or_default())
}

/// Read the distinct pending positions across the network.
/// A removed or disabled part keeps its retry positions with its other data.
pub fn pending(tx: &impl ReadTransaction, network: NetworkId) -> Result<Vec<u64>> {
    let mut positions = BTreeSet::new();
    tx.visit_group(FAILURES, &network, |_, row| {
        positions.extend(row.value.queued.into_keys());
        Ok(())
    })?;
    Ok(positions.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Error;

    #[test]
    fn a_click_that_works_after_another_one_costs_no_commit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let click = |success| clicked(&store, network, 1, &[("demo.first".into(), success)]);
        let failed = || store.read(|tx| failed(tx, network, "demo.first"));
        let on_disk = || std::fs::read(dir.path().join(atoll_store::DATABASE));
        click(false)?;
        assert!(failed()?);
        click(true)?;
        assert!(!failed()?);
        let before = on_disk()?;
        click(true)?;
        assert!(on_disk()? == before, "nothing has changed");
        click(false)?;
        assert!(failed()?);
        Ok(())
    }

    #[test]
    fn retries_survive_restart_and_clear_only_the_completed_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let other = NetworkId::generate();
        {
            let store = Store::open(dir.path())?;
            store.write(|tx| {
                record(tx, network, "demo.first", 2, Some(12))?;
                record(tx, network, "demo.first", 2, Some(9))?;
                record(tx, network, "demo.first", 2, None)?;
                record(tx, network, "demo.second", 2, Some(9))?;
                record(tx, other, "demo.first", 2, Some(7))
            })?;
        }
        let store = Store::open(dir.path())?;
        assert_eq!(store.read(|tx| pending(tx, network))?, [9, 12]);
        assert_eq!(store.read(|tx| positions(tx, network, "demo.second"))?, [9]);
        store.write(|tx| {
            record(tx, network, "demo.first", 3, Some(9))?;
            clear(tx, network, "demo.first", 2, Some(9))?;
            assert!(contains(tx, network, "demo.first", Some(9))?);
            clear(tx, network, "demo.first", 4, Some(9))?;
            assert!(!contains(tx, network, "demo.first", Some(9))?);
            assert_eq!(pending(tx, network)?, [9, 12]);
            clear(tx, network, "demo.second", 4, Some(9))?;
            clear(tx, network, "demo.first", 4, Some(12))?;
            assert!(pending(tx, network)?.is_empty());
            let click = Health {
                click: true,
                ..Default::default()
            };
            assert_eq!(health(tx, network, "demo.first")?, click);
            clear(tx, network, "demo.first", 4, None)?;
            assert!(!failed(tx, network, "demo.first")?);
            assert_eq!(pending(tx, other)?, [7]);
            Ok(())
        })
    }

    #[test]
    fn one_full_part_does_not_displace_retries_or_block_another_part() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        store.write(|tx| {
            for id in 1..=MAX_PENDING as u64 {
                record(tx, network, "demo.full", 1, Some(id))?;
            }
            record(tx, network, "demo.full", 2, Some(1))
        })?;
        let next = MAX_PENDING as u64 + 1;
        assert!(matches!(
            store.write(|tx| record(tx, network, "demo.full", 2, Some(next))),
            Err(Error::Rejected(e)) if e.code == ErrorCode::RateLimited
        ));
        let full = Health {
            waiting: MAX_PENDING,
            stuck: true,
            click: false,
        };
        assert_eq!(store.read(|tx| health(tx, network, "demo.full"))?, full);
        store.write(|tx| record(tx, network, "demo.other", 2, Some(next)))?;
        let rollback: Result<()> = store.write(|tx| {
            clear(tx, network, "demo.full", 2, Some(1))?;
            Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
        });
        assert!(rollback.is_err());
        assert_eq!(
            store.read(|tx| pending(tx, network))?,
            (1..=next).collect::<Vec<_>>()
        );
        Ok(())
    }
}
