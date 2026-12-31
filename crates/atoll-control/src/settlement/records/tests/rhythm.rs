//! An entry that starts over every day. The clock of the network is moved
//! around midnight, and every part of the settlement reads the same clock.

use std::slice;

use atoll_kraken::builtin::Reward;

use super::*;
use crate::{
    calendar::{look_ahead, set_time_zone},
    settlement::ledger::{self, Ledger},
};

const DAY: u64 = 86_400;

struct Garden {
    store: Store,
    network: NetworkId,
    player: PlayerRef,
    pins: Pins,
    /// A midnight in UTC that is more than a day away, in seconds.
    midnight: u64,
    _dir: tempfile::TempDir,
}

fn seconds(at: Timestamp) -> u64 {
    at.into_jiff().as_second().try_into().unwrap()
}

impl Garden {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let pins = publish(&store, network)?;
        store.write(|tx| Ok(set_time_zone(tx, network, "UTC")?))?;
        Ok(Self {
            store,
            network,
            player: PlayerRef::generate(),
            pins,
            midnight: (seconds(Timestamp::now()) / DAY + 2) * DAY,
            _dir: dir,
        })
    }

    /// Set the clock to some seconds before or after that midnight.
    fn clock(&self, store: &Store, offset: i64) -> Result<()> {
        let at = self.midnight.checked_add_signed(offset).unwrap();
        let ahead = Duration::from_secs(at - seconds(Timestamp::now()));
        store.write(|tx| look_ahead(tx, self.network, ahead))
    }

    fn visits(&self) -> State {
        let columns = [("plot", KeyKind::Entry), ("player", KeyKind::Player)];
        let state = state(self.network, "garden.visits", &columns, &[]);
        state
            .paced(Pace::Day)
            .kept_while("/phase".into(), json!("ready"))
    }

    fn get(&self, store: &Store, state: &State) -> Result<Row> {
        let key = json!({"plot":self.pins.root.id, "player":self.player});
        store.read(|tx| state.get(tx, &key))
    }

    /// Save a phase as a service does after a click, and return the row.
    fn save(&self, store: &Store, state: &State, phase: Option<&str>) -> Result<Row> {
        let row = self.get(store, state)?;
        let value = phase.map(|phase| json!({"phase":phase}));
        let now = Timestamp::now();
        store.write(|tx| state.change(tx, &row, value, Some(&self.pins), now))?;
        self.get(store, state)
    }

    fn pay(&self, store: &Store, enrolment: &str) -> Result<usize> {
        let reward = json!({"grants":[
            {"kind":"currency","currency":"garden:seeds","amount":5}]});
        let reward: Reward = serde_json::from_value(reward).unwrap();
        let player = self.player.to_string();
        store.write(|tx| {
            let mut ledger = Ledger::new(self.network, "garden.team", 100, 1);
            let paid = ledger.pay(tx, enrolment, "/reward", &player, &reward)?;
            Ok(paid.len())
        })
    }

    fn seeds(&self, store: &Store) -> Result<u64> {
        let account = ledger::Account {
            owner: ledger::Owner::Player(self.player.to_string()),
            currency: "garden:seeds".into(),
        };
        store.read(|tx| Ok(ledger::balance(tx, self.network, &account)?.amount))
    }

    fn taken_up(&self) -> Result<Vec<Pins>> {
        self.store
            .read(|tx| enrolments(tx, self.network, self.player))
    }
}

#[test]
fn a_day_is_over_at_midnight_and_a_clock_that_goes_back_starts_no_other() -> Result<()> {
    let garden = Garden::new()?;
    let (store, visits) = (&garden.store, garden.visits());
    garden.clock(store, -60)?;
    let first = garden.save(store, &visits, Some("active"))?;
    assert_eq!(first.pins.as_ref(), Some(&garden.pins));
    assert_eq!(garden.taken_up()?, slice::from_ref(&garden.pins));

    // Somebody looks one minute before midnight and answers after it.
    garden.clock(store, 60)?;
    let late = store.read(|tx| first.recheck(tx));
    assert!(matches!(late, Err(Error::Conflict { .. })));
    let gone = garden.get(store, &visits)?;
    assert_eq!((&gone.value, &gone.pins), (&None, &None));
    assert!(garden.taken_up()?.is_empty());
    let heard = store.read(|tx| enrolled(tx, garden.network, garden.player, u64::MAX))?;
    assert!(heard.is_empty(), "a round must not count for yesterday");

    let second = garden.save(store, &visits, Some("active"))?;
    assert_ne!(second.enrolment, first.enrolment);
    // The network moves to a machine whose clock is still before midnight.
    garden.clock(store, -30)?;
    let same = garden.get(store, &visits)?;
    assert_eq!(same.enrolment, second.enrolment);
    assert_eq!(same.value, second.value);
    let done = garden.save(store, &visits, Some("done"))?;
    assert_eq!(done.enrolment, second.enrolment);
    garden.clock(store, 120)?;
    assert_eq!(garden.get(store, &visits)?.value, done.value);
    garden.clock(store, DAY as i64 + 1)?;
    assert_eq!(garden.get(store, &visits)?.value, None);
    Ok(())
}

#[test]
fn a_reward_that_waits_outlives_its_day_and_is_paid_once_for_each() -> Result<()> {
    let garden = Garden::new()?;
    let (store, visits) = (&garden.store, garden.visits());
    let columns = [("plot", KeyKind::Entry), ("player", KeyKind::Player)];
    let notes = state(garden.network, "garden.notes", &columns, &[]).paced(Pace::Day);
    garden.clock(store, -60)?;
    let first = garden.save(store, &visits, Some("ready"))?;
    // Another record about the same entry shares its day.
    let note = garden.save(store, &notes, Some("watered"))?;
    assert_eq!(note.enrolment, first.enrolment);

    garden.clock(store, 3 * DAY as i64)?;
    assert_eq!(garden.get(store, &visits)?.enrolment, first.enrolment);
    assert_eq!(garden.get(store, &notes)?.value, note.value);
    assert_eq!(garden.taken_up()?, slice::from_ref(&garden.pins));
    assert_eq!(garden.pay(store, &first.enrolment)?, 1);
    let collected = garden.save(store, &visits, Some("done"))?;
    assert_eq!(collected.value, None, "nothing waits any more");
    assert_eq!(garden.get(store, &notes)?.value, None);
    assert!(garden.taken_up()?.is_empty());

    // The new day has its own reward. Staff who let the player start over
    // within it open no second one.
    let second = garden.save(store, &visits, Some("ready"))?;
    assert_eq!(garden.pay(store, &second.enrolment)?, 1);
    garden.save(store, &visits, None)?;
    let again = garden.save(store, &visits, Some("ready"))?;
    assert_eq!(again.enrolment, second.enrolment);
    assert_eq!(garden.pay(store, &again.enrolment)?, 0);
    assert_eq!(garden.seeds(store)?, 10);

    // A note of an earlier day is no obstacle to the retention.
    garden.save(store, &notes, Some("watered"))?;
    store.write(|tx| erase(tx, garden.network, garden.player))?;
    assert!(garden.taken_up()?.is_empty());
    Ok(())
}

#[test]
fn a_restored_backup_goes_on_with_the_day_it_was_made_on() -> Result<()> {
    let garden = Garden::new()?;
    let visits = garden.visits();
    garden.clock(&garden.store, -3600)?;
    let before = garden.save(&garden.store, &visits, Some("ready"))?;
    let mut copy = Vec::new();
    garden.store.export_snapshot(&mut copy)?;
    assert_eq!(garden.pay(&garden.store, &before.enrolment)?, 1);
    garden.save(&garden.store, &visits, Some("done"))?;

    let dir = tempfile::tempdir()?;
    let (restored, _) = Store::import_snapshot(dir.path(), copy.as_slice())?;
    // On the same day the reward waits again, and it is paid once.
    let row = garden.get(&restored, &visits)?;
    assert_eq!(
        (&row.value, &row.enrolment),
        (&before.value, &before.enrolment)
    );
    assert_eq!(garden.pay(&restored, &row.enrolment)?, 1);
    assert_eq!(garden.pay(&restored, &row.enrolment)?, 0);
    assert_eq!(garden.seeds(&restored)?, 5);
    garden.save(&restored, &visits, Some("done"))?;
    // Days later nothing of it is left, and the player starts anew.
    garden.clock(&restored, 5 * DAY as i64)?;
    assert_eq!(garden.get(&restored, &visits)?.value, None);
    let later = garden.save(&restored, &visits, Some("ready"))?;
    assert_ne!(later.enrolment, before.enrolment);
    Ok(())
}

#[test]
fn what_happens_once_never_ends_and_is_stored_as_before() -> Result<()> {
    let garden = Garden::new()?;
    let store = &garden.store;
    let once = garden.visits().paced(Pace::Once);
    garden.clock(store, -60)?;
    let row = garden.save(store, &once, Some("active"))?;
    let root = garden.pins.root.id;
    let id = digest(&("enrolment", garden.network, garden.player, root))?;
    assert_eq!(row.enrolment, id.to_string());
    let saved = store.read(|tx| tx.get(RECORDS, &row.address))?;
    let saved = serde_json::to_value(saved.unwrap().value)?;
    assert!(saved.get("period").is_none(), "{saved}");

    garden.clock(store, 400 * DAY as i64)?;
    assert_eq!(garden.get(store, &once)?.value, row.value);
    // The entry can be changed to every day. Whoever has it keeps it.
    let daily = garden.save(store, &garden.visits(), Some("done"))?;
    assert_eq!(daily.enrolment, row.enrolment);
    garden.clock(store, 800 * DAY as i64)?;
    assert_eq!(garden.get(store, &garden.visits())?.value, daily.value);
    Ok(())
}

#[test]
fn an_overview_leaves_out_the_players_of_yesterday() -> Result<()> {
    let garden = Garden::new()?;
    let (store, visits) = (&garden.store, garden.visits());
    let take_up = |count: usize| -> Result<BTreeSet<PlayerRef>> {
        (0..count)
            .map(|_| {
                let player = PlayerRef::generate();
                let key = json!({"plot":garden.pins.root.id, "player":player});
                store.write(|tx| {
                    let row = visits.get(tx, &key)?;
                    let value = Some(json!({"phase":"active"}));
                    visits.change(tx, &row, value, Some(&garden.pins), Timestamp::now())
                })?;
                Ok(player)
            })
            .collect()
    };
    garden.clock(store, -60)?;
    take_up(6)?;
    garden.clock(store, 60)?;
    let today = take_up(3)?;
    let mut seen = BTreeSet::new();
    let mut cursor = None;
    loop {
        let prefix = json!({"plot":garden.pins.root.id});
        let page = store.read(|tx| visits.page(tx, &prefix, 1, cursor.as_deref()))?;
        for row in &page.rows {
            let player = row.key["player"].as_str().unwrap();
            assert!(seen.insert(player.parse().unwrap()));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, today);
    Ok(())
}

#[test]
fn a_count_of_the_entry_itself_starts_anew_with_the_day() -> Result<()> {
    let garden = Garden::new()?;
    let store = &garden.store;
    let numbers = state(
        garden.network,
        "garden.numbers",
        &[("plot", KeyKind::Entry)],
        &[],
    );
    let numbers = numbers.paced(Pace::Day);
    let key = json!({"plot":garden.pins.root.id});
    let count = || -> Result<Option<Value>> { Ok(store.read(|tx| numbers.get(tx, &key))?.value) };
    let add = |value: u64| {
        store.write(|tx| {
            let row = numbers.get(tx, &key)?;
            numbers.change(
                tx,
                &row,
                Some(json!(value)),
                Some(&garden.pins),
                Timestamp::now(),
            )
        })
    };
    garden.clock(store, -60)?;
    add(1)?;
    add(2)?;
    assert_eq!(count()?, Some(json!(2)));
    garden.clock(store, 60)?;
    assert_eq!(count()?, None);
    add(1)?;
    assert_eq!(count()?, Some(json!(1)));
    let page = store.read(|tx| numbers.page(tx, &json!({}), 256, None))?;
    assert_eq!(page.rows.len(), 1);
    Ok(())
}

#[test]
fn a_player_can_only_have_so_many_entries_under_way() -> Result<()> {
    let garden = Garden::new()?;
    let (store, visits) = (&garden.store, garden.visits());
    let running = || store.read(|tx| visits.tally(tx, garden.player, "/phase", &json!("active")));
    let none = running()?;
    assert_eq!(none.count, 0);
    garden.clock(store, -60)?;
    garden.save(store, &visits, Some("active"))?;
    let one = running()?;
    assert_eq!(one.count, 1);
    // Whoever decided with the number from before has to look again.
    let late = store.read(|tx| none.recheck(tx));
    assert!(matches!(late, Err(Error::Conflict { .. })));
    store.read(|tx| one.recheck(tx))?;
    garden.save(store, &visits, Some("ready"))?;
    assert_eq!(running()?.count, 0);
    garden.save(store, &visits, Some("active"))?;
    garden.clock(store, 60)?;
    assert_eq!(running()?.count, 0, "yesterday is over");
    let notes = state(
        garden.network,
        "garden.notes",
        &[("plot", KeyKind::Entry)],
        &[],
    );
    let wrong = store.read(|tx| notes.tally(tx, garden.player, "/phase", &json!("active")));
    assert!(wrong.is_err());
    Ok(())
}
