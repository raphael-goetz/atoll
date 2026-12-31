//! Keep failed deliveries visible across a restart. Store only host outbox
//! positions, installation generations, the opaque names of the deliveries
//! that are still missing and the recipes they are for. Neither the payload
//! nor any guest error belongs in these tables or the operator's summary.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use atoll_store::{
    BlobId, ReadTransaction, Result, Storage, Store, Table, WriteTransaction, WriteTx,
};
use atoll_types::{NetworkId, Timestamp};
use serde::{Deserialize, Serialize};

const FAILURES: Table<(NetworkId, String), Failures> = Table::new("parts.failures", 1);
// One row for each position in the list above, so that a long list of names
// is read and written only with its own event.
const MISSING: Table<((NetworkId, String), u64), Failed> = Table::new("parts.missing", 1);
const MAX_PENDING: usize = 64;

/// An event is given up when it has failed for this long. The tries of a
/// network that was switched off in between do not count as time to recover.
const LONGEST: Duration = Duration::from_secs(3 * 24 * 60 * 60);
const FEWEST_TRIES: u32 = 10;

/// The deliveries of an event that nobody has accepted yet.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Missing {
    /// Each by its [`super::receipts::id`].
    pub names: HashSet<BlobId>,
    /// The recipes they are for. An update can take one away.
    pub recipes: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Failures {
    // Each event can be retried under a later generation. A late success
    // from an earlier generation must not hide a failure in the new one.
    queued: BTreeMap<u64, u64>,
    // Calls without an outbox position are retried by their own source.
    direct: Option<u64>,
    #[serde(default)]
    given_up: u64,
    #[serde(default)]
    lists: Lists,
}

/// What players did not see in the lists of a part.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Lists {
    /// A picture that Minecraft does not have. They saw paper in its place.
    #[serde(default)]
    pub pictures: bool,
    /// One entry that could not be read, or all of them.
    #[serde(default)]
    pub entries: bool,
}

impl Lists {
    /// This together with what is known already.
    fn and(self, known: Self) -> Self {
        Self {
            pictures: self.pictures || known.pictures,
            entries: self.entries || known.entries,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Failed {
    since: Timestamp,
    tries: u32,
    /// Absent if the event could not be taken apart. Then all are missing.
    missing: Option<HashSet<BlobId>>,
    #[serde(default)]
    recipes: BTreeSet<String>,
}

/// What an operator has to know about the deliveries of a part. It names no
/// event, no player and nothing that the part itself said.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Health {
    /// Events and alarms that wait for another try.
    pub waiting: usize,
    /// Events and alarms that Atoll no longer tries. This and the next two
    /// stay until the part is updated or somebody has seen them.
    pub given_up: u64,
    /// The last click failed. Only the player can try it again.
    pub click: bool,
    /// What lists had to do without.
    pub lists: Lists,
}

impl Failures {
    fn generation(&self, sequence: Option<u64>) -> Option<u64> {
        match sequence {
            Some(id) => self.queued.get(&id).copied(),
            None => self.direct,
        }
    }

    fn save(&self, tx: &mut WriteTx, key: &(NetworkId, String)) -> Result<()> {
        let over = self.direct.is_none() && self.given_up == 0 && self.lists == Lists::default();
        if self.queued.is_empty() && over {
            tx.delete(FAILURES, key, None)?;
        } else {
            tx.put(FAILURES, key, self, None)?;
        }
        Ok(())
    }
}

fn load(tx: &impl ReadTransaction, key: &(NetworkId, String)) -> Result<Failures> {
    let row = tx.get(FAILURES, key)?;
    Ok(row.map(|row| row.value).unwrap_or_default())
}

/// Keep a failure in the transaction that acknowledges the event. Without a
/// position it is a click, which only the player can repeat.
pub fn record(
    tx: &mut WriteTx,
    network: NetworkId,
    part: &str,
    generation: u64,
    sequence: Option<u64>,
) -> Result<()> {
    let key = (network, part.to_owned());
    if let Some(position) = sequence {
        return keep(tx, &key, position, generation, None, Timestamp::now()).map(drop);
    }
    let mut failures = load(tx, &key)?;
    if failures.direct.is_none_or(|last| last < generation) {
        failures.direct = Some(generation);
        failures.save(tx, &key)?;
    }
    Ok(())
}

/// Keep a failed event with the deliveries that are still missing. It never
/// holds up a later event. Whatever failed too long or no longer fits on the
/// list is given up and counted. The answer says whether this event stays.
pub fn keep(
    tx: &mut WriteTx,
    part: &(NetworkId, String),
    position: u64,
    generation: u64,
    missing: Option<&Missing>,
    now: Timestamp,
) -> Result<bool> {
    let mut failures = load(tx, part)?;
    let last = failures.queued.get(&position).copied();
    let row = (part.clone(), position);
    let failed = tx.get(MISSING, &row)?.map(|row| row.value);
    let since = failed.as_ref().map_or(now, |failed| failed.since);
    let tries = failed.map_or(0, |failed| failed.tries).saturating_add(1);
    let age = now.duration_since(since).unwrap_or_default();
    if tries >= FEWEST_TRIES && age >= LONGEST {
        failures.queued.remove(&position);
        failures.given_up += 1;
        tx.delete(MISSING, &row, None)?;
        failures.save(tx, part)?;
        return Ok(false);
    }
    while last.is_none()
        && failures.queued.len() >= MAX_PENDING
        && let Some((oldest, _)) = failures.queued.pop_first()
    {
        failures.given_up += 1;
        tx.delete(MISSING, &(part.clone(), oldest), None)?;
    }
    let generation = last.map_or(generation, |last| last.max(generation));
    failures.queued.insert(position, generation);
    let failed = Failed {
        since,
        tries,
        missing: missing.map(|missing| missing.names.clone()),
        recipes: missing.map_or_else(BTreeSet::new, |missing| missing.recipes.clone()),
    };
    tx.put(MISSING, &row, &failed, None)?;
    failures.save(tx, part)?;
    Ok(true)
}

/// Count an event or an alarm as given up, because an update took away the
/// recipe that heard it. Other recipes can still wait for the event.
pub fn lose(tx: &mut WriteTx, part: &(NetworkId, String)) -> Result<()> {
    let mut failures = load(tx, part)?;
    failures.given_up += 1;
    failures.save(tx, part)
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
    let mut failures = load(tx, &key)?;
    if failures
        .generation(sequence)
        .is_none_or(|last| last > generation)
    {
        return Ok(());
    }
    if let Some(position) = sequence {
        failures.queued.remove(&position);
        tx.delete(MISSING, &(key.clone(), position), None)?;
    } else {
        failures.direct = None;
    }
    failures.save(tx, &key)
}

/// Forget what a part has lost or left out, because it has another version
/// or somebody has seen it. Whatever waits for another try stays.
pub fn forget(tx: &mut WriteTx, network: NetworkId, part: &str) -> Result<()> {
    let key = (network, part.to_owned());
    let Failures {
        queued,
        direct,
        given_up,
        lists,
    } = load(tx, &key)?;
    if direct.is_some() || given_up > 0 || lists != Lists::default() {
        let waiting = Failures {
            queued,
            ..Default::default()
        };
        waiting.save(tx, &key)?;
    }
    Ok(())
}

/// Keep what a list had to do without. Many players read it, and the next one
/// can miss something else or nothing. So this only ever adds to the note,
/// and a list costs a commit only when there is something new to say.
pub fn listed(store: &Store, network: NetworkId, part: &str, lists: Lists) -> Result<()> {
    let key = (network, part.to_owned());
    let known = store.read(|tx| Ok(load(tx, &key)?.lists))?;
    if lists.and(known) == known {
        return Ok(());
    }
    store.write(|tx| {
        let mut failures = load(tx, &key)?;
        failures.lists = lists.and(failures.lists);
        failures.save(tx, &key)
    })
}

/// Keep whether the last click on each part worked. Most end like the one
/// before. Then nothing changes and the click costs no second commit.
pub fn clicked(
    store: &Store,
    network: NetworkId,
    generation: u64,
    outcomes: &[(String, bool)],
) -> Result<()> {
    let news = store.read(|tx| {
        for (part, success) in outcomes {
            let noted = load(tx, &(network, part.clone()))?.direct;
            let same = match noted {
                Some(last) => !success && last >= generation,
                None => *success,
            };
            if !same {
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
    let failures = load(tx, &(network, part.to_owned()))?;
    Ok(Health {
        waiting: failures.queued.len() + super::clock::failed(tx, network, part)?,
        given_up: failures.given_up,
        click: failures.direct.is_some(),
        lists: failures.lists,
    })
}

/// Whether anything of this part did not work.
pub fn failed(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<bool> {
    Ok(health(tx, network, part)? != Health::default())
}

/// The failed events of a part in outbox order. The worker keeps the times
/// of the next tries itself. A part that is off or removed keeps its list
/// with its other data.
pub fn positions(tx: &impl ReadTransaction, network: NetworkId, part: &str) -> Result<Vec<u64>> {
    let failures = load(tx, &(network, part.to_owned()))?;
    Ok(failures.queued.into_keys().collect())
}

/// Who still misses this event. The outer option is empty when it is no
/// longer on the list, the inner one when nobody was served yet.
pub fn missing(
    tx: &impl ReadTransaction,
    part: &(NetworkId, String),
    position: u64,
) -> Result<Option<Option<Missing>>> {
    if !load(tx, part)?.queued.contains_key(&position) {
        return Ok(None);
    }
    let row = tx.get(MISSING, &(part.clone(), position))?;
    Ok(Some(row.and_then(|row| {
        let recipes = row.value.recipes;
        row.value.missing.map(|names| Missing { names, recipes })
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_store::Error;
    use serde_json::json;

    #[test]
    fn a_click_that_ends_like_the_one_before_costs_no_commit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let click = |success| clicked(&store, network, 1, &[("demo.first".into(), success)]);
        let failed = || store.read(|tx| failed(tx, network, "demo.first"));
        let on_disk = || std::fs::read(dir.path().join(atoll_store::DATABASE));
        for success in [false, true, false] {
            click(success)?;
            assert_eq!(failed()?, !success);
            let before = on_disk()?;
            click(success)?;
            assert!(on_disk()? == before, "nothing has changed");
        }
        Ok(())
    }

    #[test]
    fn what_a_list_leaves_out_is_noted_once_until_it_is_forgotten() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let on_disk = || std::fs::read(dir.path().join(atoll_store::DATABASE));
        let list = |lists| listed(&store, network, "demo.first", lists);
        let noted = || store.read(|tx| Ok(health(tx, network, "demo.first")?.lists));
        let pictures = Lists {
            pictures: true,
            ..Default::default()
        };
        let before = on_disk()?;
        list(Lists::default())?;
        assert!(on_disk()? == before, "there is nothing to say");
        list(pictures)?;
        assert_eq!(noted()?, pictures);
        let before = on_disk()?;
        for lists in [pictures, Lists::default()] {
            list(lists)?;
            assert_eq!(noted()?, pictures);
        }
        assert!(on_disk()? == before, "the owner knows that already");
        let entries = Lists {
            entries: true,
            ..Default::default()
        };
        list(entries)?;
        assert_eq!(noted()?, entries.and(pictures));
        store.write(|tx| {
            record(tx, network, "demo.first", 1, None)?;
            record(tx, network, "demo.first", 1, Some(4))?;
            forget(tx, network, "demo.first")?;
            let waiting = Health {
                waiting: 1,
                ..Default::default()
            };
            assert_eq!(health(tx, network, "demo.first")?, waiting);
            Ok(())
        })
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
        assert_eq!(
            store.read(|tx| positions(tx, network, "demo.first"))?,
            [9, 12]
        );
        assert_eq!(store.read(|tx| positions(tx, network, "demo.second"))?, [9]);
        store.write(|tx| {
            record(tx, network, "demo.first", 3, Some(9))?;
            clear(tx, network, "demo.first", 2, Some(9))?;
            assert_eq!(positions(tx, network, "demo.first")?, [9, 12]);
            clear(tx, network, "demo.first", 4, Some(9))?;
            assert_eq!(positions(tx, network, "demo.first")?, [12]);
            assert_eq!(positions(tx, network, "demo.second")?, [9]);
            clear(tx, network, "demo.first", 4, Some(12))?;
            assert!(positions(tx, network, "demo.first")?.is_empty());
            let click = Health {
                click: true,
                ..Default::default()
            };
            assert_eq!(health(tx, network, "demo.first")?, click);
            clear(tx, network, "demo.first", 4, None)?;
            assert!(!failed(tx, network, "demo.first")?);
            assert_eq!(positions(tx, other, "demo.first")?, [7]);
            Ok(())
        })
    }

    #[test]
    fn a_full_list_gives_up_its_oldest_event_and_never_the_new_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let last = MAX_PENDING as u64;
        let health = |part: &str| store.read(|tx| health(tx, network, part));
        store.write(|tx| {
            for id in 1..=last {
                record(tx, network, "demo.full", 1, Some(id))?;
            }
            // Another try of an event on the list needs no room.
            record(tx, network, "demo.full", 2, Some(1))?;
            record(tx, network, "demo.other", 2, Some(last + 1))
        })?;
        let mut full = Health {
            waiting: MAX_PENDING,
            ..Default::default()
        };
        assert_eq!(health("demo.full")?, full);
        let rollback: Result<()> = store.write(|tx| {
            record(tx, network, "demo.full", 2, Some(last + 1))?;
            Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
        });
        assert!(rollback.is_err());
        assert_eq!(health("demo.full")?, full);

        store.write(|tx| record(tx, network, "demo.full", 2, Some(last + 1)))?;
        full.given_up = 1;
        assert_eq!(health("demo.full")?, full);
        assert_eq!(health("demo.other")?.given_up, 0);
        let part = (network, "demo.full".to_owned());
        store.write(|tx| {
            let left = positions(tx, network, "demo.full")?;
            assert_eq!(left, (2..=last + 1).collect::<Vec<_>>());
            assert_eq!(missing(tx, &part, 1)?, None);
            assert_eq!(missing(tx, &part, 2)?, Some(None));
            for id in left {
                clear(tx, network, "demo.full", 2, Some(id))?;
            }
            // Nothing waits, and yet somebody has to know what was lost.
            assert!(failed(tx, network, "demo.full")?);
            forget(tx, network, "demo.full")?;
            assert!(!failed(tx, network, "demo.full")?);
            Ok(())
        })
    }

    #[test]
    fn an_event_keeps_who_is_missing_and_is_given_up_after_days_of_tries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let part = (network, "demo.first".to_owned());
        let start = Timestamp::now();
        let late = start.checked_add(LONGEST).unwrap();
        let names = |names: &[&str]| Missing {
            names: names.iter().map(|n| BlobId::digest(n.as_bytes())).collect(),
            recipes: BTreeSet::from(["demo.greet".to_owned()]),
        };
        let fail = |left: Option<&Missing>, at| store.write(|tx| keep(tx, &part, 5, 1, left, at));
        let left = || store.read(|tx| missing(tx, &part, 5));

        assert!(fail(None, start)?);
        assert_eq!(left()?, Some(None));
        assert!(fail(Some(&names(&["ada", "bob"])), start)?);
        assert_eq!(left()?, Some(Some(names(&["ada", "bob"]))));
        // The network was off for days. That is no reason to give up.
        assert!(fail(Some(&names(&["bob"])), late)?);
        assert_eq!(left()?, Some(Some(names(&["bob"]))));
        for _ in 3..FEWEST_TRIES - 1 {
            assert!(fail(Some(&names(&["bob"])), start)?);
        }
        assert_eq!(
            store.read(|tx| health(tx, network, "demo.first"))?.waiting,
            1
        );
        assert!(!fail(Some(&names(&["bob"])), late)?);
        assert_eq!(left()?, None);
        let over = Health {
            given_up: 1,
            ..Default::default()
        };
        assert_eq!(store.read(|tx| health(tx, network, "demo.first"))?, over);
        Ok(())
    }

    // Rows from before this list knew who is missing.
    #[test]
    fn a_list_of_an_earlier_version_is_still_worked_off() -> Result<()> {
        let row: Failures = serde_json::from_str(r#"{"queued":{"7":2},"direct":null}"#)?;
        assert_eq!((row.queued[&7], row.given_up), (2, 0));
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let part = (NetworkId::generate(), "demo.first".to_owned());
        store.write(|tx| {
            row.save(tx, &part)?;
            assert_eq!(missing(tx, &part, 7)?, Some(None));
            // The names came before the recipes.
            let name = BlobId::digest(b"ada");
            let earlier = json!({"since":Timestamp::now(), "tries":1, "missing":[name]});
            let earlier: Failed = serde_json::from_value(earlier)?;
            tx.put(MISSING, &(part.clone(), 7), &earlier, None)?;
            let known = Missing {
                names: HashSet::from([name]),
                ..Default::default()
            };
            assert_eq!(missing(tx, &part, 7)?, Some(Some(known)));
            clear(tx, part.0, &part.1, 2, Some(7))?;
            assert!(!failed(tx, part.0, &part.1)?);
            Ok(())
        })
    }
}
