//! Match commands use the same presentation adapter as released HUDs.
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
    let (java, bed) = join(server, address).await?;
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
    java.wait_for(
        |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&entity_id)),
        WAIT,
    )
    .await?;
    bed.wait_until(|s| !s.entities.contains_key(&bolt), WAIT)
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
