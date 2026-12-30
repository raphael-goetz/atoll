//! A published game reached from a real lobby, through a released menu.

use super::*;
use atoll_wire::menus::ClickMode;

#[tokio::test]
async fn ghost_house_tests_and_opens_the_saved_map_even_after_another_save() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let games = home.path().join("target/games");
    fs::create_dir_all(&games)?;
    let bytes = ghost_guest::bytes()?;
    fs::write(games.join("ghost-house.wasm"), &bytes)?;
    fs::write(
        games.join("ghost-house.blake3"),
        blake3::hash(&bytes).to_hex().as_bytes(),
    )?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready, _fixture) =
        game_network(dir.path(), home.path(), 18_330..18_350, &guests).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));

    // The builder's seed changes doorways and furniture. The game below
    // uses a different seed for the draw, so its template terrain differs.
    let mut game = json!({"template":"ghost-house", "key":"house", "name":"House", "seed":2});
    let built = change(&staff, "game.scaffold", game.clone()).await?;
    game["seed"] = json!(1);
    let maps = staff
        .read::<Vec<Value>>("map.list", &json!({}))
        .await?
        .output;
    let original = maps
        .iter()
        .find(|row| row["branches"]["main"] == built["manifest"]["world"])
        .context("missing generated map")?;
    let copy = change(
        &staff,
        "map.clone",
        json!({
            "map":original["id"], "branch":"main", "name":"Country house"
        }),
    )
    .await?;
    let branch = json!({"map":copy["id"], "branch":"main"});
    let saved = staff.read::<Value>("map.metadata", &branch).await?.output;
    let mut map: atoll_world::MapMetadata = serde_json::from_value(saved["metadata"].clone())?;
    // Older manors have more optional fixtures than a custom map supports.
    let keep = |id: &str| {
        !id.rsplit_once('_').is_some_and(|(kind, index)| {
            matches!(kind, "candle" | "door") && index.parse::<usize>().is_ok_and(|n| n > 24)
        })
    };
    map.markers.retain(|id, _| keep(id));
    map.objectives.retain(|id, _| keep(id));
    map.markers
        .get_mut("lock_1")
        .context("missing key block")?
        .label = "Study".into();
    let edit = |base: &Value, map: &atoll_world::MapMetadata| json!({"map":copy["id"], "branch":"main", "revision":base, "metadata":map});
    let pin = change(
        &staff,
        "map.metadata.update",
        edit(&saved["revision"], &map),
    )
    .await?["revision"]
        .clone();
    ensure!(pin.is_string() && pin != built["manifest"]["world"]);
    let template = change(&staff, "game.scaffold", game.clone()).await?;
    ensure!(template["manifest"]["world"] != built["manifest"]["world"]);
    game["map"] = branch.clone();
    let written = change(&staff, "game.scaffold", game).await?;
    ensure!(written["manifest"]["world"] == pin);

    // A now-incomplete source must not change the test or what players get.
    map.markers.remove("lock_1");
    let next = change(&staff, "map.metadata.update", edit(&pin, &map)).await?;
    ensure!(next["revision"] != pin);
    let key = json!({"key":"house"});
    let view = staff.read::<Value>("game.get", &key).await?.output;
    ensure!(view["source_map"]["newer"] == true && view["source_map"]["revision"] == pin);
    let report = report_for_game(&staff, "house").await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    ensure!(report["report"]["candidate"]["world"] == pin);
    let published = change(&staff, "game.publish", key.clone()).await?;
    let release = published["release_id"]
        .as_str()
        .context("missing release")?;
    ready.serving_release(&staff, release).await?;
    ensure!(staff.plan("game.launch", &key).await?.impact.changes["world"] == pin);
    let launched = placed(&staff, "game.launch", key).await?;
    ensure!(launched["release_id"] == release);
    let arena = Ready {
        group_id: serde_json::from_value(launched["group_id"].clone())?,
        ..ready
    };
    let serving = arena
        .until(&staff, "the saved map to open", |row, _| {
            row["phase"] == "ready" && row["runtime"]["release"] == release
        })
        .await?;
    ensure!(
        serving["runtime"]["map"] == pin,
        "the arena reported map {} instead of {pin}",
        serving["runtime"]["map"]
    );
    ensure!(
        staff.read::<Value>("map.metadata", &branch).await?.output["revision"] == next["revision"]
    );
    network.shutdown().await
}

pub(super) struct Lobby {
    pub(super) ready: Ready,
    pub(super) staff: Client,
    pub(super) password: String,
    pub(super) game: GroupId,
    menu: Value,
}

/// An open game, with a menu in the lobby that leads to it.
async fn with_game(
    ports: std::ops::Range<u16>,
    play: impl AsyncFnOnce(&Lobby) -> Result<()>,
) -> Result<()> {
    with_open_game(ports, true, play).await
}

pub(super) async fn with_open_game(
    ports: std::ops::Range<u16>,
    menu: bool,
    play: impl AsyncFnOnce(&Lobby) -> Result<()>,
) -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready, _fixture) = game_network(dir.path(), home.path(), ports, &guests).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }

    let input = json!({"template": "capture", "key": "hill", "name": "Hill",
        "values": {"teams": {"red": 1, "blue": 1}}});
    change(&staff, "game.scaffold", input).await?;
    let report = game_report(&staff).await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let key = json!({"key": "hill"});
    ensure!(staff.plan("game.launch", &key).await.is_err());
    let published = change(&staff, "game.publish", key.clone()).await?;
    let release = published["release_id"].as_str().context("no release")?;
    // Let each startup peak pass before asking this one node for another server.
    let serving = ready.serving_release(&staff, release).await?;
    let launched = placed(&staff, "game.launch", key.clone()).await?;
    ensure!(launched["release_id"] == release, "{launched}");
    let game: GroupId = serde_json::from_value(launched["group_id"].clone())?;
    let arena = Ready {
        group_id: game,
        ..ready.clone()
    };
    let server = arena
        .until(&staff, "the live arena", |row, _| {
            row["phase"] == "ready" && row["runtime"]["release"] == release
        })
        .await?;
    ensure!(capable(&server, "distro.arena"), "{server}");
    let view = staff.read::<Value>("game.get", &key).await?.output;
    ensure!(
        view["live"]["group_id"] == launched["group_id"]
            && view["live"]["release_id"] == release
            && view["live"]["state"] == "ready",
        "{view}"
    );

    let menu = if menu {
        publish_menu(&ready, &staff, game).await?
    } else {
        json!({"instance_id": serving["id"], "generation": serving["generation"]})
    };
    let lobby = Lobby {
        ready,
        staff,
        password,
        game,
        menu,
    };
    play(&lobby).await?;
    network.shutdown().await
}

/// Only the returned group ID goes in the lobby's route. There is no manual
/// queue setup and neither bot connects to the game's virtual host.
async fn publish_menu(ready: &Ready, staff: &Client, game: GroupId) -> Result<Value> {
    let text = |line: &str| json!({"translations": {}, "packaged": line});
    let settings = |_: &[Value]| json!({"routes": {"hill": game}});
    let icon = |_: &[Value]| {
        json!({"display_name": [{"text": "Hill"}],
        "material": "minecraft:emerald", "components": {"max_stack_size": 16}})
    };
    let menu = |ids: &[Value]| {
        json!({"locales": {"network_default": "en", "required": []},
        "pages": [{"title": text("Games"), "rows": 1, "slots": [{
            "index": 0, "item": ids[1], "label": text("Play Hill · <online:int> online"),
            "action": {"kind": "transfer", "network": ids[0], "route": "hill"}
        }]}]})
    };
    let (release, ids) = publish_entries(
        staff,
        &[
            ("hub:network", "atoll.network_settings", &settings),
            ("hub:hill", "atoll.item", &icon),
            ("hub:games", "atoll.menu", &menu),
        ],
    )
    .await?;
    let row = ready.serving_release(staff, &release).await?;
    Ok(json!({
        "network_id": ready.network_id, "group_id": ready.group_id,
        "instance_id": row["id"], "generation": row["generation"], "menu": ids[2],
    }))
}

impl Lobby {
    pub(super) async fn connect(&self, name: &str) -> Result<Bot> {
        let options = BotOptions {
            connect_timeout: WAIT,
            ..collector(name)
        };
        Ok(Bot::connect(self.ready.public, options).await?)
    }

    async fn wait_for(
        &self,
        operation: &str,
        what: &str,
        found: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let input = json!({"network_id": self.ready.network_id});
        let mut last = Value::Null;
        let result = timeout(WAIT * 3, async {
            loop {
                last = self.staff.read::<Value>(operation, &input).await?.output;
                if found(&last) {
                    return anyhow::Ok(());
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
        .await;
        result.with_context(|| format!("waiting for {what}, {operation} last showed {last}"))??;
        Ok(last)
    }

    async fn both_in_lobby(&self) -> Result<()> {
        self.wait_for("reservation.inspect", "both lobby seats", |view| {
            view["occupied"] == 2
                && view["held"] == 0
                && view["reservations"].as_array().is_some_and(|seats| {
                    seats.iter().all(|seat| {
                        seat["target"]["replica"] == self.menu["instance_id"]
                            && seat["target"]["generation"] == self.menu["generation"]
                    })
                })
        })
        .await?;
        Ok(())
    }

    async fn click(&self, bot: &mut Bot) -> Result<()> {
        let mut request = self.menu.clone();
        request["player"] = json!(bot.uuid());
        on_arrival(&self.staff, "menu.open", request).await?;
        // A number instead of a dash proves the restarted lobby has heard
        // from the control plane and can send it the click.
        let (window, state, label) = timeout(WAIT, async {
            loop {
                let shown = page(bot).await?;
                if !shown.2.contains('–') {
                    return anyhow::Ok(shown);
                }
            }
        })
        .await
        .context("waiting for live network values in the menu")??;
        ensure!(label.starts_with("Play Hill"), "{label}");
        bot.click_window(window, state, 0, 0, ClickMode::Pickup)
            .await?;
        let next = bot
            .wait_for(
                |event| {
                    matches!(
                        event,
                        BotEvent::Reconfigured { .. }
                            | BotEvent::PackPop { .. }
                            | BotEvent::PackPush { .. }
                    )
                },
                WAIT,
            )
            .await
            .context("entering the waiting room from the lobby menu")?;
        ensure!(
            matches!(next, BotEvent::Reconfigured { .. }),
            "the pack changed on the way into the waiting room"
        );
        Ok(())
    }

    async fn ticket(&self, bot: &mut Bot) -> Result<Value> {
        bot.wait_for(
            |event| {
                matches!(event, BotEvent::SystemMessage(text)
                if text.contains("Position 1.") && text.contains("/cancel"))
            },
            WAIT,
        )
        .await
        .context("waiting for a place in the game's line")?;
        let queues = self
            .wait_for("queue.inspect", "one ready player in the room", |q| {
                q["tickets"].as_array().is_some_and(|rows| {
                    rows.len() == 1
                        && rows[0]["room"] == json!(self.game)
                        && rows[0]["rank"] == 1
                        && rows[0]["ready"] == true
                })
            })
            .await?;
        Ok(queues["tickets"][0]["ticket"].clone())
    }
}

async fn is_red(bot: &mut Bot) -> Result<bool> {
    let team = bot
        .wait_for(
            |event| {
                matches!(event, BotEvent::SystemMessage(text)
            if text.contains("team red") || text.contains("team blue"))
            },
            WAIT * 3,
        )
        .await
        .context("waiting for Capture to assign a team")?;
    Ok(matches!(team, BotEvent::SystemMessage(text) if text.contains("team red")))
}

#[tokio::test]
async fn a_lobby_menu_enters_a_match_and_queues_again_after_the_result() -> Result<()> {
    with_game(24_540..24_550, async |lobby| {
        let mut first = lobby.connect("First").await?;
        let mut second = lobby.connect("Second").await?;
        lobby.both_in_lobby().await?;
        lobby.click(&mut first).await?;
        let ticket = lobby.ticket(&mut first).await?;
        lobby.click(&mut second).await?;
        let (one, two) = tokio::try_join!(is_red(&mut first), is_red(&mut second))?;
        ensure!(one != two, "both players were on the same team");
        lobby
            .wait_for("queue.inspect", "the arena's start acknowledgement", |q| {
                q["matches"][0]["group"] == json!(lobby.game)
                    && q["matches"][0]["players"] == 2
                    && q["matches"][0]["phase"] == "running"
            })
            .await?;
        let red = if one { &mut first } else { &mut second };
        red.move_to(9.5, 64.0, 0.5).await?;
        until(red, |events| told(events, "red wins")).await?;
        lobby.both_in_lobby().await?;
        // The result and the returning lobby seats arrive in separate reports.
        let results = lobby
            .wait_for("game.results.list", "the live round result", |rows| {
                rows[0]["group_id"] == json!(lobby.game)
            })
            .await?;
        ensure!(
            results.as_array().is_some_and(|rows| rows.len() == 1)
                && results[0]["development"] != true
                && results[0]["record"]["game"] == "hill"
                && results[0]["record"]["winner"] == "red"
                && results[0]["record"]["outcome"] == "finished",
            "{results:?}"
        );

        // The same connection gets a fresh place after the finished match.
        lobby.click(&mut first).await?;
        let again = lobby.ticket(&mut first).await?;
        ensure!(ticket != again);

        // A dropped connection now has a place to reclaim at the usual address.
        first.disconnect().await?;
        left(&lobby.staff, "First").await?;
        lobby
            .wait_for(
                "queue.inspect",
                "reconnect grace for the second ticket",
                |q| q["retained"] == 1 && q["tickets"][0]["ticket"] == again,
            )
            .await?;
        let mut rejoined = lobby.connect("First").await?;
        ensure!(lobby.ticket(&mut rejoined).await? == again);
        rejoined.command("/cancel").await?;
        lobby.both_in_lobby().await?;
        rejoined.disconnect().await?;
        second.disconnect().await?;
        Ok(())
    })
    .await
}

#[tokio::test]
async fn cancel_from_a_menu_queue_returns_to_a_restarted_lobby() -> Result<()> {
    with_game(24_550..24_560, async |lobby| {
        let mut bot = lobby.connect("Visitor").await?;
        let before = lobby.ready.occupied(&lobby.staff).await?;
        lobby.click(&mut bot).await?;
        let ticket = lobby.ticket(&mut bot).await?;
        let mut scale = lobby.ready.group();
        scale["replicas"] = json!(0);
        replanned(&lobby.staff, "group.scale", scale.clone()).await?;
        lobby.ready.until(&lobby.staff, "the original lobby to stop", |row, _| {
            row["id"] == before["target"]["replica"] && row["phase"] == "stopped"
        }).await?;

        bot.command("/cancel").await?;
        bot.wait_for(
            |event| matches!(event, BotEvent::SystemMessage(text) if text.contains("Waiting for a lobby")),
            WAIT,
        ).await?;
        lobby.wait_for("queue.inspect", "the admission ticket instead of the game", |q| {
            q["tickets"].as_array().is_some_and(|rows| rows.len() == 1
                && rows[0]["room"].is_null() && rows[0]["ticket"] != ticket)
        }).await?;
        scale["replicas"] = json!(1);
        placed(&lobby.staff, "group.scale", scale).await?;
        let after = lobby.ready.occupied(&lobby.staff).await?;
        ensure!(after["target"] != before["target"]);
        lobby_echo(&lobby.ready, &lobby.staff, &mut bot, "back in the lobby").await?;
        bot.disconnect().await?;
        Ok(())
    }).await
}

/// Nobody made a menu, a gate or a route here. The proxy names the game, and
/// what a click on that name sends is the way to the match.
#[tokio::test]
async fn play_leads_from_a_plain_lobby_through_the_waiting_room_to_the_match() -> Result<()> {
    with_open_game(24_620..24_630, false, async |lobby| {
        let says = async |bot: &mut Bot, command: &str, answer: &str| {
            bot.command(command).await?;
            until(bot, |events| told(events, answer))
                .await
                .with_context(|| format!("waiting for {answer:?} after {command}"))
        };
        let mut first = lobby.connect("First").await?;
        let mut second = lobby.connect("Second").await?;
        for bot in [&mut first, &mut second] {
            // The proxy puts its commands into the tree of every server. A
            // client completes and colours only what stands there.
            let seen = until(bot, |events| told(events, "Open now: [Hill]"))
                .await
                .context("waiting for the hint in the lobby")?;
            for name in ["\u{5}lobby", "\u{4}play"] {
                let listed = seen.iter().any(|event| {
                    matches!(event, BotEvent::Commands(tree)
                        if tree.windows(name.len()).any(|part| part == name.as_bytes()))
                });
                ensure!(listed, "{name:?} is missing in the command tree");
            }
        }
        for command in ["/lobby", "/hub"] {
            says(&mut first, command, "You are already in the lobby.").await?;
        }
        says(&mut first, "/play", "[Hill]  nobody yet").await?;
        let unknown = "There is no open game called moon.\n[Hill]";
        says(&mut first, "/play moon", unknown).await?;

        first.complete("/play h").await?;
        let hill = |events: &[BotEvent]| {
            matches!(events.last(), Some(BotEvent::Completions(keys)) if keys == &["hill"])
        };
        until(&mut first, hill).await.context("completing /play")?;

        first.command("/play hill").await?;
        lobby.ticket(&mut first).await?;
        says(&mut first, "/play hill", "You are waiting for a game.").await?;
        second.command("/play HILL").await?;
        let (one, two) = tokio::try_join!(is_red(&mut first), is_red(&mut second))?;
        ensure!(one != two, "both players were on the same team");
        lobby
            .wait_for("queue.inspect", "the arena's start acknowledgement", |q| {
                q["matches"][0]["players"] == 2 && q["matches"][0]["phase"] == "running"
            })
            .await?;
        // The command works in a game as well.
        says(&mut second, "/play hill", "You are already in Hill.").await?;

        let red = if one { &mut first } else { &mut second };
        red.move_to(9.5, 64.0, 0.5).await?;
        until(red, |events| told(events, "red wins")).await?;
        lobby
            .wait_for("queue.inspect", "the end of the match", |q| {
                q["matches"].as_array().is_some_and(Vec::is_empty)
            })
            .await?;
        lobby.both_in_lobby().await?;
        // The hint came once. The list still answers.
        let seen = says(&mut first, "/play", "[Hill]").await?;
        ensure!(!told(&seen, "Open now:"), "a second hint: {seen:?}");

        let network = json!({"network_id": lobby.ready.network_id});
        let mut settings = lobby
            .staff
            .read::<Value>("queue.settings.get", &network)
            .await?
            .output;
        settings["policy"]["rooms"] = json!([]);
        let input = json!({
            "network_id": lobby.ready.network_id,
            "expected_revision": settings["revision"], "policy": settings["policy"],
        });
        change(&lobby.staff, "queue.settings.set", input).await?;
        says(&mut first, "/play hill", "Hill is closed right now.").await?;
        says(&mut second, "/play", "No game is open right now.").await?;
        first.disconnect().await?;
        second.disconnect().await?;
        Ok(())
    })
    .await
}

/// Whoever leaves a round reaches the lobby, and no other game until it ends.
#[tokio::test]
async fn lobby_leaves_a_round_after_a_second_choice() -> Result<()> {
    with_open_game(24_630..24_640, false, async |lobby| {
        let says = async |bot: &mut Bot, command: &str, answer: &str| {
            bot.command(command).await?;
            until(bot, |events| told(events, answer))
                .await
                .with_context(|| format!("waiting for {answer:?} after {command}"))
        };
        let mut first = lobby.connect("First").await?;
        let mut second = lobby.connect("Second").await?;
        // Both know the way, and one of them changes their mind first.
        first.command("/play hill").await?;
        lobby.ticket(&mut first).await?;
        says(&mut first, "/lobby", "Returning to a lobby.").await?;
        lobby.both_in_lobby().await?;

        first.command("/play hill").await?;
        second.command("/play hill").await?;
        let (one, two) = tokio::try_join!(is_red(&mut first), is_red(&mut second))?;
        ensure!(one != two, "both players were on the same team");
        lobby
            .wait_for("queue.inspect", "the running match", |q| {
                q["matches"][0]["players"] == 2 && q["matches"][0]["phase"] == "running"
            })
            .await?;
        let question = "You are in a round. If you leave, it is over for you";
        says(&mut first, "/lobby", question).await?;
        // A double click is not a second choice.
        sleep(Duration::from_secs(1)).await;
        first.command("/lobby").await?;
        lobby
            .wait_for(
                "reservation.inspect",
                "a lobby seat beside the round",
                |view| {
                    view["reservations"].as_array().is_some_and(|seats| {
                        seats.iter().any(|seat| {
                            seat["target"]["replica"] == lobby.menu["instance_id"]
                                && seat["status"] == "occupied"
                        })
                    })
                },
            )
            .await?;
        let running = "Your last round is still running.";
        says(&mut first, "/play hill", running).await?;

        // The other one wins alone, and the lobby names the game by itself.
        let winner = if two { "red wins" } else { "blue wins" };
        second.move_to(9.5, 64.0, 0.5).await?;
        until(&mut second, |events| told(events, winner)).await?;
        until(&mut first, |events| told(events, "Open now: [Hill]"))
            .await
            .context("waiting for the open games after the round")?;
        first.disconnect().await?;
        second.disconnect().await?;
        Ok(())
    })
    .await
}
