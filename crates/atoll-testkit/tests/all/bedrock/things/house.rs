//! The game boundary used by Ghost House, without running a guest or
//! requiring its published art. The two sockets share one isolated match.

use std::{collections::BTreeSet, net::SocketAddr};

use anyhow::{Context, Result, ensure};
use atoll_pumpkin::{
    Distro, Engine, MatchId, MatchTemplate, RunningEngine, game_block_state, game_prop_slot,
};
use atoll_testkit::{Bot, BotEvent, BotOptions, bedrock};
use atoll_types::{
    PlayerId,
    play::{MatchInput, PlayerAction, Presentation, PropBody, PropChange, PropTransform, Status},
};
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    arena::offline_uuid,
    bedrock::{WAIT, scenario_with, world::near},
    items,
};

const HEAD: i16 = 12142;
const HAND: i16 = 12143;
const EYES: i16 = 12144;
const ORIGIN: [f64; 3] = [1.5, 66.62, 2.5];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn match_shows_gear_moving_shroud_private_key_vaults_and_lamps() -> Result<()> {
    scenario_with(Distro::Arena.settings(), house).await
}

fn show(slot: u8, viewer: Option<Uuid>, item: String) -> Presentation {
    Presentation::Prop {
        viewer,
        slot,
        change: PropChange::Show(PropBody {
            item,
            at: ORIGIN,
            yaw: 0.,
            pitch: 0.,
            scale: 0.625,
            full_bright: slot != 0,
            transform: if viewer.is_some() {
                PropTransform::Fixed
            } else {
                PropTransform::Head
            },
        }),
    }
}

async fn house(server: &RunningEngine, address: SocketAddr) -> Result<()> {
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
    let options = bedrock::BotOptions::named("East");
    let east = options.uuid();
    let west = offline_uuid("West");
    for player in [west, east] {
        server.place_player(player, id)?;
    }
    server
        .install_items(items::registry(&[1, 2, 4], false)?, "en")
        .await?;
    let mut java = Bot::connect(
        server.local_addr(),
        BotOptions {
            observe_chunks: true,
            connect_timeout: WAIT,
            ..BotOptions::named("West")
        },
    )
    .await?;
    java.first_batch_at(WAIT).await?;
    let bed = bedrock::Bot::connect(address, options).await?;
    ensure!(bed.uuid() == east);
    let head = items::id(4)?.to_string();
    let hand = items::id(1)?.to_string();
    let eyes = items::id(2)?.to_string();
    let index = json!({
        "entries": {
            (head.clone()):{"name":"atoll:shroud","number":HEAD},
            (hand.clone()):{"name":"atoll:weapon","number":HAND},
            (eyes.clone()):{"name":"atoll:eyes","number":EYES}
        },
        "items":{
            (head.clone()):{"minecraft:max_stack_size":1},
            (hand.clone()):{"minecraft:max_stack_size":1},
            (eyes.clone()):{"minecraft:max_stack_size":1}
        },
        "blocks":{}, "entities":{}
    });
    server.bedrock_test_index(PlayerId(east), &serde_json::to_vec(&index)?)?;
    server.set_player_permission(west, "port:item.crown", true);
    bed.wait_until(|s| s.terrain.block([1, 64, 1]).is_some(), WAIT)
        .await?;
    timeout(WAIT, async {
        loop {
            let (_, ready) = server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.game_actions(id)
                        .is_some_and(|game| game.recipient(west) && game.recipient(east))
                })?
                .wait()
                .await?;
            if ready {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("both clients in the match")??;
    let stone = game_block_state("minecraft:stone").context("stone")?;
    let (_, ready) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            game.tick(Some((1, 1)));
            for x in 0..=2 {
                ctx.set_block_in_match(id, [x, 64, 1], stone)?;
            }
            Some(
                ctx.teleport_in_match(id, west, [0.5, 65., 1.5])
                    && ctx.teleport_in_match(id, east, [2.5, 65., 1.5]),
            )
        })?
        .wait()
        .await?;
    ensure!(ready == Some(true), "move the two players onto the stage");
    java.wait_for(
        |e| matches!(e, BotEvent::PositionSync {position,..} if near(*position, [0.5,65.,1.5])),
        WAIT,
    )
    .await?;
    bed.wait_until(|s| near(s.position, [2.5, 65., 1.5]), WAIT)
        .await?;
    let (_, accepted) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            game.tick(Some((1, 1)));
            Some(
                ctx.equip_in_match(id, west, &[(0, &hand, 1), (39, &head, 1)])
                    && ctx.equip_in_match(id, east, &[(1, &hand, 1)])
                    && game.player(PlayerAction::Effect {
                        player: west,
                        kind: Status::Invisibility,
                        ticks: 72_000,
                        level: 1,
                    })
                    && game.present(show(2, Some(east), hand))
                    && game.present(show(0, None, head))
                    && game.present(show(1, None, eyes)),
            )
        })?
        .wait()
        .await?;
    ensure!(accepted == Some(true), "match rejected a kit or prop");
    // Both kits and prop pairing can be deferred while the client loads.
    timeout(WAIT, async {
        loop {
            let (_, ready) = server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.game_actions(id)?.tick(Some((1, 1)));
                    Some(
                        ctx.match_inventory(id, west)?.len() == 2
                            && ctx.match_inventory(id, east)?.len() == 1,
                    )
                })?
                .wait()
                .await?;
            if ready == Some(true) {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("both match kits equipped")??;
    let mut displays = [None; 3];
    java.wait_for(
        |e| {
            if let BotEvent::DisplaySpawned {
                entity_id,
                uuid,
                position,
            } = e
                && let Some(slot @ 0..=2) = game_prop_slot(*uuid)
                && near(*position, ORIGIN)
            {
                displays[usize::from(slot)] = Some(*entity_id);
            }
            displays[0].is_some() && displays[1].is_some()
        },
        WAIT,
    )
    .await
    .context("public head and eyes")?;
    let [Some(body), Some(eyes), None] = displays else {
        anyhow::bail!("wrong prop audience {displays:?}");
    };
    let player = java.entity_id();
    bed.wait_until(
        |s| {
            let hat = |id| s.armor.get(&id).and_then(|gear| gear.first()).map(|i| i.id);
            hat(body) == Some(HEAD)
                && hat(eyes) == Some(EYES)
                && s.entities.get(&body).is_some_and(|e| e.mark == 0)
                && s.entities.get(&eyes).is_some_and(|e| e.mark == 1)
                && hat(player) == Some(HEAD)
                && s.entities
                    .get(&player)
                    .filter(|e| e.invisible)
                    .and_then(|e| e.item.as_ref())
                    .is_some_and(|i| i.id == HAND)
                && s.inventory().get(1).is_some_and(|i| i.id == HAND)
                && s.entities.values().any(|e| {
                    e.kind == "minecraft:item"
                        && near(e.position, ORIGIN)
                        && e.item.as_ref().is_some_and(|i| i.id == HAND)
                })
        },
        WAIT,
    )
    .await
    .with_context(|| {
        let s = bed.state();
        let hats = [body, eyes, player].map(|id| s.armor.get(&id)?.first().map(|i| i.id));
        let props = s
            .entities
            .iter()
            .map(|(id, e)| {
                (
                    *id,
                    &e.kind,
                    e.invisible,
                    e.mark,
                    e.item.as_ref().map(|i| i.id),
                )
            })
            .collect::<Vec<_>>();
        let hand = s.inventory().get(1).map(|i| i.id);
        format!("Head items {hats:?}, hand {hand:?}, actors {props:?}")
    })?;
    reveal(server, id, west, &bed, player, true).await?;
    // Mist removes the wearer and the equipment. Re-pair from live stacks.
    for hidden in [true, false] {
        let (_, changed) = server
            .commands()
            .try_enqueue(move |ctx| {
                ctx.game_actions(id)?
                    .player(PlayerAction::Hide {
                        player: west,
                        viewer: Some(east),
                        hidden,
                    })
                    .then_some(())
            })?
            .wait()
            .await?;
        changed.context("Mist visibility")?;
        bed.wait_until(
            |s| {
                if hidden {
                    !s.entities.contains_key(&player) && !s.armor.contains_key(&player)
                } else {
                    s.entities.get(&player).is_some_and(|e| {
                        e.invisible && e.mark == 2 && e.item.as_ref().is_some_and(|i| i.id == HAND)
                    }) && s
                        .armor
                        .get(&player)
                        .and_then(|gear| gear.first())
                        .is_some_and(|i| i.id == HEAD)
                }
            },
            WAIT,
        )
        .await
        .context("hide and restore the ghost")?;
    }
    reveal(server, id, west, &bed, player, false).await?;
    let (_, moved) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            Some((0..2).all(|slot| {
                game.present(Presentation::Prop {
                    slot,
                    viewer: None,
                    change: PropChange::Glide {
                        to: [2.5, 66.62, 2.5],
                        yaw: 90.,
                        pitch: 10.,
                        ticks: 3,
                    },
                })
            }))
        })?
        .wait()
        .await?;
    ensure!(moved == Some(true));
    java.wait_for(
        |e| {
            matches!(e, BotEvent::DisplayData { entity_id, data }
        if *entity_id == eyes && data.translation == Some([1., 0., 0.]) && data.duration == Some(3))
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            [body, eyes].into_iter().all(|id| {
                s.entities.get(&id).is_some_and(|e| {
                    near(e.position, [2.5, 65.12, 2.5])
                        && e.head_yaw == 90.
                        && e.size == [0.; 2]
                        && e.invisible
                })
            })
        },
        WAIT,
    )
    .await
    .context("shroud and eyes glide together")?;
    pulse(server, id, &mut java, &bed, body, eyes).await?;
    states(server, id, &mut java, &bed).await?;
    let (_, gone) = server
        .commands()
        .try_enqueue(move |ctx| {
            let game = ctx.game_actions(id)?;
            Some((0..=2).all(|slot| {
                game.present(Presentation::Prop {
                    slot,
                    viewer: (slot == 2).then_some(east),
                    change: PropChange::Remove,
                })
            }))
        })?
        .wait()
        .await?;
    ensure!(gone == Some(true));
    java.wait_for(
        |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&eyes)),
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            !s.entities.contains_key(&body)
                && !s.entities.contains_key(&eyes)
                && !s.entities.values().any(|e| e.kind == "minecraft:item")
        },
        WAIT,
    )
    .await?;
    use_and_return_kit(server, id, &bed).await?;
    bed.disconnect().await?;
    java.disconnect().await?;
    Ok(())
}

// The house replaces only the shroud when a reveal begins or ends. Its
// eyes remain a separate bright prop through both changes.
async fn pulse(
    server: &RunningEngine,
    id: MatchId,
    java: &mut Bot,
    bed: &bedrock::Bot,
    mut old: i32,
    eyes: i32,
) -> Result<()> {
    let at = [2.5, 66.62, 2.5];
    for full_bright in [true, false] {
        let item = items::id(4)?.to_string();
        let (_, accepted) = server
            .commands()
            .try_enqueue(move |ctx| {
                let game = ctx.game_actions(id)?;
                game.tick(Some((1, 1)));
                Some(game.present(Presentation::Prop {
                    slot: 0,
                    viewer: None,
                    change: PropChange::Show(PropBody {
                        item,
                        at,
                        yaw: 90.,
                        pitch: 10.,
                        scale: 0.625,
                        full_bright,
                        transform: PropTransform::Head,
                    }),
                }))
            })?
            .wait()
            .await?;
        ensure!(accepted == Some(true), "shroud pulse was refused");
        let BotEvent::DisplaySpawned { entity_id, .. } = java.wait_for(
            |e| matches!(e, BotEvent::DisplaySpawned {uuid,position,..} if game_prop_slot(*uuid) == Some(0) && near(*position, at)), WAIT
        ).await? else {
            anyhow::bail!("missing shroud replacement")
        };
        if full_bright {
            java.wait_for(|e| matches!(e,BotEvent::DisplayData{entity_id:id,data} if *id==entity_id && data.brightness==Some((15<<4)|(15<<20))),WAIT).await?;
        }
        bed.wait_until(
            |s| {
                !s.entities.contains_key(&old)
                    && s.entities.get(&eyes).is_some_and(|e| e.mark == 1)
                    && s.entities
                        .get(&entity_id)
                        .is_some_and(|e| e.mark == i32::from(full_bright))
                    && s.armor
                        .get(&entity_id)
                        .and_then(|gear| gear.first())
                        .is_some_and(|hat| hat.id == HEAD)
            },
            WAIT,
        )
        .await
        .context("shroud changed brightness while eyes stayed lit")?;
        old = entity_id;
    }
    Ok(())
}

async fn reveal(
    server: &RunningEngine,
    id: MatchId,
    west: Uuid,
    bed: &bedrock::Bot,
    entity: i32,
    glowing: bool,
) -> Result<()> {
    let viewer = bed.uuid();
    let (_, accepted) = server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.game_actions(id)?
                .player(PlayerAction::Glow {
                    player: west,
                    viewer,
                    glowing,
                })
                .then_some(())
        })?
        .wait()
        .await?;
    accepted.context("private reveal")?;
    bed.wait_until(
        |s| {
            s.entities.get(&entity).is_some_and(|e| {
                e.invisible
                    && e.mark == if glowing { 2 } else { 0 }
                    && e.name.contains('◆') == glowing
            })
        },
        WAIT,
    )
    .await
    .context("private mark without exposing the invisible player")
}

// The haunted player changes to the weapon in slot one. End the round only
// after the guest's input queue has observed this exact hand and item.
async fn use_and_return_kit(server: &RunningEngine, id: MatchId, bed: &bedrock::Bot) -> Result<()> {
    let expected = MatchInput::ItemUsed {
        player: bed.uuid(),
        item: items::id(1)?.to_string(),
        slot: 1,
    };
    bed.select_hotbar(1).await?;
    bed.use_item(0, 1).await?;
    timeout(WAIT, async {
        loop {
            let (_, inputs) = server
                .commands()
                .try_enqueue(move |ctx| ctx.game_actions(id).map(|game| game.tick(Some((1, 1)))))?
                .wait()
                .await?;
            if inputs.context("lost match")?.contains(&expected) {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("match use of the held weapon")??;
    server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.game_actions(id)?.end_round();
            Some(())
        })?
        .wait()
        .await?
        .1
        .context("round end")?;
    bed.wait_until(
        |s| s.selected == 0 && s.inventory().iter().all(|i| i.id != HAND),
        WAIT,
    )
    .await
    .context("original slot and inventory after the round")?;
    Ok(())
}

async fn states(
    server: &RunningEngine,
    id: MatchId,
    java: &mut Bot,
    bed: &bedrock::Bot,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for (pos, spec) in [
        (
            [1, 65, 3],
            "minecraft:vault[facing=north,ominous=true,vault_state=inactive]",
        ),
        (
            [1, 65, 3],
            "minecraft:vault[facing=north,ominous=true,vault_state=unlocking]",
        ),
        (
            [1, 65, 3],
            "minecraft:vault[facing=north,ominous=false,vault_state=ejecting]",
        ),
        ([2, 65, 3], "minecraft:redstone_lamp[lit=false]"),
        ([2, 65, 3], "minecraft:redstone_lamp[lit=true]"),
    ] {
        let state = game_block_state(spec).context(spec)?;
        let [primary, _] = Engine::bedrock_test_layers(state).context(spec)?;
        ensure!(
            seen.insert(primary),
            "Bedrock collapsed {spec} onto another state"
        );
        server
            .commands()
            .try_enqueue(move |ctx| ctx.set_block_in_match(id, pos, state))?
            .wait()
            .await?
            .1
            .context(spec)?;
        java.wait_for(
            |e| {
                matches!(e, BotEvent::BlocksChanged { states, .. }
            if states.contains(&(pos, state)))
            },
            WAIT,
        )
        .await
        .context(spec)?;
        bed.wait_until(|s| s.terrain.block(pos) == Some(primary), WAIT)
            .await
            .context(spec)?;
    }
    Ok(())
}
