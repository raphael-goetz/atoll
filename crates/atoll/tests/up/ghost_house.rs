//! Both sides play the generated manor through the network's game.test job.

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

#[tokio::test]
async fn ghost_lobby_opens_the_gate_and_brings_a_solo_player_back_to_the_road() -> Result<()> {
    run_manor(Visit::Forecourt).await
}

#[tokio::test]
async fn ghost_lobby_two_visitors_choose_a_side_or_wait_for_the_draw() -> Result<()> {
    run_manor(Visit::ForecourtPair).await
}

#[derive(PartialEq)]
enum Visit {
    Solo,
    PublishedSolo,
    Pair,
    Forecourt,
    ForecourtPair,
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
    let range = free_ports(match visit {
        Visit::Forecourt => 24_560..24_570,
        Visit::ForecourtPair => 24_570..24_580,
        _ => 24_480..24_500,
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
    match visit {
        Visit::Solo | Visit::Forecourt => {
            input["values"] = json!({"numbers":{
                "hide_seconds":20, "end_seconds":4, "keys":0, "reconnect_seconds":2
            }});
        }
        Visit::PublishedSolo => {}
        Visit::Pair | Visit::ForecourtPair => {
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
    if matches!(visit, Visit::Forecourt | Visit::ForecourtPair) {
        open_forecourt(&ready, &staff, visit).await?;
        return network.shutdown().await;
    }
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

fn released_item(event: &BotEvent, hotbar: u8) -> bool {
    let custom = |stack: &SlotStack| {
        stack.material == "minecraft:paper"
            && stack.component("minecraft:custom_data").is_some()
            && stack.component("minecraft:item_model").is_some()
    };
    match event {
        BotEvent::Item(ItemPacket::Slot {
            window: 0,
            slot,
            stack: Some(stack),
        }) => *slot == 36 + i16::from(hotbar) && custom(stack),
        BotEvent::Item(ItemPacket::Inventory {
            slot,
            stack: Some(stack),
        }) => *slot == i32::from(hotbar) && custom(stack),
        BotEvent::Item(ItemPacket::Content { window: 0, slots }) => slots
            .get(36 + usize::from(hotbar))
            .and_then(Option::as_ref)
            .is_some_and(custom),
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
            key |= released_item(event, 8);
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

async fn open_forecourt(ready: &Ready, staff: &Client, visit: Visit) -> Result<()> {
    let (release, _) = publish_manor(staff, ready).await?;
    ready.serving_release(staff, &release).await?;
    let room = if visit == Visit::ForecourtPair {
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
    if visit == Visit::ForecourtPair {
        return visit_together(ready).await;
    }
    visit_forecourt(ready, staff, game).await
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
    for (question, answer) in [
        ("What is this place?", "A house that locks from the inside."),
        ("How do I get out?", "Find the lock in your colour"),
        (
            "And the ghost?",
            "It hears running. It does not hear sneaking.",
        ),
        ("I am not ready", "Nobody is."),
    ] {
        ask(&mut bot, caretaker, question).await?;
        let reply = dialogue(&mut bot).await?;
        ensure!(
            reply.text.starts_with(answer) && reply.buttons.is_empty(),
            "{reply:?}"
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
    ask(&mut bot, caretaker, "Open the gate").await?;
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
        |event| matches!(event, BotEvent::Hud(HudPacket::Title(text)) if text == "You are alone"),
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

async fn visit_together(ready: &Ready) -> Result<()> {
    async fn through_gate(ready: &Ready, name: &str, x: f64) -> Result<Bot> {
        let (mut bot, caretaker) = visitor(ready, name).await?;
        bot.move_to(x, 64., 44.5).await?;
        // Face the caretaker from either side of the road.
        bot.look((x - 2.5).atan2(-2.).to_degrees() as f32, 0.)
            .await?;
        ask(&mut bot, caretaker, "Open the gate").await?;
        Ok(bot)
    }

    async fn draw(bot: &mut Bot, volunteer: bool) -> Result<()> {
        let mut prompt = false;
        let (mut haunt, mut be_haunted) = (false, false);
        bot.wait_for(
            |event| {
                prompt |= matches!(event, BotEvent::Hud(HudPacket::Title(text))
                    if text == "Haunt or be haunted?");
                haunt |= released_item(event, 0);
                be_haunted |= released_item(event, 1);
                prompt && haunt && be_haunted
            },
            WAIT * 3,
        )
        .await
        .context("waiting for the two-player wish kit and prompt")?;
        if volunteer {
            bot.select_hotbar(0).await?;
            bot.use_item(0, 1).await?;
            bot.wait_for(
                |event| {
                    matches!(event, BotEvent::SystemMessage(text)
                    if text.contains("Your wish · Haunt."))
                },
                WAIT,
            )
            .await
            .context("choosing to haunt")?;
        }
        // The second player makes no wish. Wait through the full choice
        // window and the gift phase using the game's own messages.
        let role = if volunteer {
            "You are a ghost."
        } else {
            "You are haunted."
        };
        bot.wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains(role)),
            WAIT,
        )
        .await
        .with_context(|| format!("waiting for the role message {role}"))?;
        bot.wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("The hunt begins")),
            WAIT * 3,
        )
        .await
        .context("waiting for the two-player hunt")?;
        Ok(())
    }
    let (mut first, mut other) = tokio::try_join!(
        through_gate(ready, "First", 2.5),
        through_gate(ready, "Other", 1.5),
    )?;
    tokio::try_join!(draw(&mut first, true), draw(&mut other, false))?;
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
                }
                _ => {}
            }
            pack && night && wind && gate && landed && caretaker.is_some()
        },
        WAIT,
    )
    .await
    .with_context(|| format!(
        "entering the forecourt, pack={pack}, night={night}, wind={wind}, gate={gate}, flight={flying}/{landed}, caretaker={caretaker:?}"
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

async fn ask(bot: &mut Bot, caretaker: i32, label: &str) -> Result<()> {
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
    .with_context(|| format!("asking the caretaker {label}"))??;
    ensure!(
        screen.text == "Back so soon? No? Then you are new. They are always new.",
        "{screen:?}"
    );
    let (_, button) = screen
        .buttons
        .iter()
        .find(|(text, _)| text == label)
        .with_context(|| format!("missing choice {label}"))?;
    bot.answer_dialog(button).await?;
    Ok(())
}
