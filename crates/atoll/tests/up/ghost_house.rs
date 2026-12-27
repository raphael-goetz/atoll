//! Both sides play the generated manor through the network's game.test job.

use super::*;
use atoll_wire::{
    hud::HudPacket,
    items::{ItemPacket, SlotStack},
    packs::Status,
};

#[tokio::test]
async fn ghost_house_bots_escape_and_lose_in_the_manor() -> Result<()> {
    run_manor(Visit::Solo).await
}

#[tokio::test]
async fn ghost_house_two_bots_wait_for_the_draw() -> Result<()> {
    run_manor(Visit::Pair).await
}

#[tokio::test]
#[ignore = "Runs two published solo matches with the full hiding, hunting and result clocks"]
async fn ghost_house_published_solo_plays_two_whole_rounds() -> Result<()> {
    run_manor(Visit::PublishedSolo).await
}

enum Visit {
    Solo,
    PublishedSolo,
    Pair,
}

async fn run_manor(visit: Visit) -> Result<()> {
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
    let mut input = json!({"template":"ghost-house", "key":"manor", "name":"Ghost House"});
    match visit {
        Visit::Solo => {
            input["values"] = json!({"numbers":{
                "hide_seconds":20, "end_seconds":4, "keys":0, "reconnect_seconds":2
            }});
        }
        Visit::PublishedSolo => {}
        Visit::Pair => {
            input["values"] = json!({"players":2,"numbers":{
                "house":0, "hide_seconds":20, "end_seconds":4, "turns":1
            }});
        }
    }
    let written = change(&staff, "game.scaffold", input).await?;
    if matches!(visit, Visit::Pair) {
        let scenario = &written["manifest"]["scenario"];
        ensure!(scenario["players"] == 2, "{scenario}");
        // Both bots wait through the wish and the gift choice on either route.
        for route in ["steps", "failure"] {
            ensure!(
                scenario[route][0] == json!({"act":{"do":"hear","text":"The hunt begins"}}),
                "{scenario}"
            );
        }
    }
    let report = report_for_game(&staff, "manor").await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let play = report["report"]["levels"][3]["detail"]
        .as_str()
        .context("missing playability detail")?;
    ensure!(
        play.contains("haunted won") && play.contains("ghost won"),
        "{report}"
    );
    if matches!(visit, Visit::Pair) {
        let timeline = report["timeline"].as_array().context("missing timeline")?;
        for bot in ["Bot1", "Bot2"] {
            let prompt = format!("title to {bot}: Haunt or be haunted?");
            ensure!(
                timeline
                    .iter()
                    .any(|entry| entry["part"] == "server" && entry["text"] == prompt),
                "missing {prompt} in {report}"
            );
        }
        return network.shutdown().await;
    }
    // Use only the room made by the deploy. A repeat visit must go through
    // matchmaking again, not reclaim the first round's seat.
    let published = matches!(visit, Visit::PublishedSolo);
    let layers = if published {
        publish_manor(&staff, &ready).await?
    } else {
        Vec::new()
    };
    let built = change(&staff, "game.deploy", json!({"key":"manor"})).await?;
    game_server(&staff, &ready.network_id, "manor", &built["component"]).await?;
    for visit in 1..=2 {
        play_alone(&ready, &staff, &layers)
            .await
            .with_context(|| format!("solo visit {visit}"))?;
        if visit == 1 || published {
            retired(&staff, &ready).await?;
        }
        if visit == 1 && published {
            // The visitor left from the lobby, which keeps their seat for a
            // reconnect. Only after that is the address a new visit.
            sleep(Duration::from_secs(31)).await;
        }
    }
    network.shutdown().await
}

async fn retired(staff: &Client, ready: &Ready) -> Result<()> {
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
    .context("waiting for the solo round to retire")?
}

async fn publish_manor(staff: &Client, ready: &Ready) -> Result<Vec<Value>> {
    let game = json!({"key":"manor"});
    let published = change(staff, "game.publish", game.clone()).await?;
    let release = &published["release_id"];
    ensure!(release.is_string(), "{published}");
    let selection = json!({"release": release});
    change(staff, "pack.build", selection.clone()).await?;
    change(staff, "pack.publish", selection.clone()).await?;
    let plan = staff.plan("game.deploy", &game).await?;
    ensure!(
        &plan.impact.changes["content_release"] == release,
        "deployment would use vanilla gear"
    );
    let delivery = staff
        .read::<Value>("pack.delivery", &selection)
        .await?
        .output;
    let layers = delivery["packs"]
        .as_array()
        .context("missing pack layers")?;
    ensure!(!layers.is_empty(), "{delivery}");
    // Scripted Java replies alone cannot prove that the archive is served.
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()?;
    for layer in layers {
        let url = layer["url"].as_str().context("pack URL")?;
        ensure!(url.starts_with(&format!("{}/packs/", ready.origin())));
        let zip = client
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        ensure!(zip.starts_with(b"PK") && layer["digest"] == blake3::hash(&zip).to_string());
    }
    Ok(layers.clone())
}

fn released_key(event: &BotEvent) -> bool {
    let custom = |stack: &SlotStack| {
        stack.material == "minecraft:paper"
            && stack.component("minecraft:custom_data").is_some()
            && stack.component("minecraft:item_model").is_some()
    };
    match event {
        BotEvent::Item(
            ItemPacket::Slot {
                window: 0,
                slot: 44,
                stack: Some(stack),
            }
            | ItemPacket::Inventory {
                slot: 8,
                stack: Some(stack),
            },
        ) => custom(stack),
        BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
            slots.get(44).and_then(Option::as_ref).is_some_and(custom)
        }
        _ => false,
    }
}

async fn play_alone(ready: &Ready, staff: &Client, layers: &[Value]) -> Result<()> {
    let mut solo = Bot::connect(
        ready.public,
        BotOptions {
            host: Some("game-manor.localhost".into()),
            connect_timeout: WAIT,
            pack_responses: vec![
                vec![Status::Accepted, Status::Downloaded, Status::Loaded];
                layers.len()
            ],
            ..BotOptions::named("Walker")
        },
    )
    .await?;
    let (mut waiting, mut title, mut subtitle, mut turns) = (false, false, false, false);
    let mut offered = vec![false; layers.len()];
    let mut key = layers.is_empty();
    solo.wait_for(
        |event| {
            key |= released_key(event);
            match event {
                BotEvent::PackPush { pack, .. } => {
                    for (i, layer) in layers.iter().enumerate() {
                        offered[i] |= layer["url"] == pack.url && layer["sha1"] == pack.sha1;
                    }
                }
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
            waiting && title && subtitle && turns && key && offered.iter().all(|&v| v)
        },
        WAIT * 3,
    )
    .await
    .with_context(|| {
        format!("solo opening: waiting={waiting} title={title} subtitle={subtitle} turns={turns} key={key} packs={offered:?}")
    })?;
    if !layers.is_empty() {
        finish_visit(&mut solo, ready, staff).await?;
    }
    solo.disconnect().await?;
    Ok(())
}

// The suite above plays the full escape route. Here a first-time visitor
// uses the default Trail, then stays in the hall until caught or timed out.
async fn finish_visit(solo: &mut Bot, ready: &Ready, staff: &Client) -> Result<()> {
    solo.wait_for(
        |event| {
            matches!(event, BotEvent::SystemMessage(text)
        if text.contains("The hunt begins"))
        },
        WAIT * 3,
    )
    .await
    .context("waiting for the hunt")?;
    solo.select_hotbar(0).await?;
    solo.use_item(0, 1).await?;
    solo.wait_for(
        |event| {
            matches!(event,
        BotEvent::Item(ItemPacket::Cooldown { ticks, .. }) if *ticks > 0)
        },
        WAIT,
    )
    .await
    .context("using the released Trail item")?;
    let mut roll = false;
    let mut verdict = false;
    solo.wait_for(
        |event| {
            match event {
                BotEvent::SystemMessage(text) => roll |= text.contains("Turns · none"),
                BotEvent::Hud(HudPacket::Title(text)) => verdict |= text == "The house wins",
                _ => {}
            }
            roll && verdict
        },
        WAIT * 12,
    )
    .await
    .with_context(|| format!("waiting for the result, roll={roll} verdict={verdict}"))?;
    // Stay connected through the result countdown and the transfer home.
    timeout(WAIT * 3, async {
        loop {
            // The publication replaced the lobby that `ready` names.
            let row = located(staff, "Walker").await?;
            let running = staff
                .read::<Vec<Value>>("instance.list", &json!({"network_id": ready.network_id}))
                .await?
                .output;
            if running.iter().any(|server| {
                server["id"] == row["server"] && server["group_id"] == json!(ready.group_id)
            }) {
                return anyhow::Ok(());
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .context("waiting for the same player in the lobby")??;
    Ok(())
}
