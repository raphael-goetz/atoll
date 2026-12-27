//! A published game reached from a real lobby, through a released menu.

use super::*;
use atoll_wire::menus::ClickMode;

struct Lobby {
    ready: Ready,
    staff: Client,
    game: GroupId,
    menu: Value,
}

async fn with_game(
    ports: std::ops::Range<u16>,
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
    ready.serving_release(&staff, release).await?;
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

    let menu = publish_menu(&ready, &staff, game).await?;
    let lobby = Lobby {
        ready,
        staff,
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
    async fn connect(&self, name: &str) -> Result<Bot> {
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
