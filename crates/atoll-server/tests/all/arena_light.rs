//! Lighting seen over Java sockets, driven at the same tick boundary as game effects.

use std::{net::SocketAddr, path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use atoll_pumpkin::{Distro, Engine, MatchId, MatchTemplate, RunningEngine, game_block_state};
use atoll_store::Store;
use atoll_testkit::{Bot, BotEvent, BotOptions, LightSample};
use atoll_types::play::{Presentation, Weather};
use atoll_world::{Cuboid, MapStore, Platform};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);
const CANDLE: [i32; 3] = [3, 64, 11];
const BESIDE: [i32; 3] = [3, 64, 12];
const UNDER_LAMP: [i32; 3] = [4, 67, 4];

fn player(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn lamps() -> impl Iterator<Item = [i32; 3]> {
    [4, 11, 18, 25]
        .into_iter()
        .flat_map(|x| [4, 11, 18, 25].map(|z| [x, 68, z]))
}

fn room(root: &Path) -> Result<MatchTemplate> {
    let store = MapStore::new(Store::open(root.join("maps"))?);
    let cuboid = |min, max, block| Cuboid { min, max, block };
    // Two chunks wide. A torch three blocks across the seam lights the
    // eastern edge of (0,0), but cannot reach the unlit candle in the west.
    let mut blocks = vec![
        cuboid([1, 63, 1], [30, 69, 30], "minecraft:stone"),
        cuboid([2, 64, 2], [29, 68, 29], "minecraft:air"),
        cuboid([18, 64, 11], [18, 64, 11], "minecraft:torch"),
        cuboid(CANDLE, CANDLE, "minecraft:candle"),
    ];
    blocks.extend(lamps().map(|pos| cuboid(pos, pos, "minecraft:redstone_lamp")));
    let prepared = store.stage_platform(&Platform {
        blocks,
        metadata: Default::default(),
        spawn: [8, 64, 8],
    })?;
    let snapshot = root.join("room");
    store.export(prepared.id(), &snapshot)?;
    Ok(MatchTemplate {
        map: "room".into(),
        revision: 1,
        map_id: None,
        snapshot: Some(snapshot),
    })
}

async fn arena(root: &Path) -> Result<RunningEngine> {
    let mut config = Distro::Arena.settings();
    config.data_dir = root.join("arena");
    config.online_mode = false;
    config.april_fools = false;
    config.port = 0;
    config.view_distance = 2;
    config.simulation_distance = 2;
    config.capabilities.dynamic_light = true;
    Ok(Engine::start(config).await?)
}

async fn lobby(root: &Path, snapshot: &Path, spawn: [i32; 3]) -> Result<RunningEngine> {
    let mut config = Distro::Lobby.settings();
    config.data_dir = root.join("lobby");
    config.online_mode = false;
    config.port = 0;
    config.storage.source = Some(snapshot.to_owned());
    config.lobby = Some(atoll_pumpkin::LobbyConfig {
        spawn,
        time: 18_000,
        ..Default::default()
    });
    Ok(Engine::start(config).await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_starts_from_a_generated_platform_including_the_void_margin() -> Result<()> {
    let root = tempfile::tempdir()?;
    let snapshot = room(root.path())?.snapshot.context("room")?;
    let server = lobby(root.path(), &snapshot, [8, 64, 8]).await?;
    ensure!(server.light_at(-64, 319, -64).await? == (15, 0));
    ensure!(server.light_at(15, 64, 11).await? == (0, 11));
    let work = server.subsystem_work();
    ensure!(work.light_passes == 0 && work.stored_relights == 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_accepts_generated_light_and_sends_the_forecourt_window_on_join() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = MapStore::new(Store::open(root.path().join("maps"))?);
    let forecourt = atoll_world::manor::forecourt(1);
    let snapshot = root.path().join("forecourt");
    store.export(store.stage_lobby(&forecourt)?.id(), &snapshot)?;
    let server = lobby(root.path(), &snapshot, forecourt.spawn).await?;
    let mut visitor = Bot::connect(
        server.local_addr(),
        BotOptions {
            observe_chunks: true,
            ..BotOptions::named("NightVisitor")
        },
    )
    .await?;
    let window = visitor
        .wait_for(
            |event| {
                matches!(
                    event,
                    BotEvent::Chunk {
                        position: [0, 1],
                        ..
                    }
                )
            },
            WAIT,
        )
        .await?;
    // The light behind the glass is in the neighbouring chunk.
    ensure!(window.light_at([12, 71, 16], -64)?.block == Some(14));
    ensure!(window.light_at([12, 319, 16], -64)?.sky == Some(15));
    let work = server.subsystem_work();
    ensure!(work.light_passes == 0 && work.stored_relights == 0);
    visitor.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

async fn join(addr: SocketAddr, name: &str) -> Result<Bot> {
    let mut bot = Bot::connect(
        addr,
        BotOptions {
            observe_chunks: true,
            ..BotOptions::named(name)
        },
    )
    .await?;
    let mut pending = vec![[0, 0], [1, 0], [0, 1], [1, 1]];
    let mut first = None;
    while !pending.is_empty() {
        let chunk = bot
            .wait_for(
                |event| matches!(event, BotEvent::Chunk { position, .. } if pending.contains(position)),
                WAIT,
            )
            .await?;
        if let BotEvent::Chunk { position, .. } = chunk {
            pending.retain(|p| *p != position);
            if position == [0, 0] {
                first = Some(chunk);
            }
        }
    }
    let first = first.context("spawn chunk missing")?;
    // Check the *first* terrain packet, before an update can hide stale light.
    for (pos, sky, block) in [
        (CANDLE, 0, 0),
        (BESIDE, 0, 0),
        (UNDER_LAMP, 0, 0),
        ([0, 64, 0], 15, 0),
        ([15, 64, 11], 0, 11),
    ] {
        let sample = first.light_at(pos, -64)?;
        ensure!(
            sample
                == LightSample {
                    sky: Some(sky),
                    block: Some(block)
                },
            "first light at {pos:?} was {sample:?}"
        );
    }
    Ok(bot)
}

async fn update(bot: &mut Bot, positions: &[[i32; 3]], expected: u8) -> Result<()> {
    let mut missing = positions.to_vec();
    timeout(WAIT, async {
        loop {
            let event = bot.events().recv().await?;
            if matches!(event, BotEvent::LightUpdate { .. }) {
                for i in (0..missing.len()).rev() {
                    if event.light_at(missing[i], -64)?.block == Some(expected) {
                        missing.swap_remove(i);
                    }
                }
                if missing.is_empty() {
                    return Ok(());
                }
            }
            if matches!(&event, BotEvent::SystemMessage(text) if text.contains("light check")) {
                anyhow::bail!("light was late at {missing:?}");
            }
            if let BotEvent::Disconnect { reason } = event {
                anyhow::bail!("viewer disconnected: {reason}");
            }
        }
    })
    .await
    .context("light update did not arrive")?
}

fn below_lamps() -> Vec<[i32; 3]> {
    lamps().map(|[x, y, z]| [x, y - 1, z]).collect()
}

async fn illuminate(server: &RunningEngine, id: MatchId) -> Result<u64> {
    let on = game_block_state("minecraft:redstone_lamp[lit=true]").context("lamp state")?;
    let off = game_block_state("minecraft:redstone_lamp[lit=false]").context("lamp state")?;
    let (tick, changed) = server
        .commands()
        .try_enqueue(move |ctx| {
            lamps()
                .filter(|pos| ctx.set_block_in_match(id, *pos, on) == Some(off))
                .count()
        })?
        .wait()
        .await?;
    ensure!(changed == 16, "only {changed} lamps were switched");
    Ok(tick)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manor_votive_leaves_a_dark_patch_while_the_hall_stays_lit() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = MapStore::new(Store::open(root.path().join("maps"))?);
    let manor = atoll_world::manor::generate(1);
    let prepared = store.stage_platform(&manor)?;
    let snapshot = root.path().join("manor");
    store.export(prepared.id(), &snapshot)?;
    let server = arena(root.path()).await?;
    let id = server
        .create_match(MatchTemplate {
            map: "manor".into(),
            revision: 1,
            map_id: None,
            snapshot: Some(snapshot),
        })
        .await?
        .id;
    server.start_match(id)?;
    server.place_player(player("Visitor"), id)?;
    let mut viewer = Bot::connect(
        server.local_addr(),
        BotOptions {
            observe_chunks: true,
            ..BotOptions::named("Visitor")
        },
    )
    .await?;
    // Sample the first terrain a player sees, without any potion effects.
    let porch = [5, 65, 22];
    let mut sections = vec![([0, 1], porch, 8), ([-1, -1], [-6, 65, -5], 10)];
    while !sections.is_empty() {
        let chunk = viewer
            .wait_for(
                |event| {
                    matches!(event, BotEvent::Chunk { position, .. }
            if sections.iter().any(|(chunk, _, _)| chunk == position))
                },
                WAIT,
            )
            .await?;
        if let BotEvent::Chunk { position, .. } = chunk {
            let i = sections
                .iter()
                .position(|(p, _, _)| *p == position)
                .context("manor chunk")?;
            let (_, at, expected) = sections.swap_remove(i);
            ensure!(chunk.light_at(at, -64)?.block == Some(expected));
        }
    }
    for (lit, expected) in [(false, 0), (true, 8)] {
        let state = game_block_state(&format!(
            "minecraft:orange_candle[candles=3,lit={lit},waterlogged=false]"
        ))
        .context("manor candle")?;
        let (_, previous) = server
            .commands()
            .try_enqueue(move |ctx| ctx.set_block_in_match(id, [5, 65, 21], state))?
            .wait()
            .await?;
        ensure!(previous.is_some_and(|old| old != state));
        update(&mut viewer, &[porch], expected).await?;
    }
    drop(viewer);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_chunk_then_candle_lamps_and_reset_are_private_to_a_match() -> Result<()> {
    let root = tempfile::tempdir()?;
    let template = room(root.path())?;
    let server = arena(root.path()).await?;
    let a = server.create_match(template.clone()).await?.id;
    let b = server.create_match(template).await?.id;
    server.start_match(a)?;
    server.start_match(b)?;
    let (_, sky) = server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.game_actions(a).is_some_and(|game| {
                game.present(Presentation::Sky {
                    time: 18_000,
                    climate: Weather::Thunder,
                })
            })
        })?
        .wait()
        .await?;
    ensure!(sky);
    for (name, id) in [("First", a), ("Second", a), ("Other", b)] {
        server.place_player(player(name), id)?;
    }
    let addr = server.local_addr();
    let mut first = join(addr, "First").await?;
    let mut second = join(addr, "Second").await?;
    let mut other = join(addr, "Other").await?;
    // The first packets checked in `join` already contain the baked torch
    // light across the seam. The arena kept the stored layers intact.
    ensure!(server.subsystem_work().stored_relights == 0);
    for (lit, expected) in [(true, 2), (false, 0)] {
        let state = game_block_state(&format!("minecraft:candle[lit={lit}]")).context("candle")?;
        let (_, previous) = server
            .commands()
            .try_enqueue(move |ctx| ctx.set_block_in_match(a, CANDLE, state))?
            .wait()
            .await?;
        ensure!(previous.is_some_and(|old| old != state));
        update(&mut first, &[BESIDE], expected).await?;
        update(&mut second, &[BESIDE], expected).await?;
    }
    let tick = illuminate(&server, a).await?;
    // Order the check on the socket after three simulation ticks. The
    // clients can take as long as they need to read through that marker.
    loop {
        let (now, ()) = server
            .commands()
            .try_enqueue(move |ctx| {
                if ctx.tick >= tick + 3 {
                    ctx.broadcast("light check");
                }
            })?
            .wait()
            .await?;
        if now >= tick + 3 {
            break;
        }
    }
    update(&mut first, &below_lamps(), 14).await?;
    update(&mut second, &below_lamps(), 14).await?;
    other
        .wait_for(
            |event| {
                assert!(
                    !matches!(event, BotEvent::LightUpdate { .. }),
                    "light crossed matches"
                );
                matches!(event, BotEvent::SystemMessage(text) if text.contains("light check"))
            },
            WAIT,
        )
        .await?;
    let (fresh, _) = server.reset_match(a).await?;
    ensure!(fresh.resets == 1);
    for bot in [&mut first, &mut second] {
        bot.wait_for(|event| matches!(event, BotEvent::Disconnect { .. }), WAIT)
            .await?;
    }
    server.start_match(a)?;
    let rejoined = join(addr, "First").await?;
    rejoined.disconnect().await?;
    other.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_candle_switched_on_and_off_in_one_tick_stays_dark_on_the_wire() -> Result<()> {
    // A second candle forces a real update to this section without lighting
    // the first candle. Silence on the socket cannot satisfy the assertion.
    const WITNESS: [i32; 3] = [11, 64, 3];
    let root = tempfile::tempdir()?;
    let template = room(root.path())?;
    let server = arena(root.path()).await?;
    let id = server.create_match(template).await?.id;
    server.start_match(id)?;
    server.place_player(player("Viewer"), id)?;
    let mut bot = join(server.local_addr(), "Viewer").await?;
    let on = game_block_state("minecraft:candle[lit=true]").context("lit candle")?;
    let off = game_block_state("minecraft:candle[lit=false]").context("unlit candle")?;
    let air = game_block_state("minecraft:air").context("air")?;
    let (_, previous) = server
        .commands()
        .try_enqueue(move |ctx| {
            [
                ctx.set_block_in_match(id, CANDLE, on),
                ctx.set_block_in_match(id, CANDLE, off),
                ctx.set_block_in_match(id, WITNESS, on),
            ]
        })?
        .wait()
        .await?;
    ensure!(previous == [Some(off), Some(on), Some(air)]);
    // The following tick starts after the block and light packets have been queued.
    server
        .commands()
        .try_enqueue(|ctx| ctx.broadcast("pulse complete"))?
        .wait()
        .await?;
    let mut saw_block = false;
    let mut saw_light = false;
    timeout(WAIT, async {
        loop {
            let event = bot.events().recv().await?;
            match &event {
                BotEvent::BlocksChanged { states, .. } => {
                    ensure!(!states.contains(&(CANDLE, on)), "the candle flashed on");
                    saw_block |= states.contains(&(WITNESS, on));
                }
                BotEvent::LightUpdate { .. } => {
                    if let Some(level) = event.light_at(WITNESS, -64)?.block {
                        ensure!(event.light_at(CANDLE, -64)?.block == Some(0));
                        ensure!(event.light_at(BESIDE, -64)?.block == Some(0));
                        if level == 3 {
                            ensure!(saw_block, "light arrived before its block");
                            saw_light = true;
                        }
                    }
                }
                BotEvent::SystemMessage(text) if text.contains("pulse complete") => {
                    return Ok::<_, anyhow::Error>(());
                }
                BotEvent::Disconnect { reason } => anyhow::bail!("viewer disconnected: {reason}"),
                _ => {}
            }
        }
    })
    .await??;
    ensure!(saw_light, "the viewer missed the second candle");
    bot.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}

/// Run alone with --ignored --exact --nocapture. Put the Java clients in
/// another process so their packet buffers do not enter the server RSS.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "one-process RSS and whole-tick measurement with 16 external bots"]
async fn measure_sixteen_lamps() -> Result<()> {
    const CLIENTS: &str = "ATOLL_LIGHT_PROBE_CLIENTS";
    let names = (0..16).map(|i| format!("Viewer{i}"));
    if let Ok(value) = std::env::var(CLIENTS) {
        let addr: SocketAddr = value.parse()?;
        ensure!(addr.ip().is_loopback());
        let mut bots = Vec::new();
        for name in names {
            bots.push(join(addr, &name).await?);
        }
        println!("All light viewers ready");
        for bot in &mut bots {
            update(bot, &below_lamps(), 14).await?;
        }
        return Ok(());
    }

    let root = tempfile::tempdir()?;
    let template = room(root.path())?;
    let server = arena(root.path()).await?;
    let base = server.sample_runtime_metrics().await?.rss_bytes;
    let id = server.create_match(template).await?.id;
    server.start_match(id)?;
    let ready = server.sample_runtime_metrics().await?.rss_bytes;
    for name in names {
        server.place_player(player(&name), id)?;
    }
    let mut clients = Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "arena_light::measure_sixteen_lamps",
            "--nocapture",
        ])
        .env(CLIENTS, server.local_addr().to_string())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(clients.stdout.take().context("missing client output")?).lines();
    let populated = timeout(WAIT, async {
        while let Some(line) = lines.next_line().await? {
            if line.contains("All light viewers ready") {
                loop {
                    server.commands().try_enqueue(|_| ())?.wait().await?;
                    let sample = server.sample_runtime_metrics().await?;
                    if sample.players == 16 && sample.pending_chunks == Some(0) {
                        return Ok(sample.rss_bytes);
                    }
                }
            }
        }
        anyhow::bail!("client probe stopped before receiving the map")
    })
    .await??;
    let tick = illuminate(&server, id).await?;
    let sample = timeout(WAIT, async {
        loop {
            let sample = server.metrics();
            if sample.tick_count >= tick {
                break sample;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await?;
    ensure!(sample.tick_count == tick, "missed the measured tick");
    ensure!(
        timeout(WAIT, clients.wait()).await??.success(),
        "a viewer missed the lamps"
    );
    println!(
        "arena light: base_bytes={base} ready_bytes={ready} populated_bytes={populated} loaded_chunks={} lamp_tick_us={} command_us={}",
        sample.loaded_chunks,
        sample.duration.as_micros(),
        sample.command_duration.as_micros()
    );
    server.shutdown().await?;
    Ok(())
}
