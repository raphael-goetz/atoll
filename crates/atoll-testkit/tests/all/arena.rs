//! Several matches in one arena process: isolation, private overlays on an
//! immutable snapshot, reset and close without saves (RT-024, RT-026, RT-027, RT-033).

use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use atoll_pumpkin::{
    ArenaError, Distro, Engine, EngineConfig, MatchId, MatchState, MatchTemplate, RunningEngine,
    WorldKind,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use tokio::time::timeout;
use uuid::Uuid;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
type Tree = BTreeMap<PathBuf, Option<blake3::Hash>>;
const WAIT: Duration = Duration::from_secs(10);

fn hash_tree(root: &Path) -> io::Result<Tree> {
    let mut tree = Tree::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path.clone());
                tree.insert(path, None);
            } else if kind.is_file() {
                tree.insert(path, Some(blake3::hash(&fs::read(entry.path())?)));
            } else {
                return Err(io::Error::other("unexpected file type"));
            }
        }
    }
    Ok(tree)
}

/// Regular files only. Empty storage folders are not saves.
fn files(root: &Path) -> io::Result<Tree> {
    let mut tree = hash_tree(root)?;
    tree.retain(|_, hash| hash.is_some());
    Ok(tree)
}

pub(crate) fn offline_uuid(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

/// Publish a small flat map: a writable server generates and saves the terrain
/// around spawn for one player, then the directory is used as an immutable snapshot.
async fn snapshot(root: &Path) -> Result<(PathBuf, Tree)> {
    let seed = root.join("publisher");
    let server = Engine::start(EngineConfig {
        data_dir: seed.clone(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    })
    .await?;
    let mut bot = Bot::connect(server.local_addr(), BotOptions::named("Publisher")).await?;
    bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    // Publish complete chunks beyond the pinned area. A chunk saved halfway
    // through generation can never finish loading without a generator.
    let [x, _, z] = bot.position().map(|axis| axis.floor() as i32 >> 4);
    for dx in -3..=3 {
        for dz in -3..=3 {
            timeout(WAIT, server.load_chunk(x + dx, z + dz, false)).await??;
        }
    }
    timeout(WAIT, server.shutdown()).await??;
    let source = seed.join("world");
    let tree = hash_tree(&source)?;
    Ok((source, tree))
}

fn arena(data_dir: PathBuf) -> EngineConfig {
    let mut config = Distro::Arena.settings();
    config.data_dir = data_dir;
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    // The full binary may enable scheduled ticks for an arena. Use them to
    // show that a reset also discards pending work.
    config.capabilities.block_ticks = true;
    config
}

fn template(snapshot: &Path) -> MatchTemplate {
    MatchTemplate {
        map: "duel".into(),
        map_id: None,
        revision: 3,
        snapshot: Some(snapshot.to_owned()),
    }
}

async fn join(server: &RunningEngine, name: &str) -> Result<Bot> {
    let mut bot = Bot::connect(server.local_addr(), BotOptions::named(name)).await?;
    bot.wait_for(|e| matches!(e, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    Ok(bot)
}

/// Read events until `done` matches, failing on any event that `leaked` matches.
async fn until(
    bot: &mut Bot,
    done: impl Fn(&BotEvent) -> bool,
    leaked: impl Fn(&BotEvent) -> bool,
) -> Result {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = timeout(left, bot.events().recv()).await??;
        if leaked(&event) {
            return Err(format!("event crossed matches: {event:?}").into());
        }
        if done(&event) {
            return Ok(());
        }
    }
}

fn chat(text: &'static str) -> impl Fn(&BotEvent) -> bool {
    move |event| matches!(event, BotEvent::Chat { text: body, .. } if body.contains(text))
}

fn system(text: &'static str) -> impl Fn(&BotEvent) -> bool {
    move |event| matches!(event, BotEvent::SystemMessage(body) if body.contains(text))
}

fn sees(players: Vec<Uuid>) -> impl Fn(&BotEvent) -> bool {
    move |event| {
        matches!(event, BotEvent::EntitySpawned { uuid, .. } | BotEvent::EntityMoved { uuid, .. }
            if players.contains(uuid))
    }
}

fn either<A: Fn(&BotEvent) -> bool, B: Fn(&BotEvent) -> bool>(
    a: A,
    b: B,
) -> impl Fn(&BotEvent) -> bool {
    move |event| a(event) || b(event)
}

// Flat preset: grass at Y=-61 above dirt. Spawn is in the pinned area.
const SURFACE: [i32; 3] = [3, -61, 3];
const BELOW: [i32; 3] = [3, -62, 3];
// Vanilla block state IDs.
const AIR: u16 = 0;
const STONE: u16 = 1;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_arena_keeps_full_brightness_without_light_work() -> Result {
    let root = tempfile::tempdir()?;
    let server = Engine::start(EngineConfig {
        data_dir: root.path().join("arena"),
        port: 0,
        online_mode: false,
        view_distance: 2,
        ..Distro::Arena.settings()
    })
    .await?;
    assert!(!server.capabilities().dynamic_light);
    let id = server
        .create_match(MatchTemplate {
            map: "void".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    let mut first = None;
    for name in ["BeforeReset", "AfterReset"] {
        server.place_player(offline_uuid(name), id)?;
        let mut bot = Bot::connect(
            server.local_addr(),
            BotOptions {
                observe_chunks: true,
                ..BotOptions::named(name)
            },
        )
        .await?;
        let event = bot
            .wait_for(
                |e| {
                    matches!(
                        e,
                        BotEvent::Chunk {
                            position: [0, 0],
                            ..
                        }
                    )
                },
                WAIT,
            )
            .await?;
        for section in 0..24 {
            let light = event.light_at([8, section * 16 - 64, 8], -64)?;
            assert_eq!((light.sky, light.block), (Some(15), Some(15)));
        }
        if let Some(before) = &first {
            assert_eq!(before, &event, "reset changed the initial chunk bytes");
        } else {
            first = Some(event);
        }
        let (_, previous) = server
            .commands()
            .try_enqueue(move |ctx| ctx.set_block_in_match(id, [8, 64, 8], STONE))?
            .wait()
            .await?;
        assert_eq!(previous, Some(AIR));
        server
            .commands()
            .try_enqueue(|ctx| ctx.broadcast("after edit"))?
            .wait()
            .await?;
        until(&mut bot, system("after edit"), |e| {
            matches!(e, BotEvent::LightUpdate { .. })
        })
        .await?;
        assert_eq!(server.subsystem_work().light_passes, 0);
        assert_eq!(server.subsystem_work().stored_relights, 0);
        bot.disconnect().await?;
        if name == "BeforeReset" {
            server.reset_match(id).await?;
        }
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn matches_share_a_snapshot_but_not_players_changes_or_saves() -> Result {
    let root = tempfile::tempdir()?;
    let (source, published) = snapshot(root.path()).await?;
    let instance = root.path().join("arena");
    let server = Engine::start(arena(instance.clone())).await?;
    // Startup files only. Nothing below may add or change a file.
    let startup = files(&instance)?;

    let a = server.create_match(template(&source)).await?;
    let b = server.create_match(template(&source)).await?;
    assert_ne!(a.id, b.id);
    assert_eq!(
        (a.state, a.revision, a.map.as_str()),
        (MatchState::Ready, 3, "duel")
    );
    let slots = server.match_slots().ok_or("arena has no slots")?;
    assert_eq!((slots.capacity, slots.used, slots.free()), (4, 2, 2));
    let base = server.match_block(a.id, SURFACE).await?;
    assert_ne!(base, AIR, "the snapshot has terrain at the surface");
    assert_eq!(server.match_block(b.id, SURFACE).await?, base);

    // Players are placed before login and only see and hear their own match.
    for (name, id) in [("Alpha", a.id), ("Charlie", a.id), ("Bravo", b.id)] {
        server.place_player(offline_uuid(name), id)?;
    }
    let mut alpha = join(&server, "Alpha").await?;
    let mut charlie = join(&server, "Charlie").await?;
    let mut bravo = join(&server, "Bravo").await?;
    let in_a = vec![alpha.uuid(), charlie.uuid()];
    let in_b = vec![bravo.uuid()];
    assert_eq!(server.match_info(a.id)?.players, 2);
    assert_eq!(server.match_info(b.id)?.players, 1);

    alpha.chat("hello from a").await?;
    until(&mut charlie, chat("hello from a"), sees(in_b.clone())).await?;
    bravo.chat("hello from b").await?;
    until(
        &mut bravo,
        chat("hello from b"),
        either(chat("hello from a"), sees(in_a.clone())),
    )
    .await?;
    alpha.chat("again from a").await?;
    until(
        &mut alpha,
        chat("again from a"),
        either(chat("hello from b"), sees(in_b.clone())),
    )
    .await?;

    // A host message for match A goes through the tick queue to A only.
    let a_id = a.id;
    let (_, sent) = server
        .commands()
        .try_enqueue(move |ctx| ctx.broadcast_to_match(a_id, "round starts in a"))?
        .wait()
        .await?;
    assert_eq!(sent, 2);
    until(
        &mut charlie,
        system("round starts in a"),
        sees(in_b.clone()),
    )
    .await?;
    // Bravo's echo follows anything already sent to Bravo.
    bravo.chat("still in b").await?;
    until(
        &mut bravo,
        chat("still in b"),
        either(system("round starts in a"), sees(in_a.clone())),
    )
    .await?;

    // Use the same name and deliberately list both teams for both bars.
    // The engine must filter delivery and give each match its own registry.
    let everyone = [alpha.uuid(), charlie.uuid(), bravo.uuid()];
    let b_id = b.id;
    let (_, (a_bar, b_bar)) = server
        .commands()
        .try_enqueue(move |ctx| {
            (
                ctx.add_match_bossbar(a_id, "round", "A", &everyone),
                ctx.add_match_bossbar(b_id, "round", "B", &everyone),
            )
        })?
        .wait()
        .await?;
    let a_bar = a_bar.ok_or("missing A bar")?;
    let b_bar = b_bar.ok_or("missing B bar")?;
    assert_ne!(a_bar, b_bar);
    let added = |id| move |event: &BotEvent| event == &BotEvent::BossbarAdded(id);
    until(&mut alpha, added(a_bar), added(b_bar)).await?;
    until(&mut bravo, added(b_bar), added(a_bar)).await?;
    alpha.chat("after bars").await?;
    until(&mut alpha, chat("after bars"), added(b_bar)).await?;

    // Blocks, entities and scheduled ticks change only in match A.
    assert_eq!(server.set_match_block(a.id, SURFACE, AIR).await?, base);
    let below = server.match_block(a.id, BELOW).await?;
    let stand = server
        .spawn_match_entity(a.id, "armor_stand", [3.5, -60.0, 3.5])
        .await?;
    server.schedule_match_tick(a.id, BELOW, 250).await?;
    assert_eq!(server.match_block(a.id, SURFACE).await?, AIR);
    assert_eq!(server.match_block(b.id, SURFACE).await?, base);
    assert!(server.match_has_entity(a.id, stand)?);
    assert!(!server.match_has_entity(b.id, stand)?);
    assert!(server.match_tick_scheduled(a.id, BELOW).await?);
    assert!(!server.match_tick_scheduled(b.id, BELOW).await?);
    assert_eq!(hash_tree(&source)?, published);
    assert_eq!(files(&instance)?, startup);

    // Reset A during play. Its players are sent away. B keeps running.
    server.start_match(a.id)?;
    let requested = Instant::now();
    let (reset, ready) = server.reset_match(a.id).await?;
    for bot in [&mut alpha, &mut charlie] {
        bot.wait_for(|e| matches!(e, BotEvent::Disconnect { .. }), WAIT)
            .await?;
    }
    assert_eq!((reset.state, reset.resets), (MatchState::Ready, 1));
    assert_eq!(server.match_block(a.id, SURFACE).await?, base);
    assert_eq!(server.match_block(a.id, BELOW).await?, below);
    assert!(!server.match_has_entity(a.id, stand)?);
    assert!(!server.match_tick_scheduled(a.id, BELOW).await?);
    // A late write to B after the reset still stays in B.
    server.set_match_block(b.id, SURFACE, AIR).await?;
    assert_eq!(server.match_block(a.id, SURFACE).await?, base);
    assert_eq!(server.match_info(b.id)?.players, 1);

    // The placement survives the reset, so the reset match is joinable at once.
    let mut back = join(&server, "Alpha").await?;
    let rejoined = requested.elapsed();
    println!(
        "arena reset: ready after {:.1} ms, player back in after {:.1} ms (5x5 pinned chunks)",
        ready.as_secs_f64() * 1e3,
        rejoined.as_secs_f64() * 1e3,
    );
    assert!(ready < Duration::from_secs(1), "reset took {ready:?}");
    back.chat("back in a").await?;
    until(&mut back, chat("back in a"), sees(in_b)).await?;
    let (_, removed) = server
        .commands()
        .try_enqueue(move |ctx| {
            (
                ctx.remove_match_bossbar(a_id, "round"),
                ctx.remove_match_bossbar(b_id, "round"),
            )
        })?
        .wait()
        .await?;
    assert_eq!(removed, (false, true), "only B kept its bar");
    until(
        &mut bravo,
        |e| *e == BotEvent::BossbarRemoved(b_bar),
        added(a_bar),
    )
    .await?;
    drop(back);

    server.close_match(a.id).await?;
    server.close_match(b.id).await?;
    bravo
        .wait_for(|e| matches!(e, BotEvent::Disconnect { .. }), WAIT)
        .await?;
    assert!(server.matches()?.is_empty());
    assert_eq!(server.match_slots().map(|s| s.used), Some(0));
    assert!(matches!(
        server.reset_match(a.id).await,
        Err(ArenaError::UnknownMatch)
    ));
    assert_eq!(files(&instance)?, startup);
    timeout(WAIT, server.shutdown()).await??;
    assert_eq!(hash_tree(&source)?, published);
    Ok(())
}

// Far beyond the pinned area and the rings its load tickets keep in memory.
const FAR: [i32; 3] = [40 * 16 + 8, 64, -40 * 16 + 8];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_outside_the_pinned_area_survive_unloading() -> Result {
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(root.path().join("arena"))).await?;
    let id = server
        .create_match(MatchTemplate {
            map: "far".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    let chunk = [FAR[0] >> 4, FAR[2] >> 4];

    // The write loads the chunk and its neighbors only while it runs.
    assert_eq!(server.set_match_block(id, FAR, STONE).await?, AIR);
    let deadline = Instant::now() + WAIT;
    while server.match_chunk_loaded(id, chunk)? || server.match_info(id)?.kept_chunks == 0 {
        assert!(
            Instant::now() < deadline,
            "the changed chunk never unloaded"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The unchanged neighbors were dropped. Only the changed chunk is kept.
    assert_eq!(server.match_info(id)?.kept_chunks, 1);
    assert_eq!(server.match_block(id, FAR).await?, STONE);

    // A tick scheduled in an otherwise pristine chunk is itself a write.
    let pending = [FAR[0] + 160, FAR[1], FAR[2]];
    server.schedule_match_tick(id, pending, 250).await?;
    let deadline = Instant::now() + WAIT;
    while server.match_chunk_loaded(id, [pending[0] >> 4, pending[2] >> 4])?
        || server.match_info(id)?.kept_chunks < 2
    {
        assert!(
            Instant::now() < deadline,
            "the pending tick was lost on unload"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(server.match_tick_scheduled(id, pending).await?);

    // A reset still discards the change with the old world.
    server.reset_match(id).await?;
    assert_eq!(server.match_info(id)?.kept_chunks, 0);
    assert_eq!(server.match_block(id, FAR).await?, AIR);
    assert!(!server.match_tick_scheduled(id, pending).await?);
    server.close_match(id).await?;
    timeout(WAIT, server.shutdown()).await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slots_bound_matches_and_unplaced_players_wait_apart() -> Result {
    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(root.path().join("arena"))).await?;
    let empty = MatchTemplate {
        map: "void".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(server.create_match(empty.clone()).await?.id);
    }
    assert!(matches!(
        server.create_match(empty.clone()).await,
        Err(ArenaError::Full)
    ));
    assert_eq!(server.match_slots().map(|s| s.free()), Some(0));

    assert!(matches!(
        server
            .create_match(MatchTemplate {
                map: "Not a name".into(),
                ..empty.clone()
            })
            .await,
        Err(ArenaError::Template(_))
    ));

    // An unplaced player waits in the empty primary world, apart from matches.
    server.place_player(offline_uuid("Player"), ids[1])?;
    let mut player = join(&server, "Player").await?;
    let mut stranger = join(&server, "Stranger").await?;
    assert_eq!(server.match_info(ids[1])?.players, 1);
    assert!(server.matches()?.iter().map(|m| m.players).sum::<usize>() == 1);
    stranger.chat("from staging").await?;
    until(
        &mut stranger,
        chat("from staging"),
        sees(vec![player.uuid()]),
    )
    .await?;
    player.chat("from a match").await?;
    until(
        &mut player,
        chat("from a match"),
        either(chat("from staging"), sees(vec![stranger.uuid()])),
    )
    .await?;
    assert!(matches!(
        server.place_player(offline_uuid("Stranger"), MatchId(99)),
        Err(ArenaError::UnknownMatch)
    ));

    // Closing frees the slot and the placement. The player is sent away.
    server.close_match(ids[1]).await?;
    player
        .wait_for(|e| matches!(e, BotEvent::Disconnect { .. }), WAIT)
        .await?;
    assert_eq!(server.unplace_player(offline_uuid("Player"))?, None);
    let replacement = server.create_match(empty).await?;
    assert!(!ids.contains(&replacement.id));
    assert_eq!(server.matches()?.len(), 4);
    timeout(WAIT, server.shutdown()).await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_profiles_do_not_host_matches() -> Result {
    let root = tempfile::tempdir()?;
    let mut config = Distro::Arena.settings();
    config.arena = None;
    config.data_dir = root.path().join("plain");
    config.port = 0;
    config.online_mode = false;
    let server = Engine::start(config).await?;
    assert_eq!(server.match_slots(), None);
    assert!(matches!(server.matches(), Err(ArenaError::NotArena)));
    let mut bot = join(&server, "Plain").await?;
    bot.chat("no placement needed").await?;
    bot.wait_for(chat("no placement needed"), WAIT).await?;
    timeout(WAIT, server.shutdown()).await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scene_signals_require_the_viewers_match_and_current_emit_permission() -> Result {
    use atoll_pumpkin::{EMIT_PERMISSION, SceneContent, SceneEvent};
    use atoll_types::{ContentId, InstanceId, PlayerId};
    use atoll_wire::hud::HudPacket;
    use serde_json::json;

    let root = tempfile::tempdir()?;
    let server = Engine::start(arena(root.path().join("arena"))).await?;
    let slot = server
        .create_match(MatchTemplate {
            map: "duel".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    server.start_match(slot)?;
    let (_menus, _menu_events) = server.install_menus();
    let (events, mut signals) = tokio::sync::mpsc::channel(1);
    let id = ContentId::generate();
    let scene = serde_json::from_value(json!({
        "duration_ticks": 1200, "cancellation": "runtime_only",
        "tracks": [
            {"kind":"event","cues":[{"tick":0,"value":"entered"}]},
            {"kind":"event","cues":[{"tick":0,"value":"ready"}]},
            {"kind":"text","cues":[{"tick":0,"value":[{"text":"After signals"}]}]}
        ]
    }))?;
    server.install_scenes(SceneContent {
        scenes: [(id, ("demo:intro".parse()?, scene))].into(),
        events: Some(events),
        ..Default::default()
    })?;
    server.place_player(offline_uuid("Contestant"), slot)?;
    let mut member = join(&server, "Contestant").await?;
    let mut outside = join(&server, "Visitor").await?;
    let instance = InstanceId::generate();
    let play = async |bot: &mut Bot, allowed| -> Result {
        let player = bot.uuid();
        timeout(WAIT, async {
            loop {
                let ready = server
                    .commands()
                    .try_enqueue(move |ctx| ctx.observer_snapshot(player, instance).is_some())?;
                if ready.wait().await?.1 {
                    return Result::Ok(());
                }
            }
        })
        .await??;
        server.set_player_permission(player, EMIT_PERMISSION, allowed);
        server.play_scene(player, id)?;
        // This cue follows both event tracks on the same tick.
        bot.wait_for(
            |event| {
                matches!(event, BotEvent::Hud(HudPacket::Title(text))
            if text == "After signals")
            },
            WAIT,
        )
        .await?;
        assert!(server.stop_scene(player));
        Ok(())
    };
    play(&mut outside, true).await?;
    assert!(signals.is_empty());
    // Keep the first cue in the one-entry channel until the tick ends.
    // The title after the second cue must still arrive, without a duplicate.
    let drain = async {
        timeout(WAIT, async {
            while signals.is_empty() {
                server.commands().try_enqueue(|_| ())?.wait().await?;
            }
            server.commands().try_enqueue(|_| ())?.wait().await?;
            Result::Ok(signals.try_recv()?)
        })
        .await?
    };
    let (played, first) = tokio::join!(play(&mut member, true), drain);
    played?;
    let current = server.scene_event_check();
    let first = first?;
    for (signal, name) in [(first.clone(), "entered"), (signals.try_recv()?, "ready")] {
        assert!(current(&signal));
        assert_eq!(
            signal,
            SceneEvent {
                player: PlayerId(member.uuid()),
                slot,
                resets: 0,
                entity_id: member.entity_id(),
                name: name.into(),
            }
        );
    }
    play(&mut member, false).await?;
    assert!(!current(&first), "permission was revoked after enqueue");
    assert!(signals.is_empty());
    drop(signals);
    server.set_player_permission(member.uuid(), EMIT_PERMISSION, true);
    server.play_scene(member.uuid(), id)?;
    timeout(WAIT, async {
        while server.active_scenes() != 0 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;
    assert!(!server.stop_scene(member.uuid()));
    assert!(current(&first));
    let (fresh, _) = server.reset_match(slot).await?;
    assert_eq!(fresh.resets, 1);
    server.start_match(slot)?;
    let rejoined = join(&server, "Contestant").await?;
    server.set_player_permission(rejoined.uuid(), EMIT_PERMISSION, true);
    let mut stale = first;
    assert!(!current(&stale));
    stale.entity_id = rejoined.entity_id();
    assert!(
        !current(&stale),
        "old world incarnation passed the dispatch check"
    );
    stale.resets = fresh.resets;
    assert!(current(&stale));
    rejoined.disconnect().await?;
    outside.disconnect().await?;
    server.shutdown().await?;
    Ok(())
}
