//! Play generated and imported houses through the network's game.test job.

use super::*;
use atoll_wire::{
    effects::Effect,
    figures::{DialogScreen, FigurePacket},
    hud::HudPacket,
    items::{ItemPacket, SlotStack},
    packs::Status,
    sounds::SoundPacket,
};
use tokio::sync::broadcast::error::RecvError;

#[path = "ghost_house/mixed.rs"]
mod mixed;

#[tokio::test]
async fn ghost_house_bots_defeat_the_house_and_lose_in_the_manor() -> Result<()> {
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

#[tokio::test]
async fn ghost_lobby_opens_the_gate_and_brings_a_solo_player_back_to_the_road() -> Result<()> {
    run_manor(Visit::Forecourt).await
}

#[tokio::test]
async fn ghost_lobby_two_visitors_draw_opposite_sides_and_choose_kits() -> Result<()> {
    run_manor(Visit::ForecourtPair).await
}

#[tokio::test]
async fn bedrock_and_java_play_ghost_house_from_the_gate_to_the_result() -> Result<()> {
    Box::pin(run_manor(Visit::Mixed)).await
}

#[tokio::test]
#[ignore = "Set ATOLL_TEST_MAP_DIR to a directory with world.zip and places.json"]
async fn ghost_house_publishes_an_imported_map_with_the_stock_bots() -> Result<()> {
    run_manor(Visit::Imported).await
}

async fn import_house(staff: &Client) -> Result<Value> {
    let dir =
        PathBuf::from(std::env::var_os("ATOLL_TEST_MAP_DIR").context("missing map directory")?);
    let bytes = fs::read(dir.join("world.zip"))?;
    let metadata: atoll_world::MapMetadata =
        serde_json::from_slice(&fs::read(dir.join("places.json"))?)?;
    let upload: Value = staff.upload("world", Some("world.zip"), bytes).await?;
    let job = change(
        staff,
        "map.import",
        json!({
            "name": "Test estate", "category": "Ghost House", "upload": upload["map_upload"]
        }),
    )
    .await?;
    timeout(WAIT * 3, async {
        loop {
            let state = staff
                .read::<Value>("job.get", &json!({"job_id":job["job_id"]}))
                .await?
                .output;
            match state["state"].as_str() {
                Some("committed") => return Ok::<(), anyhow::Error>(()),
                Some("running" | "queued") => sleep(Duration::from_millis(250)).await,
                _ => anyhow::bail!("Map import stopped: {}", state["diagnostic"]),
            }
        }
    })
    .await??;
    let maps = staff
        .read::<Vec<Value>>("map.list", &json!({}))
        .await?
        .output;
    let map = maps
        .iter()
        .find(|row| row["name"] == "Test estate")
        .context("missing imported map")?;
    let branch = json!({"map":map["id"], "branch":"main"});
    // Imported Anvil regions need a native save. Preview the space at the
    // first start without changing it, then wait for Build to save and close.
    let [x, y, z] = metadata
        .spawns
        .get("haunted_1")
        .context("missing haunted start")?
        .position
        .xyz
        .map(|v| v.floor() as i32);
    ensure!((-63..=318).contains(&y), "start outside the Overworld");
    let preview = staff
        .dry_run(
            "build.edit",
            &json!({
                "map":map["id"], "branch":"main",
                "edit":{"action":"clear","area":{"from":[x,y,z],"to":[x,y+1,z]}}
            }),
        )
        .await?;
    ensure!(
        preview.changes["effect"]["blocks"] == 0,
        "blocked haunted start"
    );
    let revision = timeout(WAIT * 4, async {
        loop {
            let saved = staff.read::<Value>("map.metadata", &branch).await?.output;
            if saved["revision"] != map["branches"]["main"] {
                let edit = json!({"map":map["id"],"branch":"main","revision":saved["revision"],"metadata":metadata});
                match change(staff, "map.metadata.update", edit).await {
                    Ok(updated) => return Ok::<_, anyhow::Error>(updated["revision"].clone()),
                    Err(error) if error.downcast_ref::<ApiError>().is_some_and(|e|
                        e.code == ErrorCode::Conflict && e.details["build_session"] == "main") => {}
                    Err(error) => return Err(error),
                }
            }
            sleep(Duration::from_millis(250)).await;
        }
    }).await.context("waiting for the native save")??;
    Ok(json!({"map":map["id"],"branch":"main","revision":revision}))
}

#[derive(PartialEq)]
enum Visit {
    Imported,
    Solo,
    PublishedSolo,
    Pair,
    Forecourt,
    ForecourtPair,
    Mixed,
}

async fn run_manor(visit: Visit) -> Result<()> {
    static PAIR_PORTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _ports = if matches!(visit, Visit::ForecourtPair | Visit::Mixed) {
        Some(PAIR_PORTS.lock().await)
    } else {
        None
    };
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
    let range = free_ports(match visit {
        Visit::Solo | Visit::PublishedSolo | Visit::Imported => 18_310..18_315,
        Visit::Pair => 18_315..18_320,
        Visit::Forecourt => 18_320..18_325,
        Visit::ForecourtPair | Visit::Mixed => 18_325..18_330,
    })?;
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
    let mut address = None;
    match visit {
        Visit::Mixed => {
            address = Some(super::bedrock::enable(&staff).await?);
            // Match the live arena's first generation and first match so
            // the template route visits the actual draw of four locks.
            input["seed"] = json!((1_u64 << 32) | 1);
            input["values"] = json!({"players":2,"numbers":{
                "house":0,"hide_seconds":10,"turn_seconds":1,
                "keys":4,"quota":75,"ghost_damage":20
            }});
        }
        Visit::Solo | Visit::Forecourt => {
            input["values"] = json!({"numbers":{"hide_seconds":10}});
        }
        Visit::Imported => input["map"] = import_house(&staff).await?,
        Visit::PublishedSolo => {}
        Visit::Pair | Visit::ForecourtPair => {
            input["values"] = json!({"players":2,"numbers":{
                "house":0, "hide_seconds":10, "keys":1
            }});
        }
    }
    let written = change(&staff, "game.scaffold", input).await?;
    if matches!(visit, Visit::Pair) {
        let scenario = &written["manifest"]["scenario"];
        ensure!(scenario["players"] == 2, "{scenario}");
        // Either bot can be drawn. Both wait for the ghost to be released.
        for route in ["steps", "failure"] {
            ensure!(
                scenario[route][0] == json!({"act":{"do":"hear","text":"The night begins"}}),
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
    if matches!(visit, Visit::Imported) {
        ensure!(written["source_map"]["revision"] == written["manifest"]["world"]);
        ensure!(report["report"]["candidate"]["world"] == written["manifest"]["world"]);
        ensure!(report["report"]["suite"] == "template");
        eprintln!("Imported house playability: {play}");
        change(&staff, "game.publish", json!({"key":"manor"})).await?;
        return network.shutdown().await;
    }
    if matches!(
        visit,
        Visit::Forecourt | Visit::ForecourtPair | Visit::Mixed
    ) {
        let game = open_forecourt(&ready, &staff, &visit).await?;
        if let Some(address) = address {
            let manifest = serde_json::from_value(written["manifest"].clone())?;
            Box::pin(mixed::visit(&ready, &staff, game, address, manifest)).await?;
        } else if visit == Visit::ForecourtPair {
            visit_together(&ready).await?;
        } else {
            visit_forecourt(&ready, &staff, game).await?;
        }
        return network.shutdown().await;
    }
    if matches!(visit, Visit::Pair) {
        let timeline = report["timeline"].as_array().context("missing timeline")?;
        for bot in ["Bot1", "Bot2"] {
            let prompt = format!("title to {bot}: The doors close");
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
        publish_manor(&staff, &ready).await?.1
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

async fn publish_manor(staff: &Client, ready: &Ready) -> Result<(String, Vec<Value>)> {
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
    Ok((
        release.as_str().context("missing game release")?.to_owned(),
        layers.clone(),
    ))
}

fn hotbar_item(event: &BotEvent, hotbar: u8) -> Option<&SlotStack> {
    match event {
        BotEvent::Item(ItemPacket::Slot {
            window: 0,
            slot,
            stack: Some(stack),
        }) if *slot == 36 + i16::from(hotbar) => Some(stack),
        BotEvent::Item(ItemPacket::Inventory {
            slot,
            stack: Some(stack),
        }) if *slot == i32::from(hotbar) => Some(stack),
        BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
            slots.get(36 + usize::from(hotbar)).and_then(Option::as_ref)
        }
        _ => None,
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
    let (mut title, mut role, mut key) = (false, false, false);
    let mut offered = vec![false; layers.len()];
    let published_key = !layers.is_empty()
        && include_str!("../../../atoll-game-sdk/examples/ghost-house/look/entries.json")
            .contains("\"ghost_house:key\"");
    solo.wait_for(
        |event| {
            key |= hotbar_item(event, 8).is_some_and(|stack| {
                stack.count == 4
                    && if published_key {
                        stack.component("minecraft:custom_data").is_some()
                            && stack.component("minecraft:item_model").is_some()
                    } else {
                        stack.material == "minecraft:tripwire_hook"
                    }
            });
            match event {
                BotEvent::PackPush { pack, .. } => {
                    for (i, layer) in layers.iter().enumerate() {
                        offered[i] |= layer["url"] == pack.url && layer["sha1"] == pack.sha1;
                    }
                }
                BotEvent::SystemMessage(text) => role |= text.contains("You are haunted"),
                BotEvent::Hud(HudPacket::Title(text)) => title |= text == "The doors close",
                _ => {}
            }
            title && role && key && offered.iter().all(|&v| v)
        },
        WAIT * 3,
    )
    .await
    .with_context(|| {
        format!("solo opening: title={title} role={role} key={key} packs={offered:?}")
    })?;
    if !layers.is_empty() {
        finish_visit(&mut solo, ready, staff).await?;
    }
    solo.disconnect().await?;
    Ok(())
}

// The suite above wins the fight. Here a first-time visitor uses the
// randomly assigned power, then stays in the hall until caught or timed out.
async fn finish_visit(solo: &mut Bot, ready: &Ready, staff: &Client) -> Result<()> {
    solo.wait_for(
        |event| {
            matches!(event, BotEvent::Hud(
                HudPacket::BossAdded { title, .. } | HudPacket::BossTitle { title, .. }
            ) if title == "Keys 0 of 3")
        },
        WAIT * 3,
    )
    .await
    .context("waiting for the key counter")?;
    solo.select_hotbar(0).await?;
    solo.use_item(0, 1).await?;
    solo.wait_for(
        |event| {
            // A published power may share a carrier with the key. Its
            // cooldown is then shown above the hotbar only.
            matches!(event, BotEvent::Item(ItemPacket::Cooldown { ticks, .. }) if *ticks > 0)
                || matches!(event, BotEvent::Hud(HudPacket::ActionBar(text))
                    if text.rsplit_once(" · ").and_then(|(_, s)| s.strip_suffix('s'))
                        .and_then(|s| s.parse::<u32>().ok()).is_some_and(|s| s > 0))
        },
        WAIT,
    )
    .await
    .context("using the assigned power")?;
    let mut roll = false;
    let mut verdict = false;
    solo.wait_for(
        |event| {
            match event {
                BotEvent::SystemMessage(text) => roll |= text.contains("Keys · Walker (0)"),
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

async fn open_forecourt(ready: &Ready, staff: &Client, visit: &Visit) -> Result<GroupId> {
    let (release, _) = publish_manor(staff, ready).await?;
    ready.serving_release(staff, &release).await?;
    let room = if matches!(visit, Visit::ForecourtPair | Visit::Mixed) {
        json!({"minimum":2, "capacity":2})
    } else {
        json!({"countdown_seconds":10})
    };
    let launched = placed(staff, "game.launch", json!({"key":"manor","room":room})).await?;
    let game: GroupId = serde_json::from_value(launched["group_id"].clone())?;
    let arena = Ready {
        group_id: game,
        ..ready.clone()
    };
    arena
        .until(staff, "the live Ghost House", |row, _| {
            row["phase"] == "ready" && row["runtime"]["release"] == release
        })
        .await?;
    let proposal = change(
        staff,
        "lobby.scaffold",
        json!({"template":"ghost-house","key":"manor"}),
    )
    .await?;
    ensure!(
        proposal["destination"] == launched["group_id"],
        "{proposal}"
    );
    let draft = &proposal["draft_id"];
    let submitted = change(
        staff,
        "kraken.review.request",
        json!({
            "draft_id":draft,"expected":proposal["edit_version"]
        }),
    )
    .await?;
    let published = release_submission(staff, draft, &submitted).await?;
    let current = ready.serving_release(staff, &published).await?;
    ensure!(current["runtime"]["map"].is_string(), "{current}");
    Ok(game)
}

async fn visitor(ready: &Ready, name: &str) -> Result<(Bot, i32)> {
    let mut bot = Bot::connect(
        ready.public,
        BotOptions {
            connect_timeout: WAIT,
            observe_effects: true,
            observe_sounds: true,
            pack_responses: vec![vec![Status::Accepted, Status::Downloaded, Status::Loaded]; 12],
            ..BotOptions::named(name)
        },
    )
    .await?;
    let caretaker = arrive(&mut bot).await?;
    on_road(&bot)?;
    bot.move_to(0.5, 64., 45.5).await?;
    Ok((bot, caretaker))
}

// Keep this player on one public connection. Only the caretaker sends them
// to the waiting room. The proxy must return them to the replacement lobby.
async fn visit_forecourt(ready: &Ready, staff: &Client, game: GroupId) -> Result<()> {
    let (mut bot, caretaker) = visitor(ready, "Walker").await?;
    bot.move_to(-7.5, 64., 45.5).await?;
    let epitaph = "HE HID SO WELL THAT NOBODY FOUND HIM.\nNeither did the door.";
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Figure(FigurePacket::Data { data, .. })
            if data.text.as_deref() == Some(epitaph))
        },
        WAIT,
    )
    .await
    .context("reading the third grave")?;
    bot.move_to(2.5, 64., 44.5).await?;
    bot.look(180., 0.).await?;
    let lobby: Value = serde_json::from_str(include_str!(
        "../../../atoll-game-sdk/examples/ghost-house/look/lobby.json"
    ))?;
    let questions = lobby["questions"].as_array().context("missing questions")?;
    ensure!(questions.len() == 4);
    let mut screen = greet(&mut bot, caretaker).await?;
    for (index, question) in questions.iter().enumerate() {
        if index != 0 {
            choose_reply(&bot, &screen, "Back").await?;
            screen = dialogue(&mut bot).await?;
            ensure!(
                screen.text == lobby["welcome"].as_str().context("missing welcome")?,
                "{screen:?}"
            );
        }
        choose_reply(
            &bot,
            &screen,
            question["ask"].as_str().context("missing question")?,
        )
        .await?;
        screen = dialogue(&mut bot).await?;
        ensure!(
            screen.text == question["answer"].as_str().context("missing answer")?
                && screen
                    .buttons
                    .iter()
                    .any(|(label, _)| label == "Open the gate")
                && screen.buttons.iter().any(|(label, _)| label == "Back"),
            "{screen:?}"
        );
    }
    // Lobby and arena serve the same pack, so the client keeps it both ways.
    let mut events = bot.events().resubscribe();
    let packs = tokio::spawn(async move {
        let mut changes = Vec::new();
        loop {
            match events.recv().await {
                Ok(event @ (BotEvent::PackPush { .. } | BotEvent::PackPop { .. })) => {
                    changes.push(event);
                }
                Ok(_) => {}
                Err(RecvError::Closed) => return Ok(changes),
                Err(missed) => return Err(missed),
            }
        }
    });
    choose_reply(&bot, &screen, "Open the gate").await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::SystemMessage(text)
        if text.contains("Position 1.") && text.contains("/cancel"))
        },
        WAIT,
    )
    .await
    .context("entering the waiting room through the gate")?;
    timeout(WAIT, async {
        loop {
            let queue = staff
                .read::<Value>("queue.inspect", &json!({"network_id":ready.network_id}))
                .await?
                .output;
            if queue["tickets"].as_array().is_some_and(|tickets| {
                tickets
                    .iter()
                    .any(|ticket| ticket["room"] == json!(game) && ticket["ready"] == true)
            }) {
                return anyhow::Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .context("waiting for a ticket in the launched game")??;
    bot.wait_for(
        |event| matches!(event, BotEvent::Hud(HudPacket::Title(text)) if text == "The doors close"),
        WAIT * 3,
    )
    .await
    .context("starting the solo round")?;
    finish_visit(&mut bot, ready, staff).await?;
    bot.wait_for(
        |event| {
            matches!(event, BotEvent::Figure(FigurePacket::Data {data,..})
        if data.name.as_deref() == Some("The caretaker"))
        },
        WAIT,
    )
    .await
    .context("back at the gate")?;
    on_road(&bot)?;
    bot.disconnect().await?;
    let changes = timeout(WAIT, packs).await???;
    ensure!(changes.is_empty(), "the pack changed: {changes:?}");
    Ok(())
}

async fn through_gate(ready: &Ready, name: &str, x: f64) -> Result<Bot> {
    let (mut bot, caretaker) = visitor(ready, name).await?;
    bot.move_to(x, 64., 44.5).await?;
    // Face the caretaker from either side of the road.
    bot.look((x - 2.5).atan2(-2.).to_degrees() as f32, 0.)
        .await?;
    let screen = greet(&mut bot, caretaker).await?;
    choose_reply(&bot, &screen, "Open the gate").await?;
    Ok(bot)
}

async fn visit_together(ready: &Ready) -> Result<()> {
    async fn draw(bot: &mut Bot) -> Result<bool> {
        let mut ghost = None;
        let mut choices = [false; 4];
        bot.wait_for(
            |event| {
                if let BotEvent::SystemMessage(text) = event {
                    if text.contains("You are a ghost") {
                        ghost = Some(true);
                    } else if text.contains("You are haunted") {
                        ghost = Some(false);
                    }
                }
                for (i, seen) in choices.iter_mut().enumerate() {
                    *seen |= hotbar_item(event, i as u8).is_some();
                }
                ghost.is_some() && choices.iter().all(|&seen| seen)
            },
            WAIT * 3,
        )
        .await
        .context("waiting for a role and four powers")?;
        let ghost = ghost.context("missing role")?;
        let power = if ghost {
            "Agility · Dash"
        } else {
            "Agility · Sprint"
        };
        bot.select_hotbar(0).await?;
        bot.use_item(0, 1).await?;
        bot.wait_for(
            |event| matches!(event, BotEvent::Hud(HudPacket::ActionBar(text)) if text == power),
            WAIT,
        )
        .await
        .context("choosing the first power")?;
        bot.wait_for(
            |event| matches!(event, BotEvent::Hud(HudPacket::Title(text)) if text == "The night begins"),
            WAIT * 3,
        )
        .await
        .context("waiting for the two-player night")?;
        Ok(ghost)
    }
    let (mut first, mut other) = tokio::try_join!(
        through_gate(ready, "First", 2.5),
        through_gate(ready, "Other", 1.5),
    )?;
    let (a, b) = tokio::try_join!(draw(&mut first), draw(&mut other))?;
    ensure!(a != b, "the house drew two players on the same side");
    first.disconnect().await?;
    other.disconnect().await?;
    Ok(())
}

fn on_road(bot: &Bot) -> Result<()> {
    let [x, y, z] = bot.position();
    ensure!(
        (-1.5..=2.5).contains(&x) && y == 64. && (46.5..=61.5).contains(&z),
        "expected the road, got {x}, {y}, {z}"
    );
    Ok(())
}

async fn arrive(bot: &mut Bot) -> Result<i32> {
    let own = bot.entity_id();
    let mut caretaker = None;
    let (mut night, mut wind, mut gate, mut flying, mut landed) =
        (false, false, false, false, false);
    let mut pack = false;
    let mut instructions = false;
    let sign = "GHOST HOUSE\nThe house is empty. It does not like that.";
    bot.wait_for(
        |event| {
            match event {
                BotEvent::PackPush { .. } => pack = true,
                BotEvent::Effect(Effect::Daylight { ticks: 18000, frozen: true }) => night = true,
                BotEvent::Heard(SoundPacket::Play { name, .. }) => {
                    wind |= name == "minecraft:ambient.soul_sand_valley.loop";
                }
                BotEvent::Camera(id) if *id != own => flying = true,
                BotEvent::Camera(id) if *id == own && flying => landed = true,
                BotEvent::Figure(FigurePacket::Data { entity, data }) => {
                    if data.name.as_deref() == Some("The caretaker") {
                        caretaker = Some(*entity);
                    }
                    gate |= data.text.as_deref() == Some(sign);
                    instructions |= data.text.as_deref().is_some_and(|text| {
                        text.lines().count() == 3
                            && text.contains("Right-click the caretaker")
                            && text.contains("slot 9")
                            && text.contains("slot 2")
                    });
                }
                _ => {}
            }
            pack && night && wind && gate && instructions && landed && caretaker.is_some()
        },
        WAIT,
    )
    .await
    .with_context(|| format!(
        "entering the forecourt, pack={pack}, night={night}, wind={wind}, gate={gate}, instructions={instructions}, flight={flying}/{landed}, caretaker={caretaker:?}"
    ))?;
    caretaker.context("missing caretaker")
}

async fn dialogue(bot: &mut Bot) -> Result<DialogScreen> {
    let screen = bot
        .wait_for(
            |event| matches!(event, BotEvent::Figure(FigurePacket::Dialog(_))),
            WAIT,
        )
        .await?;
    let BotEvent::Figure(FigurePacket::Dialog(screen)) = screen else {
        anyhow::bail!("missing dialogue")
    };
    Ok(screen)
}

async fn greet(bot: &mut Bot, caretaker: i32) -> Result<DialogScreen> {
    // The engine coalesces repeated clicks for a few ticks. Wait for a
    // fresh dialogue before choosing a button with its single-use ID.
    let screen = timeout(WAIT, async {
        loop {
            bot.interact(caretaker).await?;
            if let Ok(result) = timeout(Duration::from_secs(1), dialogue(bot)).await {
                return result;
            }
        }
    })
    .await
    .context("greeting the caretaker")??;
    ensure!(
        screen.text == "Back so soon? No? Then you are new. They are always new.",
        "{screen:?}"
    );
    Ok(screen)
}

async fn choose_reply(bot: &Bot, screen: &DialogScreen, label: &str) -> Result<()> {
    let (_, button) = screen
        .buttons
        .iter()
        .find(|(text, _)| text == label)
        .with_context(|| format!("missing choice {label}"))?;
    bot.answer_dialog(button).await?;
    Ok(())
}
