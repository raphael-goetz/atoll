//! Both sides play the generated manor through the network's game.test job.

use super::*;
use atoll_wire::hud::HudPacket;

#[tokio::test]
async fn ghost_house_bots_escape_and_lose_in_the_manor() -> Result<()> {
    let bytes = ghost_guest::bytes()?;
    let home = tempfile::tempdir()?;
    let games = home.path().join("target/games");
    fs::create_dir_all(&games)?;
    fs::write(games.join("ghost-house.wasm"), &bytes)?;
    fs::write(
        games.join("ghost-house.blake3"),
        blake3::hash(&bytes).to_hex().as_bytes(),
    )?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let range = free_ports(24_480..24_500)?;
    let (mut command, fixture) = up(dir.path(), true, true)?;
    if fixture.is_none() && !cfg!(feature = "embed-studio") {
        command
            .arg("--studio-dir")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/studio"));
    }
    command.current_dir(home.path());
    let (network, ready) =
        Network::launch(command, true, &["--game-ports", &range], Stdio::inherit()).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    change(
        &staff,
        "game.scaffold",
        json!({
            "template":"ghost-house", "key":"manor", "name":"Ghost House",
            "values":{"numbers":{"hide_seconds":20, "end_seconds":4, "keys":0, "reconnect_seconds":2}}
        }),
    )
    .await?;
    let report = report_for_game(&staff, "manor").await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let play = report["report"]["levels"][3]["detail"]
        .as_str()
        .context("missing playability detail")?;
    ensure!(
        play.contains("haunted won") && play.contains("ghost won"),
        "{report}"
    );
    // Use only the room made by the deploy. A repeat visit must go through
    // matchmaking again, not reclaim the first round's seat.
    let built = change(&staff, "game.deploy", json!({"key":"manor"})).await?;
    game_server(&staff, &ready.network_id, "manor", &built["component"]).await?;
    play_alone(&ready).await?;
    timeout(WAIT * 3, async {
        loop {
            let queues = staff
                .read::<Value>("queue.inspect", &json!({"network_id": ready.network_id}))
                .await?
                .output;
            if queues["matches"]
                .as_array()
                .context("missing matches")?
                .is_empty()
            {
                return Ok::<(), anyhow::Error>(());
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .context("waiting for the first solo round to retire")??;
    play_alone(&ready).await?;
    network.shutdown().await
}

async fn play_alone(ready: &Ready) -> Result<()> {
    let mut solo = Bot::connect(
        ready.public,
        BotOptions {
            host: Some("game-manor.localhost".into()),
            ..BotOptions::named("Walker")
        },
    )
    .await?;
    let (mut waiting, mut title, mut subtitle, mut turns) = (false, false, false, false);
    solo.wait_for(
        |event| {
            match event {
                BotEvent::SystemMessage(text) => waiting |= text.contains("3 seconds for others"),
                BotEvent::Hud(HudPacket::Title(text)) => title |= text == "You are alone",
                BotEvent::Hud(HudPacket::Subtitle(text)) => subtitle |= text == "The house is not",
                BotEvent::Hud(
                    HudPacket::BossAdded { title, .. } | HudPacket::BossTitle { title, .. },
                ) => {
                    turns |= title.contains("Turns 0/3");
                }
                _ => {}
            }
            waiting && title && subtitle && turns
        },
        WAIT * 3,
    )
    .await
    .with_context(|| {
        format!("solo opening: waiting={waiting} title={title} subtitle={subtitle} turns={turns}")
    })?;
    solo.disconnect().await?;
    Ok(())
}
