//! Match commands use the same presentation adapter as released HUDs.
mod spectator;

use super::*;
use atoll_pumpkin::{Distro, MatchId, MatchTemplate};
use atoll_types::play::{Bar, BarColor, Presentation};
use atoll_wire::hud::HudPacket;

async fn present(server: &RunningEngine, id: MatchId, cue: Presentation) -> Result<()> {
    let (_, sent) = server
        .commands()
        .try_enqueue(move |ctx| {
            ctx.game_actions(id).is_some_and(|game| {
                game.tick(Some((1, 1)));
                game.present(cue)
            })
        })?
        .wait()
        .await?;
    ensure!(sent, "match rejected presentation");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_updates_one_progress_bar_for_both_players() -> Result<()> {
    scenario_with(Distro::Arena.settings(), round).await
}

async fn round(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (id, mut java, bed) = match_pair(server, address).await?;
    progress(server, id, &mut java, &bed).await
}

async fn match_pair(
    server: &RunningEngine,
    address: SocketAddr,
) -> Result<(MatchId, Bot, bedrock::Bot)> {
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
    let left = crate::arena::offline_uuid("Reader");
    let right = bedrock::BotOptions::named("Leser").uuid();
    for player in [left, right] {
        server.place_player(player, id)?;
    }
    // The Java bot observes rain and thunder with the terrain stream.
    let (java, bed) = join_with_terrain(server, address, true).await?;
    timeout(WAIT, async {
        loop {
            let (_, ready) = server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.game_actions(id)
                        .is_some_and(|game| game.recipient(left) && game.recipient(right))
                })?
                .wait()
                .await?;
            if ready {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("both players in the match")??;
    Ok((id, java, bed))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_plays_and_stops_the_same_stock_bell_on_both_clients() -> Result<()> {
    scenario_with(Distro::Arena.settings(), bell).await
}

async fn bell(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_types::play::Category;
    use atoll_wire::sounds::SoundPacket;

    const EVENT: &str = "minecraft:block.note_block.bell";
    let (id, mut java, bed) = match_pair(server, address).await?;
    present(
        server,
        id,
        Presentation::Play {
            viewer: None,
            name: EVENT.into(),
            at: None,
            channel: Category::Ambient,
            volume: 0.5,
            pitch: 1.5,
        },
    )
    .await?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Heard(SoundPacket::Play {
        name, channel, volume: 0.5, pitch: 1.5, ..
    }) if name == EVENT && channel == "ambient")
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.sounds.iter().any(|e| {
                e.name == "note.bell"
                    && e.volume == 0.5
                    && e.pitch == 1.5
                    && e.attached == Some(s.entity_id as u64)
            })
        },
        WAIT,
    )
    .await?;

    present(
        server,
        id,
        Presentation::Stop {
            viewer: None,
            name: Some(EVENT.into()),
            channel: Some(Category::Ambient),
        },
    )
    .await?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Heard(SoundPacket::Stop {
        name: Some(name), channel: Some(channel)
    }) if name == EVENT && channel == "ambient")
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| s.stopped_sounds.iter().flatten().any(|e| e == "note.bell"),
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn releasing_a_game_notice_keeps_the_released_sidebar_controllable() -> Result<()> {
    scenario_with(Distro::Arena.settings(), notice).await
}

async fn notice(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_pumpkin::HudContent;
    use serde_json::json;
    let huds = server.install_huds(HudContent {
        registry: Arc::default(),
        release: None,
        direct_pack: false,
    })?;
    let (id, mut java, bed) = match_pair(server, address).await?;
    huds.update_sidebars(|_| Some((json!({"text":"Round"}), vec![json!({"text":"Ready"})])))?;
    java.wait_for(
        |e| matches!(e, BotEvent::Hud(HudPacket::Score { display: Some(t), .. }) if t == "Ready"),
        WAIT,
    )
    .await?;
    bed.wait_until(|s| s.sidebar.is_some(), WAIT).await?;
    for (text, visible) in [("Start", true), ("", false)] {
        present(
            server,
            id,
            Presentation::ActionBar {
                viewer: None,
                text: text.into(),
            },
        )
        .await?;
        java.wait_for(
            |e| matches!(e, BotEvent::Hud(HudPacket::ActionBar(t)) if t == text),
            WAIT,
        )
        .await?;
        bed.wait_until(|s| s.titles.actionbar.contains("Start") == visible, WAIT)
            .await?;
    }
    // With no other HUD scopes or captions the sidebar is the last live
    // surface. Dropping its owner would leave it stuck on both clients.
    huds.update_sidebars(|_| None)?;
    java.wait_for(|e| matches!(e, BotEvent::Hud(HudPacket::Objective { name, mode: 1 }) if name == "atoll_hud"), WAIT).await?;
    bed.wait_until(|s| s.sidebar.is_none(), WAIT).await?;
    Ok(())
}

async fn progress(
    server: &RunningEngine,
    id: MatchId,
    java: &mut Bot,
    bed: &bedrock::Bot,
) -> Result<()> {
    let bar = |value| Presentation::BossBar {
        viewer: None,
        slot: 0,
        value,
    };
    present(
        server,
        id,
        bar(Some(Bar {
            text: "Three".into(),
            color: BarColor::Yellow,
            progress: 0.75,
        })),
    )
    .await?;
    let BotEvent::Hud(HudPacket::BossAdded { uuid, .. }) = java
        .wait_for(
            |e| matches!(e,BotEvent::Hud(HudPacket::BossAdded{title,..}) if title=="Three"),
            WAIT,
        )
        .await?
    else {
        anyhow::bail!("missing Java bar")
    };
    bed.wait_until(
        |s| {
            s.bars
                .values()
                .any(|b| b.title.contains("Three") && b.color == 4 && b.progress == 0.75)
        },
        WAIT,
    )
    .await?;
    let key = *bed
        .state()
        .bars
        .keys()
        .next()
        .context("missing Bedrock bar")?;
    present(
        server,
        id,
        bar(Some(Bar {
            text: "One".into(),
            color: BarColor::White,
            progress: 0.25,
        })),
    )
    .await?;
    java.wait_for(|e| matches!(e,BotEvent::Hud(HudPacket::BossTitle{title,uuid:id}) if title=="One" && uuid==*id),WAIT).await?;
    bed.wait_until(
        |s| {
            s.bars.len() == 1
                && s.bars
                    .get(&key)
                    .is_some_and(|b| b.title.contains("One") && b.color == 7 && b.progress == 0.25)
        },
        WAIT,
    )
    .await?;
    present(server, id, bar(None)).await?;
    java.wait_for(
        |e| matches!(e,BotEvent::Hud(HudPacket::BossRemoved(id)) if uuid==*id),
        WAIT,
    )
    .await?;
    bed.wait_until(|s| s.bars.is_empty(), WAIT).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_players_see_the_storm_and_the_trail_then_the_sky_clears() -> Result<()> {
    scenario_with(Distro::Arena.settings(), storm).await
}

async fn storm(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_types::play::Weather;
    use atoll_wire::effects::Effect;

    let (id, mut java, mut bed) = match_pair(server, address).await?;
    let sky = |climate| Presentation::Sky {
        time: 18000,
        climate,
    };
    present(server, id, sky(Weather::Thunder)).await?;
    java.wait_for(
        |e| {
            matches!(
                e,
                BotEvent::Weather {
                    thunder: true,
                    level: 1.
                }
            )
        },
        WAIT,
    )
    .await?;
    bed.wait_until(|s| s.thunder == 1. && s.rain == 1., WAIT)
        .await?;
    let [x, y, z] = bed.position();
    let at = [x, y + 1., z];
    present(
        server,
        id,
        Presentation::Dust {
            viewer: None,
            start: at,
            end: Some([x + 2., y + 1., z]),
            count: 3,
            spread: 0.,
            color: 0x336699,
        },
    )
    .await?;
    for offset in 0..3 {
        java.wait_for(
            |e| {
                matches!(
                    e,
                    BotEvent::Effect(Effect::Particles {
                        kind: "dust",
                        count: 1
                    })
                )
            },
            WAIT,
        )
        .await?;
        bed.wait_for(
            |e| {
                matches!(e, bedrock::Event::Dust {at:sample, color:0xff336699}
            if *sample == [(x + f64::from(offset)) as f32, (y+1.) as f32,z as f32])
            },
            WAIT,
        )
        .await?;
    }
    present(server, id, Presentation::Lightning { at }).await?;
    let BotEvent::Effect(Effect::Spawned { entity_id, .. }) = java
        .wait_for(
            |e| {
                matches!(
                    e,
                    BotEvent::Effect(Effect::Spawned {
                        kind: "lightning_bolt",
                        ..
                    })
                )
            },
            WAIT,
        )
        .await?
    else {
        anyhow::bail!("missing bolt")
    };
    // The bolt belongs to the viewer. Each socket gets its own ID.
    let bedrock::Event::Lightning(bolt) = bed
        .wait_for(|e| matches!(e, bedrock::Event::Lightning(_)), WAIT)
        .await?
    else {
        anyhow::bail!("missing Bedrock bolt")
    };
    // This fixture sends presentations directly and has no guest driver.
    // Advance the match clock at engine boundaries until the bolt expires.
    timeout(WAIT, async {
        while bed.state().entities.contains_key(&bolt) {
            server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.game_actions(id)?.tick(Some((1, 1)));
                    Some(())
                })?
                .wait()
                .await?
                .1
                .context("storm match closed")?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("Bedrock bolt expiry")??;
    java.wait_for(
        |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&entity_id)),
        WAIT,
    )
    .await?;
    present(server, id, sky(Weather::Clear)).await?;
    java.wait_for(
        |e| {
            matches!(
                e,
                BotEvent::Weather {
                    thunder: true,
                    level: 0.
                }
            )
        },
        WAIT,
    )
    .await?;
    bed.wait_until(|s| s.thunder == 0. && s.rain == 0., WAIT)
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caught_uses_the_players_title_picture_and_heartbeat() -> Result<()> {
    scenario_with(Distro::Arena.settings(), caught).await
}

async fn caught(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_content::{ContentId, HudRegistry, RegisteredFont, RegisteredHud};
    use atoll_pumpkin::HudContent;
    use atoll_types::play::Category;
    use atoll_wire::sounds::SoundPacket;
    use serde_json::json;

    let face = ContentId::generate();
    let font: RegisteredFont = serde_json::from_value(json!({
        "id":face,"key":"ghost_house:face","glyphs":{
            "caught":{"character":"\u{e000}","advance":9,"glyph":{
                "kind":"bitmap","height":8,"ascent":7,
                "source":{"path":"ghost_house:textures/font/caught.png","hash":"a".repeat(64)}
            }}
        }
    }))?;
    let panel: RegisteredHud = serde_json::from_value(json!({
        "id":ContentId::generate(),"key":"ghost_house:caught","hud":{
            "surface":"title","width":9,
            "layers":[{"x":0,"y":0,"glyph":{"font":face,"glyph":"caught"}}]
        }
    }))?;
    let _huds = server.install_huds(HudContent {
        release: None,
        direct_pack: true,
        registry: Arc::new(HudRegistry::for_preview(panel, [font])?),
    })?;
    let (id, mut java, bed) = match_pair(server, address).await?;
    server.bedrock_test_index(
        PlayerId(bed.uuid()),
        &serde_json::to_vec(&json!({
            "entries":{},"blocks":{},"items":{},"entities":{},
            "fonts":{"ghost_house:face":{"\u{e000}":"\u{e101}"}}
        }))?,
    )?;
    present(
        server,
        id,
        Presentation::Picture {
            viewer: None,
            hud: "ghost_house:caught".into(),
            fallback: "Caught".into(),
            ticks: 16,
        },
    )
    .await?;
    java.wait_for(
        |e| matches!(e, BotEvent::Hud(HudPacket::Title(t)) if t.contains('\u{e000}')),
        WAIT,
    )
    .await?;
    bed.wait_until(|s| s.titles.title.contains('\u{e101}'), WAIT)
        .await?;

    let heart = "minecraft:entity.warden.heartbeat";
    present(
        server,
        id,
        Presentation::Play {
            viewer: None,
            name: heart.into(),
            channel: Category::Hostile,
            at: None,
            volume: 1.,
            pitch: 1.,
        },
    )
    .await?;
    java.wait_for(
        |e| matches!(e, BotEvent::Heard(SoundPacket::Play{name,..}) if name == heart),
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| s.sounds.iter().any(|e| e.name == "mob.warden.heartbeat"),
        WAIT,
    )
    .await?;
    present(
        server,
        id,
        Presentation::Stop {
            viewer: None,
            name: Some(heart.into()),
            channel: Some(Category::Hostile),
        },
    )
    .await?;
    java.wait_for(
        |e| matches!(e, BotEvent::Heard(SoundPacket::Stop{name:Some(name),..}) if name == heart),
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.stopped_sounds
                .iter()
                .flatten()
                .any(|n| n == "mob.warden.heartbeat")
        },
        WAIT,
    )
    .await?;
    Ok(())
}
