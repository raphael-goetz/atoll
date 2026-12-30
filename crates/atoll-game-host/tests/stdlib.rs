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
    Capability, Effect, GameHost, GameManifest, GameMatch, HostPolicy, KitSlot, MatchStatus,
    ProgressSink, RoundOutcome, RoundRecord, testing,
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

#[test]
fn retry_preserves_every_round_in_a_long_outage() -> Result {
    let store = Arc::new(Store::default());
    store.down.store(true, Ordering::Relaxed);
    let host = GameHost::new(HostPolicy::default())?.with_progress(store.clone());
    host.activate(manifest(), &skirmish()?)?;
    let mut game = host.create_match(4, 1, "skirmish")?;
    let limit = atoll_game_host::MAX_PENDING_ROUNDS;
    assert!(limit >= 65);
    for _ in 0..limit {
        assert!(game.start_round());
        game.end_round(RoundOutcome::Finished);
    }
    assert!(!game.start_round());
    assert!(!game.round_active());
    store.down.store(false, Ordering::Relaxed);
    assert_eq!(game.retry_settlement(), 0);
    let rounds: Vec<_> = store.records().iter().map(|record| record.round).collect();
    assert_eq!(rounds, (1..=u32::try_from(limit)?).collect::<Vec<_>>());
    assert!(game.start_round());
    Ok(())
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
fn team_blue_can_win_while_a_player_named_blue_is_present_or_leaving() -> Result {
    let host = GameHost::new(HostPolicy::default())?;
    host.activate(manifest().with_setting("target", "1"), &skirmish()?)?;
    for leaving in [false, true] {
        let mut game = host.create_match(1, 1, "skirmish")?;
        let one = Uuid::from_u128(1);
        let two = Uuid::from_u128(2);
        let namesake = Uuid::from_u128(3);
        let a = game.player_joined(one, "One").ok_or("join")?;
        let b = game.player_joined(two, "Two").ok_or("join")?;
        assert!(game.start_round());
        let (blue, red) = if game.loadout(one).ok_or("kit")?.kit == "blue" {
            (a, b)
        } else {
            (b, a)
        };
        game.tick();
        game.tick();
        game.player_joined(namesake, "Blue").ok_or("join")?;
        game.begin_sample();
        if leaving {
            game.player_left(namesake);
        }
        game.signal("hit", &format!("{blue} {red}"));
        assert!(game.finish_sample(true));
        let record = game.take_unsettled().pop().ok_or("round")?;
        let result = record.result.ok_or("team result")?;
        assert_eq!(result.winner.as_deref(), Some("blue"));
        assert_eq!(result.winner_player, None);
    }
    Ok(())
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

#[test]
fn capture_records_the_winner_after_a_scorer_leaves() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let manifest = [
        Capability::Messages,
        Capability::Teleport,
        Capability::Scores,
        Capability::Kits,
        Capability::Stats,
        Capability::Results,
        Capability::Positions,
    ]
    .into_iter()
    .fold(
        GameManifest::new("capture", "1"),
        GameManifest::with_capability,
    )
    .with_setting("zone", "5 140 -3 8 160 4")
    .with_setting("base.red", "0.5 150 0.5")
    .with_setting("base.blue", "12.5 150 8.5")
    .with_setting("kit.red", "sword=minecraft:iron_sword@0")
    .with_setting("kit.blue", "bow=minecraft:bow@0")
    .with_setting("target", "2")
    .with_setting("interval", "1");
    let host = GameHost::new(HostPolicy::default())?;
    host.activate(manifest, &fs::read(guests.capture)?)?;
    let mut game = host.create_match(1, 1, "capture")?;
    let (gone, remaining) = (Uuid::from_u128(1), Uuid::from_u128(2));
    game.player_joined(gone, "One").ok_or("first join")?;
    game.player_joined(remaining, "Two").ok_or("second join")?;
    assert!(game.start_round());
    let team = game.loadout(remaining).ok_or("missing kit")?.kit.clone();
    let hill = [6.5, 150.0, 0.5];
    game.set_position(gone, hill);
    game.tick();
    assert_eq!(game.stats()[&(gone, "captures".into())], 1);
    game.player_left(gone);
    game.set_position(remaining, hill);
    game.tick();
    game.tick();

    let record = game.take_unsettled().pop().ok_or("missing round")?;
    assert_eq!(record.outcome, RoundOutcome::Finished);
    assert_eq!(record.stats[&gone]["captures"], 1);
    let result = record.result.ok_or("missing result")?;
    assert_eq!(result.winner, Some(team));
    assert_eq!(result.placements.len(), 1);
    assert_eq!(result.placements[0].player, remaining);
    assert_eq!(result.placements[0].score, 2);
    Ok(())
}

/// A straight course: start around x 0, finish around x 10, no checkpoints.
fn parkour(runs: &str) -> Result<GameHost> {
    let bytes = fs::read(testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?.parkour)?;
    let mut manifest = [
        Capability::Messages,
        Capability::Teleport,
        Capability::Stats,
        Capability::Results,
        Capability::Positions,
    ]
    .into_iter()
    .fold(
        GameManifest::new("parkour", "1"),
        GameManifest::with_capability,
    );
    for (key, value) in [
        ("spawn", "0.5 150 0.5"),
        ("start", "-1 148 -1 2 160 2"),
        ("finish", "9 148 -1 11 160 2"),
        ("fall_y", "147"),
        ("runs", runs),
        ("progress", "0"),
    ] {
        manifest = manifest.with_setting(key, value);
    }
    let host = GameHost::new(HostPolicy::default())?;
    host.activate(manifest, &bytes)?;
    Ok(host)
}

#[test]
fn restarted_parkour_gets_its_full_time_limit() -> Result {
    let host = parkour("1")?;
    let mut game = host.create_match(1, 1, "parkour")?;
    game.player_joined(Uuid::from_u128(1), "P1");
    assert!(game.start_round());
    for _ in 0..5 {
        game.tick();
    }
    let next = game
        .build()
        .manifest()
        .clone()
        .with_setting("time_limit", "3");
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    host.stage_reload(next, &fs::read(guests.parkour)?)?
        .activate(Some(&mut game))?;
    assert_eq!(game.round(), 2);
    for active in [true, true, false] {
        game.tick();
        assert_eq!(game.round_active(), active);
    }
    assert_eq!(game.status(), &MatchStatus::Running);
    Ok(())
}

const START: [f64; 3] = [0.5, 150.0, 0.5];
const COURSE: [f64; 3] = [5.0, 150.0, 0.5];
const FINISH: [f64; 3] = [10.0, 150.0, 0.5];

/// Run the course once: `ticks` match ticks from start to finish.
fn run(game: &mut GameMatch, players: &[Uuid], ticks: usize) {
    let at = |game: &mut GameMatch, position| {
        for player in players {
            game.set_position(*player, position);
        }
        game.tick();
    };
    at(game, START);
    for _ in 0..ticks {
        at(game, COURSE);
    }
    at(game, FINISH);
}

#[test]
fn returning_finisher_keeps_their_place_and_run_count() -> Result {
    let host = parkour("2")?;
    let mut game = host.create_match(1, 1, "parkour")?;
    let [a, b] = [1, 2].map(Uuid::from_u128);
    game.player_joined(a, "P1");
    game.player_joined(b, "P2");
    assert!(game.start_round());
    run(&mut game, &[a], 5);
    run(&mut game, &[a], 7);
    game.player_left(a);
    game.player_joined(a, "P1");
    run(&mut game, &[b], 6);
    run(&mut game, &[b], 9);
    assert!(!game.round_active());
    let record = game.take_unsettled().pop().ok_or("no round")?;
    assert_eq!(record.stats[&a]["runs"], 2);
    let result = record.result.ok_or("no result")?;
    assert_eq!(result.winner_player, Some(a));
    assert_eq!(result.placements.len(), 2);
    assert!(game.start_round());
    game.tick();
    assert!(
        game.round_active(),
        "a new round starts with no completed runs"
    );
    Ok(())
}

#[test]
fn a_parkour_player_who_leaves_early_keeps_the_best_time() -> Result {
    let host = parkour("3")?;
    let mut game = host.create_match(1, 1, "parkour")?;
    let (runner, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
    game.player_joined(runner, "Runner");
    game.player_joined(other, "Other");
    game.start_round();
    run(&mut game, &[runner], 30);
    run(&mut game, &[runner], 12);
    run_slow_then_leave(&mut game, runner);
    assert!(game.round_active(), "the other player still runs");
    // Back in the same round, a slower run does not change the best time.
    game.player_joined(runner, "Runner");
    run(&mut game, &[runner], 20);
    game.player_left(runner);
    // The last player leaves too: the round ends with the time it holds.
    game.player_left(other);
    game.tick();
    assert!(!game.round_active());
    let records = game.take_unsettled();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, RoundOutcome::Finished);
    assert_eq!(records[0].stats[&runner]["best_ticks"], 12);
    assert!(!records[0].stats.contains_key(&other));
    Ok(())
}

/// Leave in the middle of another run.
fn run_slow_then_leave(game: &mut GameMatch, player: Uuid) {
    game.set_position(player, START);
    game.tick();
    game.set_position(player, COURSE);
    game.tick();
    game.player_left(player);
}

#[test]
fn a_full_parkour_refuses_more_players_and_serves_everyone_on_it() -> Result {
    let host = parkour("1")?;
    let mut game = host.create_match(1, 1, "parkour")?;
    let players: Vec<Uuid> = (1..=22).map(Uuid::from_u128).collect();
    for (index, player) in players.iter().enumerate() {
        game.player_joined(*player, &format!("P{index}"));
    }
    let (extra, seated) = players.split_last().ok_or("no players")?;
    assert_eq!(
        game.take_effects(),
        [Effect::Message {
            player: *extra,
            text: "The course is full: at most 21 players. You take the next free place.".into()
        }]
    );
    game.start_round();
    let effects = game.take_effects();
    let moved = |effects: &[Effect]| -> Vec<Uuid> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Teleport { player, .. } => Some(*player),
                _ => None,
            })
            .collect()
    };
    assert_eq!(moved(&effects), seated);

    // Whoever leaves gives the place to the one who waits.
    game.player_left(seated[0]);
    assert_eq!(moved(&game.take_effects()), [*extra]);

    // The busiest tick: all 21 finish at once, three effects each.
    run(&mut game, &players[1..], 5);
    let done = game
        .take_effects()
        .iter()
        .filter(|effect| matches!(effect, Effect::Message { text, .. } if text == "course done"))
        .count();
    assert_eq!(done, 21);
    let records = game.take_unsettled();
    assert_eq!(records.len(), 1);
    let result = records[0].result.as_ref().ok_or("no result")?;
    assert_eq!(result.placements.len(), 21);
    assert_eq!(records[0].stats.len(), 21);
    Ok(())
}
