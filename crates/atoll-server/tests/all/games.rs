//! Arena matches running guest components, observed by test bots.

use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use atoll_game_host::{
    Capability, EndReason, GameManifest, HostPolicy, MatchStatus, RoundOutcome, testing,
};
use atoll_pumpkin::{Distro, Engine, EngineConfig, MatchTemplate};
use atoll_server::games::MatchGames;
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::InstanceId;
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(15);

fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn arena(data_dir: &Path) -> EngineConfig {
    let mut config = Distro::Arena.settings();
    config.data_dir = data_dir.to_owned();
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    config
}

fn manifest(game: &str) -> GameManifest {
    GameManifest::new(game, "1")
        .with_capability(Capability::Messages)
        .with_capability(Capability::Timers)
        .with_capability(Capability::Scores)
}

fn system(text: &'static str) -> impl Fn(&BotEvent) -> bool {
    move |event| matches!(event, BotEvent::SystemMessage(body) if body.contains(text))
}

async fn join_chase(
    server: &atoll_pumpkin::RunningEngine,
    games: &MatchGames,
    id: atoll_pumpkin::MatchId,
    name: &str,
) -> Result<Bot> {
    let uuid = offline_uuid(name);
    server.place_player(uuid, id)?;
    let bot = Bot::connect(
        server.local_addr(),
        BotOptions {
            observe_effects: true,
            // The bot reports a death only when automatic respawn is on.
            auto_respawn: true,
            ..BotOptions::named(name)
        },
    )
    .await?;
    // The guest assigns roles by join order, independent of the order in
    // which the engine enumerates players in a single sample.
    tokio::time::timeout(WAIT, async {
        while games.with(id, |game| game.players().contains(&uuid)) != Some(true) {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok::<_, atoll_pumpkin::CommandError>(())
    })
    .await??;
    Ok(bot)
}

fn placed(x: f64) -> impl Fn(&BotEvent) -> bool {
    move |e| matches!(e, BotEvent::PositionSync { position, .. } if *position == [x, -60.0, 0.5])
}

async fn lethal_attack(
    server: &atoll_pumpkin::RunningEngine,
    id: atoll_pumpkin::MatchId,
    runner: &mut Bot,
    pursuer: &mut Bot,
) -> Result {
    use atoll_game_host::PlayerAction;
    let (a, b) = (runner.uuid(), pursuer.uuid());
    let (_, ready) = server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.teleport_in_match(id, a, [0.5, -60.0, 0.5])
                && ctx.teleport_in_match(id, b, [2.5, -60.0, 0.5])
                && ctx.game_actions(id).is_some_and(|game| {
                    game.player(PlayerAction::Health {
                        player: a,
                        current: 0.1,
                        maximum: 20.0,
                    })
                })
        })?
        .wait()
        .await?;
    assert!(ready);
    runner.wait_for(placed(0.5), WAIT).await?;
    pursuer.wait_for(placed(2.5), WAIT).await?;
    pursuer.attack(runner.entity_id()).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_that_ignores_a_down_leaves_a_watcher_and_a_log_entry() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let spec = manifest("waiting")
        .with_setting("mode", "unanswered")
        .with_capability(Capability::Combat)
        .with_capability(Capability::Watching)
        .with_capability(Capability::Events);
    games.host().activate(spec, &fs::read(guests.first)?)?;
    let id = server
        .create_match(MatchTemplate {
            map: "waiting".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    let stone = atoll_pumpkin::game_block_state("minecraft:stone").ok_or("no stone")?;
    for x in 0..=2 {
        server.set_match_block(id, [x, -61, 0], stone).await?;
    }
    games.attach(id, 1, "waiting")?;
    let driver = games.spawn(server.commands());
    let mut runner = join_chase(&server, &games, id, "Runner").await?;
    let mut pursuer = join_chase(&server, &games, id, "Pursuer").await?;
    games.start_round(id);
    runner.wait_for(system("timer 1 fired"), WAIT).await?;
    lethal_attack(&server, id, &mut runner, &mut pursuer).await?;
    runner
        .wait_for(
            |event| {
                assert!(!matches!(event, BotEvent::Died));
                matches!(event, BotEvent::GameMode(3))
            },
            WAIT * 3,
        )
        .await?;
    let log = games.with(id, |game| game.log()).ok_or("missing match")?;
    assert_eq!(
        log.iter()
            .filter(|line| line.contains("No answer to a down"))
            .count(),
        1
    );
    games.end_round(id, RoundOutcome::Finished);
    runner
        .wait_for(|event| matches!(event, BotEvent::GameMode(0)), WAIT)
        .await?;
    driver.abort();
    games.detach(id);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chase_delivers_private_outlines_and_a_lethal_tag_without_respawn() -> Result {
    use atoll_wire::{
        effects::Effect,
        items::{Click, ItemPacket},
    };
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let mut chase =
        GameManifest::new("chase", "1").with_setting("start_sound", "minecraft:unknown_bell");
    chase.capabilities.extend(Capability::ALL);
    games.host().activate(chase, &fs::read(guests.play)?)?;
    games
        .results()
        .set_dir(root.path().join("results"), (InstanceId::generate(), 1));
    let id = server
        .create_match(MatchTemplate {
            map: "chase".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    let stone = atoll_pumpkin::game_block_state("minecraft:stone").ok_or("no stone")?;
    for x in 0..=2 {
        server.set_match_block(id, [x, -61, 0], stone).await?;
    }
    games.attach(id, 1, "chase")?;
    let driver = games.spawn(server.commands());
    let mut runner = join_chase(&server, &games, id, "Runner").await?;
    let mut pursuer = join_chase(&server, &games, id, "Pursuer").await?;
    let a = runner.uuid();
    let body = runner.entity_id();
    let spawned = |e: &BotEvent| matches!(e, BotEvent::EntitySpawned { uuid, .. } if *uuid == a);
    pursuer.wait_for(spawned, WAIT).await?;
    games.start_round(id);
    let BotEvent::BossbarAdded(bar) = runner
        .wait_for(|e| matches!(e, BotEvent::BossbarAdded(_)), WAIT)
        .await?
    else {
        return Err("missing sprint bar".into());
    };
    let mut late = join_chase(&server, &games, id, "Late").await?;
    let (mut watching, mut sees_runner) = (false, false);
    late.wait_for(
        |e| {
            watching |= matches!(e, BotEvent::GameMode(3));
            sees_runner |= spawned(e);
            watching && sees_runner
        },
        WAIT,
    )
    .await?;
    // Both inventory operations would remove the stick from the hand.
    // Only the accepted use of that hand can trigger the guest's sprint.
    runner.quick_move(36).await?;
    runner.click(36, 1, Click::Throw).await?;
    runner.use_item(0, 1).await?;
    runner.wait_for(system("item used"), WAIT).await?;
    runner.wait_for(|e| matches!(e, BotEvent::Item(ItemPacket::Cooldown { group, ticks: 120 }) if group.ends_with("stick")), WAIT).await?;
    runner.wait_for(|e| matches!(e, BotEvent::Effect(Effect::Condition { entity_id, name, active: Some((2, _)) }) if *entity_id == body && name.ends_with("speed")), WAIT).await?;
    let outlined = |e: &BotEvent| matches!(e, BotEvent::Effect(Effect::Flags { entity_id, glowing: true }) if *entity_id == body);
    pursuer.wait_for(outlined, WAIT).await?;
    // A marker on the third socket bounds the negative assertion.
    let c = late.uuid();
    server
        .commands()
        .try_enqueue(move |ctx| {
            assert!(ctx.message_match_player(id, c, "outline sent"));
        })?
        .wait()
        .await?;
    late.wait_for(
        |e| {
            assert!(!outlined(e), "the watcher saw the pursuer's outline");
            assert!(!system("item used")(e));
            system("outline sent")(e)
        },
        WAIT,
    )
    .await?;

    games.signal(id, "hide", "Runner");
    let removed = |e: &BotEvent| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&body));
    pursuer.wait_for(removed, WAIT).await?;
    games.signal(id, "reveal", "Runner");
    pursuer.wait_for(spawned, WAIT).await?;

    lethal_attack(&server, id, &mut runner, &mut pursuer).await?;
    let mut hits = Vec::new();
    runner
        .wait_for(
            |e| {
                assert!(
                    !matches!(e, BotEvent::Died),
                    "the guest requested interception"
                );
                if system("hit")(e) || system("down")(e) {
                    hits.push(if system("down")(e) { "down" } else { "hit" });
                }
                matches!(e, BotEvent::GameMode(3))
            },
            WAIT,
        )
        .await?;
    assert_eq!(hits, ["hit", "down"]);
    pursuer.wait_for(removed, WAIT).await?;
    games.signal(id, "revive", "Runner");
    runner
        .wait_for(
            |e| {
                assert!(!matches!(e, BotEvent::Died), "death during revival");
                matches!(e, BotEvent::GameMode(0))
            },
            WAIT,
        )
        .await?;
    runner
        .wait_for(
            |e| {
                assert!(!matches!(e, BotEvent::Died), "death before placement");
                placed(0.5)(e)
            },
            WAIT,
        )
        .await?;
    pursuer.wait_for(spawned, WAIT).await?;
    pursuer.wait_for(outlined, WAIT).await?;

    // The outline survives re-pairing, but not the end of the round.
    games.end_round(id, RoundOutcome::Finished);
    pursuer.wait_for(
        |e| matches!(e, BotEvent::Hud(atoll_wire::hud::HudPacket::Title(text)) if text == "Round over"),
        WAIT,
    ).await?;
    pursuer
        .wait_for(
            |e| {
                assert!(!matches!(e, BotEvent::Hud(atoll_wire::hud::HudPacket::ClearTitles)));
                matches!(e, BotEvent::Effect(Effect::Flags { entity_id, glowing: false }) if *entity_id == body)
            },
            WAIT,
        )
        .await?;
    late.wait_for(|e| matches!(e, BotEvent::GameMode(0)), WAIT)
        .await?;
    runner
        .wait_for(
            |e| matches!(e, BotEvent::BossbarRemoved(id) if *id == bar),
            WAIT,
        )
        .await?;
    // The guest's stick must be gone before the next kit arrives. Give
    // the same slot a different stack to check that the lock went too.
    let (_, (inventory, equipped)) = server
        .commands()
        .try_enqueue(move |ctx| {
            (
                ctx.match_inventory(id, a),
                ctx.equip_in_match(id, a, &[(0, "minecraft:stone", 1)]),
            )
        })?
        .wait()
        .await?;
    assert_eq!(inventory, Some(Vec::new()));
    assert!(equipped);
    runner.quick_move(36).await?;
    tokio::time::timeout(WAIT, async {
        loop {
            let (_, inventory) = server
                .commands()
                .try_enqueue(move |ctx| ctx.match_inventory(id, a))?
                .wait()
                .await?;
            if inventory.is_some_and(|slots| {
                slots
                    .iter()
                    .any(|(slot, name, _)| *slot != 0 && name == "minecraft:stone")
            }) {
                return Ok::<_, atoll_pumpkin::CommandError>(());
            }
        }
    })
    .await??;
    let log = games.with(id, |g| g.log()).ok_or("missing match")?;
    assert_eq!(
        log,
        ["Starting the chase", "Dropped sound minecraft:unknown_bell"]
    );
    driver.abort();
    games.detach(id);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_in_an_arena_match_sees_its_guest_and_survives_a_spinning_sibling() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let bytes = fs::read(&guests.first)?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    games.host().activate(manifest("fixture"), &bytes)?;
    games
        .host()
        .activate(manifest("spinner").with_setting("mode", "spin"), &bytes)?;
    let template = MatchTemplate {
        map: "duel".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let played = server.create_match(template.clone()).await?.id;
    let spinning = server.create_match(template).await?.id;
    games.attach(played, 1, "fixture")?;
    games.attach(spinning, 2, "spinner")?;
    let driver = games.spawn(server.commands());

    server.place_player(offline_uuid("Alpha"), played)?;
    let mut alpha = Bot::connect(server.local_addr(), BotOptions::named("Alpha")).await?;
    alpha
        .wait_for(system("welcome Alpha from build first"), WAIT)
        .await?;

    // The sibling exhausted its fuel on its first tick. This match goes on:
    // its round timer still reaches the bot.
    assert_eq!(
        games.status(spinning),
        Some(MatchStatus::Ended(EndReason::FuelExhausted {
            callback: "tick"
        }))
    );
    games.start_round(played);
    alpha.wait_for(system("timer 1 fired"), WAIT).await?;
    assert_eq!(games.status(played), Some(MatchStatus::Running));
    let joins = games.with(played, |game| {
        game.scores().get(&("joins".into(), alpha.uuid())).copied()
    });
    assert_eq!(joins, Some(Some(1)));

    driver.abort();
    games.detach(played);
    games.detach(spinning);
    drop(Arc::clone(&games));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attaching_during_a_step_preserves_the_new_games_initial_block() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let template = MatchTemplate {
        map: "setup".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let first = server.create_match(template.clone()).await?.id;
    let second = server.create_match(template).await?.id;
    // This is the first sample for the guest, but not the slot's first map.
    server.reset_match(second).await?;
    let bytes = fs::read(guests.first)?;
    games.host().activate(manifest("idle"), &bytes)?;
    games.host().activate(
        manifest("setup")
            .with_setting("mode", "setup")
            .with_capability(Capability::Blocks),
        &bytes,
    )?;
    games.attach(first, 1, "idle")?;
    let commands = server.commands();
    // Poll to the wait for the boundary. The driver has captured only
    // the first match, even if the engine finishes the command meanwhile.
    let (release, gate) = std::sync::mpsc::channel();
    let boundary = commands.try_enqueue(move |_| gate.recv_timeout(WAIT))?;
    let step = games.step(&commands);
    tokio::pin!(step);
    tokio::select! {
        biased;
        result = &mut step => return Err(format!("step did not wait: {result:?}").into()),
        () = std::future::ready(()) => {}
    }
    games.attach(second, 2, "setup")?;
    release.send(())?;
    boundary.wait().await?.1?;
    assert_eq!(step.await?.ok_or("missing first step")?.ticked, 1);
    assert_eq!(games.step(&commands).await?.ok_or("no sample")?.ticked, 2);
    games.step(&commands).await?;
    assert_eq!(server.match_block(second, [3, -61, 3]).await?, 1);
    assert_eq!(server.match_block(first, [3, -61, 3]).await?, 0);
    games.detach(second);
    games.detach(first);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_edits_follow_the_world_that_produced_them() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    games.host().activate(
        manifest("fixture").with_capability(Capability::Blocks),
        &fs::read(guests.first)?,
    )?;
    let template = MatchTemplate {
        map: "duel".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let reset = server.create_match(template.clone()).await?.id;
    let sibling = server.create_match(template).await?.id;
    let pos = [3, -61, 3];
    for id in [reset, sibling] {
        assert_eq!(server.match_block(id, pos).await?, 0);
        games.attach(id, 1, "fixture")?;
        games.start_round(id);
        games.signal(id, "block", "");
    }
    let commands = server.commands();
    games.step(&commands).await?;
    server.reset_match(reset).await?;
    let report = games.step(&commands).await?.ok_or("no games")?;
    assert_eq!(server.match_block(sibling, pos).await?, 1);
    assert_eq!(server.match_block(reset, pos).await?, 0);
    assert_eq!(report.dropped, 2, "both the edit and its announcement");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sealed_rounds_survive_replacement_and_close_until_disk_recovers() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let results = root.path().join("results");
    fs::write(&results, [])?;
    games
        .results()
        .set_dir(results.clone(), (InstanceId::generate(), 1));
    games
        .host()
        .activate(manifest("fixture"), &fs::read(guests.first)?)?;
    let id = server
        .create_match(MatchTemplate {
            map: "duel".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    games.attach(id, 1, "fixture")?;
    games.start_round(id);
    games.end_round(id, RoundOutcome::Finished);
    games.attach(id, 2, "fixture")?;
    games.start_round(id);
    games.detach(id);
    assert!(games.flush_results().await.is_err());
    assert_eq!(games.pending_results(), 2);
    fs::remove_file(&results)?;

    // No match remains to prompt a retry.
    let driver = games.spawn(server.commands());
    let mut records = tokio::time::timeout(WAIT, async {
        loop {
            let mut records = Vec::new();
            if results.is_dir() {
                for entry in fs::read_dir(&results)? {
                    let path = entry?.path();
                    if path.extension().is_some_and(|ext| ext == "json") {
                        records.push(serde_json::from_slice::<atoll_control::GameRecord>(
                            &fs::read(path)?,
                        )?);
                    }
                }
            }
            if records.len() >= 2 {
                return Result::Ok(records);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    records.sort_by_key(|r| r.round);
    assert_eq!(records.len(), 2);
    assert_eq!(
        (records[0].round, records[0].outcome),
        (1, atoll_control::RoundEnd::Finished)
    );
    assert_eq!(
        (records[1].round, records[1].outcome),
        (2, atoll_control::RoundEnd::Aborted)
    );
    driver.abort();
    server.shutdown().await?;
    Ok(())
}

fn capture_manifest() -> GameManifest {
    [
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
    .with_setting("target", "3")
    .with_setting("interval", "10")
    .with_setting(
        "kit.red",
        "sword=minecraft:iron_sword@0, food=minecraft:bread*4@8",
    )
    .with_setting("kit.blue", "bow=minecraft:bow@0, arrows=minecraft:arrow*16")
    .with_setting("text.team", "You are on team {team}")
    .with_setting("text.point", "{team} holds the hill: {points}")
    .with_setting("text.win", "{team} captured the hill")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capture_equips_real_inventories_and_enforces_the_capture_cooldown() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let bytes = fs::read(&guests.capture)?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let results = root.path().join("results");
    let instance = InstanceId::generate();
    games.results().set_dir(results.clone(), (instance, 3));
    games.host().activate(capture_manifest(), &bytes)?;
    let id = server
        .create_match(MatchTemplate {
            map: "hill".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    games.attach(id, 5, "capture")?;
    let driver = games.spawn(server.commands());
    let mut bots = Vec::new();
    for name in ["Alpha", "Beta"] {
        server.place_player(offline_uuid(name), id)?;
        bots.push(Bot::connect(server.local_addr(), BotOptions::named(name)).await?);
    }
    // Both players are in the game's roster before the round starts.
    tokio::time::sleep(Duration::from_millis(500)).await;
    games.start_round(id);
    let mut red = None;
    for (index, bot) in bots.iter_mut().enumerate() {
        if let BotEvent::SystemMessage(text) = bot.wait_for(system("You are on team"), WAIT).await?
            && text.ends_with("red")
        {
            red = Some(index);
        }
    }
    let red = red.ok_or("nobody on red")?;
    let blue = 1 - red;

    // The kits reached the players' real inventories.
    let (red_uuid, blue_uuid) = (bots[red].uuid(), bots[blue].uuid());
    let (_, inventories) = server
        .commands()
        .try_enqueue(move |ctx| {
            (
                ctx.match_inventory(id, red_uuid),
                ctx.match_inventory(id, blue_uuid),
            )
        })?
        .wait()
        .await?;
    assert_eq!(
        inventories.0,
        Some(vec![
            (0, "minecraft:iron_sword".to_owned(), 1),
            (8, "minecraft:bread".to_owned(), 4)
        ])
    );
    assert_eq!(
        inventories.1,
        Some(vec![
            (0, "minecraft:bow".to_owned(), 1),
            (1, "minecraft:arrow".to_owned(), 16)
        ])
    );

    // Red walks onto the hill. Points come at most once per ten ticks.
    let walker = &mut bots[red];
    let deadline = std::time::Instant::now() + WAIT;
    while (walker.position()[1] - 150.0).abs() > 0.1 {
        let _ = tokio::time::timeout(Duration::from_millis(100), walker.events().recv()).await;
        assert!(
            std::time::Instant::now() < deadline,
            "base teleport not seen"
        );
    }
    let [one, two] = &mut bots[..] else {
        return Err("two bots".into());
    };
    let (walker, watcher) = if red == 0 { (one, two) } else { (two, one) };
    // The first point falls before the walk ends, so watch while walking.
    let (walked, first) = tokio::join!(walker.move_to(6.5, 150.0, 0.5), async {
        watcher
            .wait_for(system("red holds the hill: 1"), WAIT)
            .await
            .map(|_| std::time::Instant::now())
    });
    walked?;
    let first = first?;
    watcher
        .wait_for(system("red holds the hill: 2"), WAIT)
        .await?;
    watcher
        .wait_for(system("red captured the hill"), WAIT)
        .await?;
    // Two cooldowns of ten ticks lie between the first and the third point.
    assert!(
        first.elapsed() >= Duration::from_millis(800),
        "the cooldown spaces captures: {:?}",
        first.elapsed()
    );
    let captures = games.with(id, |game| {
        game.stats().get(&(red_uuid, "captures".into())).copied()
    });
    assert_eq!(captures, Some(Some(3)));

    // The sealed round is in the durable outbox, with winner and statistics.
    games.flush_results().await?;
    let files: Vec<_> = fs::read_dir(&results)?.collect::<std::result::Result<_, _>>()?;
    assert_eq!(files.len(), 1);
    let record: atoll_control::GameRecord = serde_json::from_slice(&fs::read(files[0].path())?)?;
    assert_eq!(record.winner.as_deref(), Some("red"));
    assert_eq!(record.round, 1);
    assert!(record.key.starts_with(&format!("{instance}/3/capture/")));

    driver.abort();
    games.detach(id);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_game_assigned_again_after_a_failure_does_not_repeat_result_keys() -> Result {
    let guests = testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let bytes = fs::read(&guests.first)?;
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(&root.path().join("arena"))).await?;
    let games = MatchGames::new(HostPolicy::default())?;
    let results = root.path().join("results");
    let instance = InstanceId::generate();
    games.results().set_dir(results.clone(), (instance, 1));
    let (build, _) = games
        .host()
        .activate(manifest("fixture").with_setting("mode", "trap"), &bytes)?;
    let digest = build.digest();
    let id = server
        .create_match(MatchTemplate {
            map: "duel".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;

    // The guest fails in round 1, on its first tick.
    games.assign(id, 1, &digest)?;
    games.start_round(id);
    let driver = games.spawn(server.commands());
    let deadline = std::time::Instant::now() + WAIT;
    while games.status(id) == Some(MatchStatus::Running) {
        assert!(std::time::Instant::now() < deadline, "the guest never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    driver.abort();

    // The same build again in the same match, and once more by name.
    games.assign(id, 2, &digest)?;
    games.start_round(id);
    games.end_round(id, RoundOutcome::Finished);
    games.attach(id, 3, "fixture")?;
    games.start_round(id);
    games.end_round(id, RoundOutcome::Finished);
    assert_eq!(games.with(id, |game| game.unsettled().count()), Some(0));

    games.flush_results().await?;
    let mut keys = Vec::new();
    for entry in fs::read_dir(&results)? {
        let record: atoll_control::GameRecord = serde_json::from_slice(&fs::read(entry?.path())?)?;
        keys.push(record.key);
    }
    keys.sort();
    let match_key = format!("{instance}/1/fixture/{digest}/{}", id.0);
    let expected: Vec<_> = (1..=3)
        .map(|round| format!("{match_key}/{round}"))
        .collect();
    assert_eq!(keys, expected);
    games.detach(id);
    server.shutdown().await?;
    Ok(())
}
