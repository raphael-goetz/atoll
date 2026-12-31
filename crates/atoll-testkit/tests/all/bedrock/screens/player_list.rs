use super::*;
use atoll_pumpkin::HudContent;
use atoll_wire::hud::HudPacket;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_list_captions_update_in_place_in_the_viewers_language() -> Result<()> {
    scenario(captions).await
}

async fn captions(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let huds = server.install_huds(HudContent {
        registry: Arc::default(),
        release: None,
        direct_pack: false,
    })?;
    let (mut java, bed) = join(server, address).await?;
    let show = |count: usize| {
        huds.update_player_lists(|viewer| {
            let locale = huds.locale(viewer)?;
            let (greeting, members) = if locale.starts_with("de") {
                ("Willkommen", "Spieler")
            } else {
                ("Welcome", "Players")
            };
            Some([
                json!({"text":greeting}),
                json!({"text":format!("{members} {count}")}),
            ])
        })
    };
    show(2)?;
    java.wait_for(|e| matches!(e, BotEvent::Hud(HudPacket::PlayerList{ header,footer }) if header=="Welcome" && footer=="Players 2"), WAIT).await?;
    bed.wait_until(
        |s| {
            s.bars
                .values()
                .any(|b| b.title.contains("Willkommen") && b.title.contains("Spieler 2"))
        },
        WAIT,
    )
    .await?;
    let bar = *bed.state().bars.keys().next().context("missing list bar")?;
    show(3)?;
    java.wait_for(
        |e| matches!(e,BotEvent::Hud(HudPacket::PlayerList{footer,..}) if footer=="Players 3"),
        WAIT,
    )
    .await?;
    bed.wait_until(
        |s| {
            s.bars.len() == 1
                && s.bars
                    .get(&bar)
                    .is_some_and(|b| b.title.contains("Spieler 3"))
        },
        WAIT,
    )
    .await?;
    huds.update_player_lists(|_| None)?;
    java.wait_for(|e| matches!(e,BotEvent::Hud(HudPacket::PlayerList{header,footer}) if header.is_empty() && footer.is_empty()),WAIT).await?;
    bed.wait_until(|s| s.bars.is_empty(), WAIT).await?;
    Ok(())
}
