//! Alarms that a part has set, and a recipe that is gone since an update.

use atoll_control::settlement::{
    clock::{self, Alarm},
    failures::Health,
};
use atoll_store::parts::{SETS, save};

use super::*;

const PART: &str = "trail.beacon_quests";

/// Set an alarm that is due and hold it as the clock hands it out.
fn set(store: &Store, network: NetworkId) -> Result<Alarm> {
    store.write(|tx| {
        clock::set(tx, network, PART, "restock", Some(0), "")?;
        Ok(Alarm {
            network,
            part: PART.into(),
            name: "restock".into(),
            at: 0,
            body: String::new(),
            id: format!("clock/{}", tx.outbox_tail()?),
            pins: None,
        })
    })
}

fn switch(store: &Store, network: NetworkId, enabled: bool) -> Result<()> {
    store.write(|tx| {
        let row = tx.get(SETS, &network)?.unwrap();
        let mut set = row.value;
        set.generation += 1;
        for part in set.parts.values_mut() {
            part.enabled = enabled;
        }
        save(tx, network, &set, row.version).map(drop)
    })
}

#[tokio::test]
async fn an_alarm_that_no_recipe_hears_any_more_is_given_up_and_counted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = fixture::visitor(&store, network)?;
    // It has no recipe for alarms, like a part after such an update.
    Quest::install(&store, network, player, fixture::folder()).await?;
    let (host, _) = worker(&store, network);
    let alarm = set(&store, network)?;
    let left = || {
        store.read(|tx| {
            let pending = clock::pending(tx, network, PART)?;
            Ok((pending, failures::health(tx, network, PART)?))
        })
    };

    // While it is off, the next update can bring the recipe back.
    switch(&store, network, false)?;
    assert!(host.wake(&alarm).is_err());
    assert_eq!(left()?, (1, Health::default()));

    switch(&store, network, true)?;
    host.wake(&alarm)?;
    let lost = Health {
        given_up: 1,
        ..Default::default()
    };
    assert_eq!(left()?, (0, lost));
    assert!(host.wake(&alarm).is_err());
    assert_eq!(left()?, (0, lost));
    Ok(())
}
