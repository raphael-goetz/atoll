//! Compare the actual packets delivered to two players in the same world.
mod game;
mod menus;
mod pictures;
mod player_list;
mod scenes;
mod sounds;

use super::*;
use atoll_types::{PlayerId, ReleaseId};
use std::sync::Arc;

async fn join(server: &RunningEngine, address: SocketAddr) -> Result<(Bot, bedrock::Bot)> {
    join_with_terrain(server, address, false).await
}

async fn join_with_terrain(
    server: &RunningEngine,
    address: SocketAddr,
    observe_chunks: bool,
) -> Result<(Bot, bedrock::Bot)> {
    let (java, bed) = tokio::try_join!(
        async {
            Bot::connect(
                server.local_addr(),
                BotOptions {
                    observe_chunks,
                    observe_sounds: true,
                    observe_effects: true,
                    connect_timeout: WAIT,
                    ..BotOptions::named("Reader")
                },
            )
            .await
            .context("Java login")
        },
        async {
            bedrock::Bot::connect(
                address,
                bedrock::BotOptions {
                    locale: "de_DE".into(),
                    ..bedrock::BotOptions::named("Leser")
                },
            )
            .await
            .context("Bedrock login")
        }
    )?;
    bed.wait_until(|s| s.health > 0., WAIT).await?;
    Ok((java, bed))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_lines_keep_their_ids_and_each_players_language() -> Result<()> {
    scenario(hud_lines).await
}

async fn hud_lines(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    use crate::hud::{ACTION, BOSS, SIDEBAR, SUBTITLE, TITLE, registry, view};
    use atoll_content::{HudCommand, HudHandle, HudHandleId};
    use atoll_pumpkin::{HudContent, HudScope};
    use atoll_wire::hud::HudPacket;
    let release = ReleaseId::generate();
    let huds = server.install_huds(HudContent {
        registry: Arc::new(registry().map_err(|e| anyhow::anyhow!(e.to_string()))?),
        release: Some(release),
        direct_pack: false,
    })?;
    let (mut java, bed) = join(server, address).await?;
    let mut handles = Vec::new();
    let mut scopes = Vec::new();
    for viewer in [PlayerId(java.uuid()), PlayerId(bed.uuid())] {
        let scope = huds.open_scope(viewer, HudScope::Server)?;
        scopes.push((viewer, scope));
        let locale = huds.locale(viewer).context("locale")?;
        for n in [ACTION, BOSS, TITLE, SUBTITLE, SIDEBAR] {
            let handle = HudHandle {
                viewer,
                scope,
                id: HudHandleId::generate(),
            };
            huds.apply(HudCommand::Create {
                handle,
                view: view(release, n, &locale, 3),
            })?;
            handles.push((handle, n, locale.clone()));
        }
    }
    java.wait_for(
        |e| matches!(e,BotEvent::Hud(HudPacket::ActionBar(t)) if t.contains("Coins 3")),
        WAIT,
    )
    .await?;
    java.wait_for(
        |e| matches!(e,BotEvent::Hud(HudPacket::BossAdded{title,..}) if title.contains("Boss 3")),
        WAIT,
    )
    .await?;
    java.wait_for(|e| matches!(e,BotEvent::Hud(HudPacket::Score{display:Some(t),..}) if t.contains("Kills 3")), WAIT).await?;
    // Text and number are separate HUD runs. The formatting reset after
    // each run has no width on the phone. Keep every visible character.
    let visible = |line: &str| line.replace("§r", "");
    bed.wait_until(
        |s| {
            visible(&s.titles.actionbar) == "Münzen 3"
                && visible(&s.titles.title) == "Willkommen 3"
                && visible(&s.titles.subtitle) == "Viel Spaß 3"
                && s.bars.values().any(|b| visible(&b.title) == "Endgegner 3")
                && s.sidebar.is_some()
                && s.scores.get("atoll_hud").is_some_and(|rows| {
                    rows.values().any(|r| {
                        r.label
                            .as_deref()
                            .is_some_and(|t| visible(t) == "Abschüsse 3")
                    })
                })
        },
        WAIT,
    )
    .await
    .context("initial German HUD on all five Bedrock surfaces")?;
    let (bar, row) = {
        let state = bed.state();
        (
            *state.bars.keys().next().context("missing bar")?,
            *state.scores["atoll_hud"]
                .keys()
                .next()
                .context("missing row")?,
        )
    };
    for (handle, n, locale) in handles {
        huds.apply(HudCommand::Update {
            handle,
            view: view(release, n, &locale, 8),
        })?;
    }
    java.wait_for(|e| matches!(e,BotEvent::Hud(HudPacket::Score{display:Some(t),..}) if t.contains("Kills 8")), WAIT).await?;
    bed.wait_until(
        |s| {
            s.bars.len() == 1
                && s.bars
                    .get(&bar)
                    .is_some_and(|b| visible(&b.title) == "Endgegner 8")
                && s.scores.get("atoll_hud").is_some_and(|rows| {
                    rows.len() == 1
                        && rows
                            .get(&row)
                            .and_then(|r| r.label.as_deref())
                            .is_some_and(|t| visible(t) == "Abschüsse 8")
                })
        },
        WAIT,
    )
    .await
    .context("Bedrock updates the same boss bar and sidebar row")?;
    // A released template shares the objective with live handles. Only the
    // changing line should receive a new value, including after a row hides.
    let board = |online: u8| {
        huds.update_sidebars(|viewer| {
            let de = huds.locale(viewer)?.starts_with("de");
            let title = if de { "Hafen" } else { "Harbor" };
            let label = if de { "Spieler" } else { "Players" };
            let mut rows = vec![serde_json::json!({"text": format!("{label} {online}")})];
            if online == 2 {
                rows.push(serde_json::json!({"text":"Bonus"}));
            }
            Some((serde_json::json!({"text":title}), rows))
        })
    };
    board(2)?;
    let BotEvent::Hud(HudPacket::Score { entry, .. }) = java
        .wait_for(
            |e| matches!(e, BotEvent::Hud(HudPacket::Score {display:Some(t),..}) if t=="Players 2"),
            WAIT,
        )
        .await?
    else {
        anyhow::bail!("missing released sidebar")
    };
    bed.wait_until(
        |s| {
            s.sidebar
                .as_ref()
                .is_some_and(|b| b.title.contains("Hafen"))
                && s.scores
                    .get("atoll_hud")
                    .is_some_and(|rows| rows.len() == 3 && rows.contains_key(&row))
        },
        WAIT,
    )
    .await?;
    let fixed = bed.state().scores["atoll_hud"]
        .iter()
        .find_map(|(&id, r)| r.label.as_ref()?.contains("Spieler 2").then_some(id))
        .context("missing released score")?;
    board(3)?;
    java.wait_for(
        |e| {
            matches!(e, BotEvent::Hud(HudPacket::Score {entry:id,display:Some(t),..})
        if id==&entry && t=="Players 3")
        },
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.scores.get("atoll_hud").is_some_and(|rows| {
                rows.len() == 2
                    && rows
                        .get(&fixed)
                        .and_then(|r| r.label.as_ref())
                        .is_some_and(|s| s.contains("Spieler 3"))
                    && rows.contains_key(&row)
            })
        },
        WAIT,
    )
    .await?;
    huds.update_sidebars(|_| None)?;
    java.wait_for(
        |e| matches!(e, BotEvent::Hud(HudPacket::ResetScore{entry:id,..}) if id==&entry),
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.scores
                .get("atoll_hud")
                .is_some_and(|rows| rows.len() == 1 && rows.contains_key(&row))
        },
        WAIT,
    )
    .await?;

    for (viewer, scope) in scopes {
        huds.close_scope(viewer, scope)?;
    }
    bed.wait_until(
        |s| {
            s.bars.is_empty()
                && s.sidebar.is_none()
                && s.titles.title.is_empty()
                && s.titles.actionbar.is_empty()
        },
        WAIT,
    )
    .await?;
    Ok(())
}
