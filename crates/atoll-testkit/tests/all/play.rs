//! A match host driving the same tick boundary the game worker uses. Observe
//! three Java sockets so an accidental world or server broadcast is visible.

use std::{error::Error, sync::Arc, time::Duration};

use atoll_content::{HudCommand, HudHandle, HudHandleId};
use atoll_pumpkin::{
    Distro, Engine, HudContent, HudScope, MatchActions, MatchId, MatchTemplate, RunningEngine,
    TickContext, game_block_state,
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_types::{
    PlayerId, ReleaseId,
    play::{
        Bar, BarColor, Category, Presentation, PropBody, PropChange, PropTransform, Restrictions,
        TitleCard, Weather,
    },
};
use atoll_wire::{
    effects::Effect,
    hud::HudPacket,
    sounds::{SoundPacket, SoundPlace},
};
use tokio::time::timeout;
use uuid::Uuid;

use super::{arena::offline_uuid, hud, items};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(20);
const MARK: &str = "end of game commands";
const BELL: &str = "minecraft:block.note_block.bell";
const HARP: &str = "minecraft:block.note_block.harp";
const STAND: [f64; 3] = [24.5, 65.0, 0.5];
const FLOOR: [i32; 3] = [26, 64, 0];
const ABOVE: [i32; 3] = [26, 65, 0];

async fn join(server: &RunningEngine, id: MatchId, name: &str) -> Result<Bot> {
    server.place_player(offline_uuid(name), id)?;
    let options = BotOptions {
        observe_sounds: true,
        observe_effects: true,
        ..BotOptions::named(name)
    };
    let mut bot = Bot::connect(server.local_addr(), options).await?;
    // Keep login packets in the event stream. A stale cue replayed on the
    // returning connection would otherwise be consumed before we check it.
    bot.first_batch_at(WAIT).await?;
    Ok(bot)
}

async fn boundary(
    server: &RunningEngine,
    id: MatchId,
    step: impl FnOnce(&TickContext<'_>, &MatchActions<'_>) -> bool + Send + 'static,
) -> Result {
    let (_, accepted) = server
        .commands()
        .try_enqueue(move |ctx| {
            let accepted = ctx.game_actions(id).is_some_and(|game| step(ctx, &game));
            ctx.broadcast(MARK);
            accepted
        })?
        .wait()
        .await?;
    assert!(accepted, "the host rejected a command for {id}");
    Ok(())
}

/// A kit waits for a client that is still loading, like the start position.
/// Read it at a boundary, where it is either absent or complete.
async fn equipped(server: &RunningEngine, id: MatchId, player: Uuid) -> Result {
    timeout(WAIT, async {
        loop {
            let (_, kit) = server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.game_actions(id)?.tick(Some((1, 1)));
                    ctx.match_inventory(id, player)
                })?
                .wait()
                .await?;
            if !kit.ok_or("no inventory")?.is_empty() {
                return Ok(());
            }
        }
    })
    .await?
}

#[derive(Debug, Default, PartialEq)]
struct Seen {
    hud: Vec<HudPacket>,
    plays: Vec<(String, SoundPlace)>,
    stops: Vec<String>,
    dust: Vec<i32>,
    bolts: Vec<i32>,
    removed: Vec<i32>,
    props: Vec<(u8, i32)>,
    poses: Vec<(i32, atoll_wire::DisplayData)>,
}

/// The marker follows every effect on each socket, including sockets where
/// the expected result is silence. Do not infer silence from a timeout.
async fn seen(bot: &mut Bot) -> Result<Seen> {
    let mut seen = Seen::default();
    bot.wait_for(
        |event| {
            match event {
                BotEvent::SystemMessage(text) if text == MARK => return true,
                BotEvent::Hud(packet) => seen.hud.push(packet.clone()),
                BotEvent::Heard(SoundPacket::Play { name, place, .. })
                    if name == BELL || name == HARP =>
                {
                    seen.plays.push((name.clone(), *place));
                }
                BotEvent::Heard(SoundPacket::Stop {
                    name: Some(name), ..
                }) => {
                    seen.stops.push(name.clone());
                }
                BotEvent::Effect(Effect::Particles {
                    kind: "dust",
                    count,
                }) => seen.dust.push(*count),
                BotEvent::Effect(Effect::Spawned {
                    entity_id,
                    kind: "lightning_bolt",
                }) => {
                    seen.bolts.push(*entity_id);
                }
                BotEvent::DisplaySpawned {
                    entity_id, uuid, ..
                } => {
                    if let Some(slot) = atoll_pumpkin::game_prop_slot(*uuid) {
                        seen.props.push((slot, *entity_id));
                    }
                }
                BotEvent::DisplayData { entity_id, data } => {
                    seen.poses.push((*entity_id, data.clone()))
                }
                BotEvent::EntitiesRemoved(ids) => seen.removed.extend(ids),
                _ => {}
            }
            false
        },
        WAIT,
    )
    .await?;
    Ok(seen)
}

fn cues(game: &MatchActions<'_>, target: Uuid, outsider: Uuid) -> bool {
    let viewer = Some(target);
    let play = |viewer, name: &str, at| Presentation::Play {
        viewer,
        name: name.into(),
        at,
        channel: Category::Ambient,
        volume: 0.5,
        pitch: 1.5,
    };
    let requests = [
        play(viewer, "block.note_block.bell", None),
        play(None, HARP, Some(STAND)),
        Presentation::Title {
            viewer,
            card: Some(TitleCard {
                text: "Round".into(),
                subtitle: "Begin".into(),
                fade_in: 3,
                stay: 60,
                fade_out: 4,
            }),
        },
        Presentation::ActionBar {
            viewer,
            text: "Find the target".into(),
        },
        Presentation::BossBar {
            viewer: None,
            slot: 1,
            value: Some(Bar {
                text: "Time".into(),
                color: BarColor::Yellow,
                progress: 0.75,
            }),
        },
        Presentation::Dust {
            viewer,
            start: STAND,
            end: Some([26.5, 65.0, 0.5]),
            count: 3,
            spread: 0.125,
            color: 0xcd1234,
        },
        Presentation::Dust {
            viewer: None,
            start: STAND,
            end: None,
            count: 8,
            spread: 0.0,
            color: 0xff0000,
        },
        Presentation::Restrict(Restrictions {
            no_hunger: true,
            no_healing: true,
            no_breaking: true,
            no_placing: true,
            no_drops: true,
        }),
        Presentation::Sky {
            time: 18_000,
            climate: Weather::Thunder,
        },
        Presentation::Lightning { at: STAND },
    ];
    !game.present(play(Some(outsider), BELL, None))
        && requests.into_iter().all(|request| game.present(request))
}

fn check_opening(seen: Seen, private: Option<i32>) -> Result<(Uuid, i32)> {
    let Some((HudPacket::BossAdded { title, uuid }, earlier)) = seen.hud.split_last() else {
        return Err(format!("missing boss bar in {seen:?}").into());
    };
    assert_eq!(title, "Time");
    let shared = (HARP.into(), SoundPlace::Position(STAND));
    if let Some(entity) = private {
        assert_eq!(
            earlier,
            [
                HudPacket::TitleTimes {
                    fade_in: 3,
                    stay: 60,
                    fade_out: 4
                },
                HudPacket::Subtitle("Begin".into()),
                HudPacket::Title("Round".into()),
                HudPacket::ActionBar("Find the target".into()),
            ]
        );
        assert_eq!(
            seen.plays,
            [(BELL.into(), SoundPlace::Entity(entity)), shared]
        );
        assert_eq!(seen.dust, [1, 1, 1, 8]);
    } else {
        assert!(earlier.is_empty());
        assert_eq!(seen.plays, [shared]);
        assert_eq!(seen.dust, [8]);
    }
    assert_eq!(seen.bolts.len(), 1);
    assert!(seen.stops.is_empty());
    Ok((*uuid, seen.bolts[0]))
}

async fn build(bot: &mut Bot, sequence: i32, place: bool) -> Result {
    if place {
        bot.use_item_on(FLOOR, sequence).await?;
    } else {
        bot.break_block(ABOVE, sequence).await?;
    }
    bot.wait_for(
        |event| matches!(event, BotEvent::BlockAck(n) if *n == sequence),
        WAIT,
    )
    .await?;
    Ok(())
}

async fn arena(root: &std::path::Path) -> Result<RunningEngine> {
    let mut config = Distro::Arena.settings();
    config.data_dir = root.join("arena");
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    Ok(Engine::start(config).await?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kit_keeps_its_released_stacks_through_use_a_move_and_a_return() -> Result {
    use atoll_types::play::{MatchInput, PlayerAction};
    use atoll_wire::items::ItemPacket;

    let root = tempfile::tempdir()?;
    let server = arena(root.path()).await?;
    let id = server
        .create_match(MatchTemplate {
            map: "courtyard".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    server.start_match(id)?;
    // Install after world creation, as happens during managed startup.
    server
        .install_items(items::registry(&[1, 4], false)?, "en")
        .await?;
    let mut bot = join(&server, id, "Keeper").await?;
    let player = bot.uuid();
    // Without it, the server takes the helmet off again on the next tick.
    server.set_player_permission(player, "port:item.crown", true);
    let wand = items::id(1)?;
    let crown = items::id(4)?;
    let held = server.describe_item(wand, 1)?;
    let worn = server.describe_item(crown, 1)?;
    let stone = game_block_state("minecraft:stone").ok_or("stone")?;
    boundary(&server, id, move |ctx, game| {
        game.tick(Some((1, 1)));
        let Some(world) = ctx.game_world(id) else {
            return false;
        };
        let Some(item) = world.released_item("port:wand") else {
            return false;
        };
        item == wand.to_string()
            && ctx.set_block_in_match(id, [24, 64, 0], stone).is_some()
            && ctx.set_block_in_match(id, FLOOR, stone).is_some()
            && ctx.set_block_in_match(id, ABOVE, 0).is_some()
            && ctx.teleport_in_match(id, player, STAND)
            && ctx.equip_in_match(id, player, &[(0, &item, 1), (39, &crown.to_string(), 1)])
            && !ctx.equip_in_match(id, player, &[(0, "minecraft:stone", 1), (39, &item, 2)])
            && game.player(PlayerAction::Lock {
                player,
                slot: 0,
                locked: true,
            })
    })
    .await?;
    equipped(&server, id, player).await?;
    let inventory = server.inventory(player)?;
    assert_eq!(inventory.get(&0), Some(&held));
    assert_eq!(inventory.get(&39), Some(&worn));
    bot.wait_for(
        |e| matches!(e, BotEvent::PositionSync { position, .. } if *position == STAND),
        WAIT,
    )
    .await?;
    bot.quick_move(36).await?;
    // A block click alone must deliver both observations. Clients need
    // not send a second air-use packet for the game to see the item.
    build(&mut bot, 1, true).await?;
    let (_, inputs) = server
        .commands()
        .try_enqueue(move |ctx| ctx.game_actions(id).map(|game| game.tick(Some((1, 1)))))?
        .wait()
        .await?;
    assert_eq!(
        inputs.ok_or("missing match")?,
        [
            MatchInput::BlockUsed { player, pos: FLOOR },
            MatchInput::ItemUsed {
                player,
                item: wand.to_string(),
                slot: 0
            },
        ]
    );
    assert_eq!(server.match_block(id, ABOVE).await?, 0);
    boundary(&server, id, move |_, game| {
        game.player(PlayerAction::Cooldown {
            player,
            item: wand.to_string(),
            ticks: 80,
        }) && game.player(PlayerAction::Lock {
            player,
            slot: 0,
            locked: false,
        })
    })
    .await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Item(ItemPacket::Cooldown {group, ticks: 80})
        if group == "port:wand")
        },
        WAIT,
    )
    .await?;
    bot.quick_move(36).await?;
    let slot = timeout(WAIT, async {
        loop {
            let (_, slots) = server
                .commands()
                .try_enqueue(move |ctx| ctx.match_inventory(id, player))?
                .wait()
                .await?;
            if let Some((slot, _, _)) = slots
                .ok_or("no inventory")?
                .into_iter()
                .find(|(slot, name, _)| *slot != 0 && name == &wand.to_string())
            {
                return Ok::<u8, Box<dyn Error>>(slot);
            }
        }
    })
    .await??;
    let later = server.inventory(player)?;
    assert_eq!(later.get(&usize::from(slot)), Some(&held));
    assert_eq!(later.get(&39), Some(&worn));
    bot.disconnect().await?;
    timeout(WAIT, async {
        while server.match_info(id)?.players != 0 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;
    let back = join(&server, id, "Keeper").await?;
    server.set_player_permission(player, "port:item.crown", true);
    boundary(&server, id, move |ctx, _| {
        ctx.equip_in_match(
            id,
            player,
            &[(slot, &wand.to_string(), 1), (39, &crown.to_string(), 1)],
        )
    })
    .await?;
    equipped(&server, id, player).await?;
    let restored = server.inventory(back.uuid())?;
    assert_eq!(restored.get(&usize::from(slot)), Some(&held));
    assert_eq!(restored.get(&39), Some(&worn));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn picture_choice_survives_a_rejoin_without_affecting_other_viewers() -> Result {
    let root = tempfile::tempdir()?;
    let server = arena(root.path()).await?;
    let id = server
        .create_match(MatchTemplate {
            map: "courtyard".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    server.start_match(id)?;
    let mut first = join(&server, id, "Listener").await?;
    let mut second = join(&server, id, "Viewer").await?;
    let preference = |event: &BotEvent| {
        matches!(event, BotEvent::SystemMessage(text)
        if text.contains("Game pictures and lightning"))
    };
    first.command("/pictures off").await?;
    first.wait_for(preference, WAIT).await?;
    first.disconnect().await?;
    timeout(WAIT, async {
        while server.match_info(id)?.players != 1 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;
    let mut back = join(&server, id, "Listener").await?;
    let viewer = back.uuid();
    boundary(&server, id, move |_, game| {
        game.present(Presentation::Picture {
            viewer: Some(viewer),
            hud: "ui:caught".into(),
            fallback: "Caught".into(),
            ticks: 16,
        }) && game.present(Presentation::Lightning { at: STAND })
    })
    .await?;
    let private = seen(&mut back).await?;
    let public = seen(&mut second).await?;
    assert!(private.bolts.is_empty());
    assert_eq!(public.bolts.len(), 1);
    assert!(private.hud.contains(&HudPacket::ActionBar("Caught".into())));
    assert!(!private.hud.iter().any(|e| matches!(e, HudPacket::Title(_))));
    assert!(!public.hud.iter().any(|e| matches!(e, HudPacket::Title(_))));
    back.command("/pictures on").await?;
    back.wait_for(preference, WAIT).await?;
    boundary(&server, id, |_, game| {
        game.present(Presentation::Lightning { at: STAND })
    })
    .await?;
    assert_eq!(seen(&mut back).await?.bolts.len(), 1);
    server.shutdown().await?;
    Ok(())
}

async fn start(root: &tempfile::TempDir) -> Result<(RunningEngine, MatchId, MatchId)> {
    let server = arena(root.path()).await?;
    let template = MatchTemplate {
        map: "courtyard".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    let id = server.create_match(template.clone()).await?.id;
    let other = server.create_match(template).await?.id;
    server.start_match(id)?;
    Ok((server, id, other))
}

fn prop(slot: u8, viewer: Option<Uuid>) -> Presentation {
    Presentation::Prop {
        slot,
        viewer,
        change: PropChange::Show(PropBody {
            item: "minecraft:lantern".into(),
            at: STAND,
            yaw: 0.,
            pitch: 0.,
            scale: 1.,
            full_bright: viewer.is_some(),
            transform: PropTransform::Fixed,
        }),
    }
}

// The client's loaded acknowledgement can follow its first chunk batch.
// Advance the game clock until the expected display arrives.
async fn arrivals(
    server: &RunningEngine,
    id: MatchId,
    bot: &mut Bot,
    count: usize,
) -> Result<Seen> {
    timeout(WAIT, async {
        let mut output = Seen::default();
        loop {
            let frame = seen(bot).await?;
            output.props.extend(frame.props);
            output.poses.extend(frame.poses);
            if output.props.len() >= count {
                return Result::Ok(output);
            }
            boundary(server, id, |_, game| {
                game.tick(None);
                true
            })
            .await?;
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returning_bots_get_the_target_of_public_props_and_no_private_replay() -> Result {
    let root = tempfile::tempdir()?;
    let (server, id, other) = start(&root).await?;
    let mut first = join(&server, id, "Runner").await?;
    let runner = first.uuid();
    boundary(&server, id, move |_, game| {
        game.present(prop(2, None)) && game.present(prop(5, Some(runner)))
    })
    .await?;
    let start = arrivals(&server, id, &mut first, 2).await?;
    let [(2, public), (5, private)] = start.props.as_slice() else {
        return Err(format!("wrong audience: {start:?}").into());
    };
    let (public, private) = (*public, *private);
    assert_ne!(public, private);
    assert_eq!(start.poses.len(), 2);
    assert!(start.poses.iter().all(|(_, p)| p.item_transform == Some(8)));
    boundary(&server, id, |_, game| {
        game.present(Presentation::Prop {
            slot: 2,
            viewer: None,
            change: PropChange::Glide {
                to: [28.5, 65., 0.5],
                yaw: 90.,
                pitch: 0.,
                ticks: 40,
            },
        })
    })
    .await?;
    let glide = seen(&mut first).await?;
    assert_eq!(glide.poses.len(), 1);
    assert_eq!(glide.poses[0].0, public);
    assert_eq!(glide.poses[0].1.duration, Some(40));
    assert!(glide.poses[0].1.brightness.is_some());
    assert_eq!(glide.poses[0].1.translation, Some([4., 0., 0.]));
    first.disconnect().await?;
    timeout(WAIT, async {
        while server.match_info(id)?.players != 0 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;

    // A brand new viewer gets the same public entity at the destination,
    // even after every player who saw its original spawn has left.
    let mut late = join(&server, id, "Late").await?;
    boundary(&server, id, |_, game| {
        game.tick(None);
        true
    })
    .await?;
    let joined = arrivals(&server, id, &mut late, 1).await?;
    assert_eq!(joined.props, [(2, public)]);
    assert_eq!(joined.poses.len(), 1);
    assert_eq!(joined.poses[0].1.translation, glide.poses[0].1.translation);
    assert_eq!(joined.poses[0].1.brightness, glide.poses[0].1.brightness);
    late.disconnect().await?;

    let mut back = join(&server, id, "Runner").await?;
    boundary(&server, id, |_, game| {
        game.tick(None);
        true
    })
    .await?;
    let replay = arrivals(&server, id, &mut back, 1).await?;
    assert_eq!(replay.props, [(2, public)]);
    assert_eq!(replay.poses.len(), 1);
    assert_eq!(replay.poses[0].1.translation, glide.poses[0].1.translation);
    assert_eq!(replay.poses[0].1.duration, Some(0));
    assert_eq!(replay.poses[0].1.brightness, glide.poses[0].1.brightness);
    let mut outsider = join(&server, other, "Visitor").await?;
    boundary(&server, id, |_, game| {
        game.tick(None);
        game.end_round();
        game.clear(None);
        true
    })
    .await?;
    let end = seen(&mut back).await?;
    assert!(end.props.is_empty());
    assert_eq!(
        end.removed
            .iter()
            .filter(|&&entity| entity == public)
            .count(),
        1
    );
    assert!(!end.removed.contains(&private));
    let outside = seen(&mut outsider).await?;
    assert!(
        outside.props.is_empty() && outside.poses.is_empty() && !outside.removed.contains(&public)
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn match_cues_rules_and_world_queries_follow_participants() -> Result {
    let root = tempfile::tempdir()?;
    let (server, id, other) = start(&root).await?;
    let mut first = join(&server, id, "Runner").await?;
    let mut second = join(&server, id, "Builder").await?;
    let mut outside = join(&server, other, "Visitor").await?;
    let (runner, builder, visitor) = (first.uuid(), second.uuid(), outside.uuid());
    let release = ReleaseId::generate();
    let huds = server.install_huds(HudContent {
        registry: Arc::new(hud::registry()?),
        release: Some(release),
        direct_pack: false,
    })?;

    // Work outside ordinary spawn protection. The host can edit the loaded
    // map even while the players are forbidden to build.
    let stone = game_block_state("minecraft:stone").ok_or("stone")?;
    let candle = game_block_state("minecraft:candle[candles=3,lit=true]").ok_or("candle")?;
    let (_, view) = server
        .commands()
        .try_enqueue(move |ctx| {
            let view = ctx.game_world(id)?;
            ctx.set_block_in_match(id, [24, 64, 0], stone)?;
            ctx.set_block_in_match(id, FLOOR, stone)?;
            ctx.set_block_in_match(id, ABOVE, candle)?;
            ctx.teleport_in_match(id, builder, STAND).then_some(())?;
            ctx.equip_in_match(id, builder, &[(0, "minecraft:torch", 1)])
                .then_some(view)
        })?
        .wait()
        .await?;
    let view = view.ok_or("could not prepare match")?;
    second
        .wait_for(
            |e| matches!(e, BotEvent::PositionSync { position, .. } if *position == STAND),
            WAIT,
        )
        .await?;
    assert_eq!(
        view.state("minecraft:candle[lit=true,candles=3]"),
        Some(candle)
    );
    assert_eq!(view.block(ABOVE), Some((candle, false)));
    assert_eq!(view.block([1_000_000, 65, 0]), None);
    assert_eq!(server.match_block(other, ABOVE).await?, 0);
    server.set_match_block(id, ABOVE, 0).await?;
    assert_eq!(view.block(ABOVE), Some((0, true)));

    boundary(&server, id, move |_, game| cues(game, runner, visitor)).await?;
    let (a, flash) = check_opening(seen(&mut first).await?, Some(first.entity_id()))?;
    let (b, other_flash) = check_opening(seen(&mut second).await?, None)?;
    assert_eq!(seen(&mut outside).await?, Seen::default());
    assert_ne!(a, b);
    build(&mut second, 1, true).await?;
    assert_eq!(view.block(ABOVE), Some((0, true)));

    // Both updates are covered by the game. Only the newest line should
    // surface when it releases the action bar.
    let viewer = PlayerId(runner);
    let handle = HudHandle {
        viewer,
        scope: huds.open_scope(viewer, HudScope::Server)?,
        id: HudHandleId::generate(),
    };
    huds.apply(HudCommand::Create {
        handle,
        view: hud::view(release, hud::ACTION, "en", 1),
    })?;
    huds.apply(HudCommand::Update {
        handle,
        view: hud::view(release, hud::ACTION, "en", 2),
    })?;

    // Clear just the departing player's claims. Repeating the operation
    // must not send duplicate removals or affect the remaining participant.
    boundary(&server, id, move |_, game| {
        let accepted = game.present(Presentation::Stop {
            viewer: Some(runner),
            name: Some("block.note_block.bell".into()),
            channel: Some(Category::Ambient),
        });
        game.clear(Some(runner));
        game.clear(Some(runner));
        accepted
    })
    .await?;
    let end = seen(&mut first).await?;
    assert_eq!(end.stops, [BELL, HARP]);
    assert_eq!(
        end.hud,
        [
            HudPacket::ClearTitles,
            HudPacket::ActionBar("Coins 2".into()),
            HudPacket::BossRemoved(a)
        ]
    );
    assert_eq!(end.removed.iter().filter(|&&id| id == flash).count(), 1);
    assert_eq!(seen(&mut second).await?, Seen::default());
    assert_eq!(seen(&mut outside).await?, Seen::default());
    first.disconnect().await?;
    timeout(WAIT, async {
        while server.match_info(id)?.players != 1 || huds.viewer_count() != 0 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Result::Ok(())
    })
    .await??;
    let mut back = join(&server, id, "Runner").await?;
    build(&mut second, 2, true).await?;
    assert_eq!(view.block(ABOVE), Some((0, true)));
    boundary(&server, id, |_, game| {
        game.tick(None);
        game.tick(None);
        game.present(Presentation::Restrict(Restrictions {
            no_breaking: true,
            ..Default::default()
        }))
    })
    .await?;
    let mut remaining = seen(&mut second).await?;
    assert_eq!(
        remaining
            .removed
            .iter()
            .filter(|&&id| id == other_flash)
            .count(),
        1
    );
    remaining.removed.clear();
    assert_eq!(remaining, Seen::default());
    assert_eq!(seen(&mut back).await?, Seen::default());
    assert_eq!(seen(&mut outside).await?, Seen::default());
    build(&mut second, 3, true).await?;
    let torch = game_block_state("minecraft:torch").ok_or("torch")?;
    assert_eq!(view.block(ABOVE).map(|p| p.0), Some(torch));
    build(&mut second, 4, false).await?;
    assert_eq!(view.block(ABOVE).map(|p| p.0), Some(torch));

    boundary(&server, id, |_, game| {
        game.clear(None);
        game.clear(None);
        true
    })
    .await?;
    let end = seen(&mut second).await?;
    assert_eq!(end.hud, [HudPacket::BossRemoved(b)]);
    assert_eq!(end.stops, [HARP]);
    assert!(!end.removed.contains(&other_flash));
    assert_eq!(seen(&mut back).await?, Seen::default());
    assert_eq!(seen(&mut outside).await?, Seen::default());
    build(&mut second, 5, false).await?;
    assert_eq!(view.block(ABOVE), Some((0, true)));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_match_observes_sneaking_sprinting_and_untargeted_swings() -> Result {
    let root = tempfile::tempdir()?;
    let server = arena(root.path()).await?;
    let id = server
        .create_match(MatchTemplate {
            map: "courtyard".into(),
            map_id: None,
            revision: 1,
            snapshot: None,
        })
        .await?
        .id;
    server.start_match(id)?;
    let bot = join(&server, id, "Walker").await?;
    let player = bot.uuid();
    let sample = |expected| {
        let server = &server;
        async move {
            timeout(WAIT, async {
                loop {
                    let (_, observed) = server
                        .commands()
                        .try_enqueue(move |ctx| ctx.game_world(id)?.motion(player))?
                        .wait()
                        .await?;
                    if observed == Some(expected) {
                        return Result::Ok(());
                    }
                }
            })
            .await?
        }
    };
    sample((false, false, 0)).await?;
    bot.input(atoll_wire::serverbound::SNEAK).await?;
    bot.swing().await?;
    sample((true, false, 1)).await?;
    bot.input(0).await?;
    bot.sprint(true).await?;
    bot.swing().await?;
    sample((false, true, 2)).await?;
    server.shutdown().await?;
    Ok(())
}
