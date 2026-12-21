//! The SDK's standard-library example game (`skirmish`) played through the
//! real host: lifecycle, teams, kits, objectives, cooldowns, timers, stats
//! and the durable round result.

use std::{
    error::Error,
    fs,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use atoll_game_host::{
    Capability, GameHost, GameManifest, HostPolicy, KitSlot, MatchStatus, ProgressSink,
    RoundOutcome, RoundRecord, testing,
};
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// An in-memory store that can be told to refuse writes.
#[derive(Default)]
struct Store {
    records: Mutex<Vec<RoundRecord>>,
    down: AtomicBool,
}

impl Store {
    fn records(&self) -> Vec<RoundRecord> {
        self.records
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ProgressSink for Store {
    fn commit(&self, record: &RoundRecord) -> std::result::Result<(), String> {
        if self.down.load(Ordering::Relaxed) {
            return Err("store unavailable".into());
        }
        let mut records = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        // Idempotent per key, as the trait requires.
        if !records.iter().any(|known| known.key() == record.key()) {
            records.push(record.clone());
        }
        Ok(())
    }
}

fn skirmish() -> Result<Vec<u8>> {
    let fixtures = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    Ok(fs::read(fixtures.skirmish)?)
}

fn manifest() -> GameManifest {
    [
        Capability::Messages,
        Capability::Timers,
        Capability::Scores,
        Capability::Kits,
        Capability::Stats,
        Capability::Results,
    ]
    .into_iter()
    .fold(
        GameManifest::new("skirmish", "1"),
        GameManifest::with_capability,
    )
    .with_setting("target", "2")
    .with_setting("cooldown", "5")
    .with_setting("warmup", "2")
    .with_setting(
        "kit.red",
        "sword=minecraft:iron_sword@0, food=minecraft:bread*4@8",
    )
    .with_setting("kit.blue", "bow=minecraft:bow@0, arrows=minecraft:arrow*16")
}

/// Assert that `expected` appears in `log` in this order, other lines between.
fn in_order(log: &[String], expected: &[&str]) {
    let mut lines = log.iter();
    for want in expected {
        assert!(
            lines.any(|line| line.starts_with(want)),
            "missing {want:?} in order in {log:#?}"
        );
    }
}

#[test]
fn skirmish_plays_a_full_round_through_the_host() -> Result {
    let bytes = skirmish()?;
    let store = Arc::new(Store::default());
    let host = GameHost::new(HostPolicy::default())?.with_progress(store.clone());
    host.activate(manifest(), &bytes)?;
    let mut game = host.create_match(3, 99, "skirmish")?;

    let players: Vec<(Uuid, u32)> = (1..=4)
        .map(|n| {
            let uuid = Uuid::from_u128(n);
            game.player_joined(uuid, &format!("P{n}"))
                .map(|h| (uuid, h))
        })
        .collect::<Option<_>>()
        .ok_or("join refused")?;
    game.start_round();

    // Teams are formed and every player carries their team's kit.
    let team = |uuid: Uuid| game.loadout(uuid).map(|loadout| loadout.kit.clone());
    let red: Vec<(Uuid, u32)> = players
        .iter()
        .copied()
        .filter(|(uuid, _)| team(*uuid).as_deref() == Some("red"))
        .collect();
    let blue: Vec<(Uuid, u32)> = players
        .iter()
        .copied()
        .filter(|(uuid, _)| team(*uuid).as_deref() == Some("blue"))
        .collect();
    assert_eq!((red.len(), blue.len()), (2, 2), "balanced teams");
    assert_eq!(
        game.loadout(red[0].0).map(|l| l.slots.clone()),
        Some(vec![
            KitSlot {
                slot: 0,
                item: "minecraft:iron_sword".into(),
                count: 1
            },
            KitSlot {
                slot: 8,
                item: "minecraft:bread".into(),
                count: 4
            },
        ])
    );
    assert_eq!(
        game.loadout(blue[0].0).map(|l| l.slots[1].slot),
        Some(1),
        "an entry without a slot takes the first free one"
    );

    let hit = |game: &mut atoll_game_host::GameMatch, a: u32, b: u32| {
        game.signal("hit", &format!("{a} {b}"));
    };
    hit(&mut game, red[0].1, blue[0].1);
    // The warm-up timer fires on tick 2.
    game.tick();
    game.tick();
    hit(&mut game, red[0].1, red[1].1);
    hit(&mut game, red[0].1, blue[0].1);
    hit(&mut game, red[0].1, blue[1].1);
    game.tick();
    hit(&mut game, red[1].1, blue[0].1);

    let log = game.log();
    let (r0, r1) = (red[0].1, red[1].1);
    in_order(
        &log,
        &[
            "created",
            "joined 1",
            "joined 4",
            "round 1 started",
            "team red",
            "team blue",
            "hit before the fight",
            "fight",
            &format!("friendly fire {r0} on {r1} denied"),
            &format!("point {r0} team red total 1"),
            &format!("cooldown {r0} 5"),
            &format!("point {r1} team red total 2"),
            "result red",
            "round 1 ended finished",
        ],
    );
    assert!(!game.round_active(), "the objective finished the round");
    assert_eq!(game.status(), &MatchStatus::Running);
    assert!(game.refusals().is_empty(), "{:?}", game.refusals());

    // Scores and stats went through the host.
    let (red0, red1, blue0) = (red[0].0, red[1].0, blue[0].0);
    assert_eq!(game.scores().get(&("points".into(), red0)), Some(&1));
    assert_eq!(game.scores().get(&("points".into(), red1)), Some(&1));
    assert_eq!(game.stats().get(&(red0, "hits".into())), Some(&1));
    assert_eq!(game.stats().get(&(blue0, "hits_taken".into())), Some(&2));

    // One sealed record with the result and the round's statistics.
    assert_eq!(game.unsettled().count(), 0);
    let records = store.records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(
        (record.match_id, record.round, record.outcome),
        (3, 1, RoundOutcome::Finished)
    );
    assert_eq!(record.digest, game.build().digest());
    let result = record.result.as_ref().ok_or("no result")?;
    assert_eq!(result.winner.as_deref(), Some("red"));
    assert_eq!(result.summary, "target: red");
    let mut placed: Vec<_> = result
        .placements
        .iter()
        .map(|p| (p.player, p.rank, p.score))
        .collect();
    placed.sort();
    let mut expected = vec![(red0, 1, 1), (red1, 1, 1)];
    expected.sort();
    assert_eq!(placed, expected);
    assert_eq!(record.stats[&red0]["hits"], 1);
    assert_eq!(record.stats[&blue0]["hits_taken"], 2);

    // A player who leaves loses their loadout.
    game.player_left(red0);
    assert!(game.loadout(red0).is_none());
    game.close();
    assert_eq!(store.records().len(), 1, "no round was active at close");
    Ok(())
}

#[test]
fn an_unavailable_store_keeps_sealed_rounds_until_retry() -> Result {
    let bytes = skirmish()?;
    let store = Arc::new(Store::default());
    let host = GameHost::new(HostPolicy::default())?.with_progress(store.clone());
    host.activate(manifest(), &bytes)?;
    let mut game = host.create_match(4, 1, "skirmish")?;
    game.player_joined(Uuid::from_u128(1), "Solo");
    store.down.store(true, Ordering::Relaxed);
    game.start_round();
    game.end_round(RoundOutcome::Aborted);
    let unsettled: Vec<_> = game.unsettled().cloned().collect();
    assert_eq!(unsettled.len(), 1);
    assert_eq!(unsettled[0].outcome, RoundOutcome::Aborted);
    assert_eq!(
        unsettled[0].result, None,
        "an aborted round needs no winner"
    );
    assert!(store.records().is_empty());

    store.down.store(false, Ordering::Relaxed);
    assert_eq!(game.retry_settlement(), 0);
    assert_eq!(game.retry_settlement(), 0, "a second retry writes nothing");
    assert_eq!(store.records(), unsettled);
    Ok(())
}

#[test]
fn progress_without_its_capability_is_refused() -> Result {
    let bytes = skirmish()?;
    let host = GameHost::new(HostPolicy::default())?;
    let mut limited = manifest();
    limited.capabilities.remove(&Capability::Results);
    limited.capabilities.remove(&Capability::Stats);
    limited.capabilities.remove(&Capability::Kits);
    host.activate(limited, &bytes)?;
    let mut game = host.create_match(5, 7, "skirmish")?;
    let a = game.player_joined(Uuid::from_u128(1), "A").ok_or("join")?;
    let b = game.player_joined(Uuid::from_u128(2), "B").ok_or("join")?;
    game.start_round();
    game.tick();
    game.tick();
    game.signal("hit", &format!("{a} {b}"));
    game.tick();
    game.signal("hit", &format!("{b} {a}"));
    for _ in 0..5 {
        game.tick();
    }
    game.signal("hit", &format!("{a} {b}"));
    let log = game.log();
    in_order(
        &log,
        &[
            "kit refused",
            "stat refused: denied",
            "result refused: denied",
        ],
    );
    assert!(game.stats().is_empty());
    assert!(game.loadout(Uuid::from_u128(1)).is_none());
    let records = game.take_unsettled();
    assert_eq!(
        records.len(),
        1,
        "without a sink the record waits in the outbox"
    );
    assert_eq!(records[0].result, None);
    assert!(records[0].stats.is_empty());
    Ok(())
}
