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

async fn players(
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_plays_and_stops_the_same_stock_bell_on_both_clients() -> Result<()> {
    scenario_with(Distro::Arena.settings(), bell).await
}

async fn bell(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use atoll_types::play::Category;
    use atoll_wire::sounds::SoundPacket;

    const EVENT: &str = "minecraft:block.note_block.bell";
    let (id, mut java, bed) = players(server, address).await?;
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

async fn round(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let (id, mut java, bed) = players(server, address).await?;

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
