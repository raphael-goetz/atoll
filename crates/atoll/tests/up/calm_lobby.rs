//! Games come and change while people stand in a lobby with a map of its own.

use super::{
    live_games::{Lobby, with_open_game},
    *,
};
use atoll_wire::{menus::WindowPacket, player::PlayerPacket};
use std::sync::{Arc, Mutex};

/// Somebody who stands in the lobby. A task reads the whole connection and
/// keeps what a person would notice, while the test waits for other things.
struct Visitor {
    bot: Bot,
    noticed: Arc<Mutex<Vec<BotEvent>>>,
    place: [f64; 3],
}

fn noticeable(event: &BotEvent) -> bool {
    matches!(
        event,
        BotEvent::PositionSync { .. }
            | BotEvent::Reconfigured { .. }
            | BotEvent::Transfer { .. }
            | BotEvent::Disconnect { .. }
            | BotEvent::PackPush { .. }
            | BotEvent::PackPop { .. }
            | BotEvent::Died
            | BotEvent::Player(PlayerPacket::Login { .. } | PlayerPacket::Respawn { .. })
            | BotEvent::Window(WindowPacket::Close(_))
    )
}

impl Visitor {
    async fn walk_to(lobby: &Lobby, name: &str, place: [f64; 3]) -> Result<Self> {
        let mut bot = lobby.connect(name).await?;
        located(&lobby.staff, name).await?;
        ensure!(bot.position() != place);
        let [x, y, z] = place;
        bot.move_to(x, y, z).await?;
        // The server has handled the steps once it repeats a later message.
        let line = format!("{name} is here");
        bot.chat(&line).await?;
        bot.wait_for(
            |event| matches!(event, BotEvent::Chat { text, .. } if text.contains(&line)),
            WAIT,
        )
        .await?;
        let noticed = Arc::new(Mutex::new(Vec::new()));
        let mut wire = bot.events().resubscribe();
        let kept = noticed.clone();
        tokio::spawn(async move {
            while let Ok(event) = wire.recv().await {
                if noticeable(&event) {
                    kept.lock().unwrap().push(event);
                }
            }
        });
        Ok(Self {
            bot,
            noticed,
            place,
        })
    }

    /// Skip what the bot has not read yet, before an answer is awaited.
    fn now(&mut self) {
        let next = self.bot.events().resubscribe();
        *self.bot.events() = next;
    }

    /// Nothing since the last check moved this player, sent them to another
    /// server or asked them for a pack. Their menu closed if it had to, and
    /// only then.
    fn undisturbed(&mut self, menu_closes: bool) -> Result<()> {
        let mut noticed = std::mem::take(&mut *self.noticed.lock().unwrap());
        if menu_closes {
            let all = noticed.len();
            noticed.retain(|event| !matches!(event, BotEvent::Window(_)));
            ensure!(noticed.len() < all, "the menu stayed open");
        }
        ensure!(noticed.is_empty(), "somebody noticed: {noticed:?}");
        ensure!(self.bot.position() == self.place);
        Ok(())
    }

    async fn reads(&mut self, line: &str) -> Result<()> {
        use atoll_wire::figures::FigurePacket;
        self.bot
            .wait_for(
                |event| {
                    matches!(event, BotEvent::Figure(FigurePacket::Data { data, .. })
                        if data.text.as_deref() == Some(line))
                },
                WAIT,
            )
            .await
            .with_context(|| format!("waiting for {line:?} on the hologram"))?;
        Ok(())
    }

    async fn plays(&mut self, answer: &str) -> Result<()> {
        self.now();
        self.bot.command("/play").await?;
        until(&mut self.bot, |seen| told(seen, answer))
            .await
            .with_context(|| format!("waiting for {answer:?} after /play"))?;
        Ok(())
    }
}

/// A lobby made from the field of the game: no teams, and a start for each of
/// three people.
pub(super) struct OwnMap {
    pub(super) id: Value,
    pub(super) revision: Value,
    metadata: Value,
}

impl OwnMap {
    pub(super) async fn from_field(ready: &Ready, staff: &Client) -> Result<Self> {
        let maps = staff
            .read::<Vec<Value>>("map.list", &json!({}))
            .await?
            .output;
        let field = maps.first().context("no map")?;
        let input = json!({"map": field["id"], "branch": "main", "name": "Lobby"});
        let id = change(staff, "map.clone", input).await?["id"].clone();
        let branch = json!({"map": id, "branch": "main"});
        let own = staff.read::<Value>("map.metadata", &branch).await?.output;
        let mut metadata = own["metadata"].clone();
        metadata["teams"] = json!({});
        metadata["players"] = json!({"min": 1, "max": 3});
        let spawns = metadata["spawns"].as_object_mut().context("no spawns")?;
        for spawn in spawns.values_mut() {
            spawn["team"] = Value::Null;
        }
        let start = spawns.values().next().context("no start")?.clone();
        for (name, z) in [("third", 3.5), ("second", 2.5)] {
            if spawns.len() < 3 {
                let mut start = start.clone();
                start["position"]["xyz"] = json!([2.5, 64.0, z]);
                spawns.insert(name.into(), start);
            }
        }
        let mut map = Self {
            id,
            revision: own["revision"].clone(),
            metadata,
        };
        map.save(staff).await?;
        let network = json!({"network_id": ready.network_id});
        let templates = staff
            .read::<Vec<Value>>("template.list", &network)
            .await?
            .output;
        let template = template_named(&templates, "lobby")?;
        let runtime = serde_json::from_value(template["revisions"]["1"]["runtime_digest"].clone())?;
        let profile = atoll_world::ValidationProfile::vanilla(runtime);
        let input = json!({"map": map.id, "expected": null, "profile": profile});
        change(staff, "map.release.configure", input).await?;
        Ok(map)
    }

    async fn save(&mut self, staff: &Client) -> Result<()> {
        let input = json!({"map": self.id, "branch": "main", "revision": self.revision,
            "metadata": self.metadata});
        self.revision = change(staff, "map.metadata.update", input).await?["revision"].clone();
        Ok(())
    }
}

/// Review and publish a revision of the map, and return the release.
pub(super) async fn release_map(staff: &Client, map: &Value, revision: &Value) -> Result<Value> {
    let submit = json!({"map": map, "branch": "main", "revision": revision});
    let key = change(staff, "map.candidate.submit", submit).await?["key"].clone();
    let evidence = change(staff, "map.candidate.validate", key.clone()).await?["digest"].clone();
    let vote = json!({"key": key, "decision": "approve"});
    change(staff, "map.candidate.review", vote).await?;
    let publish = json!({"key": key, "evidence": evidence});
    Ok(change(staff, "map.release.publish", publish).await?["id"].clone())
}

/// Bind the lobby to this release of the map and wait for its new server.
pub(super) async fn move_in(
    ready: &Ready,
    staff: &Client,
    map: &Value,
    release: &Value,
) -> Result<Value> {
    let network = json!({"network_id": ready.network_id});
    let group = staff
        .read::<Value>("group.get", &ready.group())
        .await?
        .output;
    let templates = staff
        .read::<Vec<Value>>("template.list", &network)
        .await?
        .output;
    let template = template_named(&templates, "lobby")?;
    let mut manifest = template["revisions"][group["revision"].to_string()].clone();
    manifest["map"] = Value::Null;
    let input = json!({
        "template": {
            "network_id": ready.network_id, "template_id": template["id"], "manifest": manifest,
        },
        "sources": [{"map": map, "selector": {"release": release}}],
        "roster": {"players": 3},
    });
    let bound = replanned(staff, "map.template.publish", input).await?;
    let revision = bound["template"]["revision"].clone();
    let mut rollout = ready.group();
    rollout["expected_revision"] = group["revision"].clone();
    rollout["revision"] = revision.clone();
    rollout["settings"] = json!({"canary": 1, "batch": 1, "limits": {
        "max_startup_seconds": 120, "max_tick_ns": 50_000_000,
        "max_rss_bytes": 1_u64 << 30, "min_tps_milli": 15_000}});
    placed(staff, "group.rollout.begin", rollout).await?;
    ready
        .until(staff, "the lobby on its own map", |row, group| {
            matches!(row["phase"].as_str(), Some("ready" | "allocated"))
                && row["revision"] == revision
                && group["rollout"]["status"] == "completed"
        })
        .await
}

/// The build of the Java pack for this release. Another one closes every menu.
async fn pack(staff: &Client, release: &str) -> Result<Value> {
    let packs = staff
        .read::<Vec<Value>>("pack.list", &json!({}))
        .await?
        .output;
    let pack = packs.iter().find(|pack| pack["release"] == release);
    Ok(pack.context("no pack for this release")?["manifest"].clone())
}

/// Test, publish and launch the game the way its author does. Return the
/// release that the lobby serves afterwards.
async fn launch(lobby: &Lobby, key: &str) -> Result<String> {
    let staff = &lobby.staff;
    let report = report_for_game(staff, key).await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    let key = json!({"key": key});
    let published = change(staff, "game.publish", key.clone()).await?;
    let release = published["release_id"].as_str().context("no release")?;
    let launched = placed(staff, "game.launch", key).await?;
    ensure!(launched["release_id"] == release, "{launched}");
    Ok(release.to_owned())
}

#[tokio::test]
async fn nobody_in_the_lobby_is_moved_when_a_game_or_a_menu_changes() -> Result<()> {
    with_open_game(24_640..24_660, false, async |lobby| {
        let (ready, staff) = (&lobby.ready, &lobby.staff);

        let mut map = OwnMap::from_field(ready, staff).await?;
        let release = release_map(staff, &map.id, &map.revision).await?;
        move_in(ready, staff, &map.id, &release).await?;
        let network = json!({"network_id": ready.network_id});
        let templates = staff
            .read::<Vec<Value>>("template.list", &network)
            .await?
            .output;
        let template = template_named(&templates, "lobby")?;

        let text = |line: &str| json!({"translations": {}, "packaged": line});
        let locales = json!({"network_default": "en", "required": []});
        let settings =
            |_: &[Value]| json!({"routes": {"hill": lobby.game, "home": ready.group_id}});
        let icon = |_: &[Value]| {
            json!({"display_name": [{"text": "Hill"}], "material": "minecraft:emerald",
                "components": {"max_stack_size": 16}})
        };
        let menu = |ids: &[Value]| {
            json!({"locales": locales, "pages": [{"title": text("Games"), "rows": 1, "slots": [{
                "index": 0, "item": ids[1], "label": text("Play Hill"),
                "action": {"kind": "transfer", "network": ids[0], "route": "hill"}}]}]})
        };
        let sign = |ids: &[Value]| {
            json!({"locales": locales,
                "lines": [text("Lobby"), text("<destination_online:int> here")],
                "destination": {"network": ids[0], "route": "home", "empty": text("Nobody here")},
                "placements": [{"place": {"kind": "template", "template": template["id"]},
                    "position": [4.0, 66.0, 1.0], "yaw": 180}]})
        };
        let (release, ids) = publish_entries(
            staff,
            &[
                ("hub:network", "atoll.network_settings", &settings),
                ("hub:hill", "atoll.item", &icon),
                ("hub:games", "atoll.menu", &menu),
                ("hub:count", "atoll.hologram", &sign),
            ],
        )
        .await?;
        let home = ready.serving_release(staff, &release).await?;
        let build = pack(staff, &release).await?;
        let stays = async |release: &str| -> Result<()> {
            let now = ready.serving_release(staff, release).await?;
            for field in ["id", "generation"] {
                ensure!(now[field] == home[field], "a new lobby: {now}");
            }
            let group = staff
                .read::<Value>("group.get", &ready.group())
                .await?
                .output;
            ensure!(group["rollout"]["strategy"] == "live", "{group}");
            Ok(())
        };
        let open = async |visitor: &mut Visitor, label: &str| -> Result<()> {
            let mut request = ready.group();
            request["instance_id"] = home["id"].clone();
            request["generation"] = home["generation"].clone();
            request["player"] = json!(visitor.bot.uuid());
            request["menu"] = ids[2].clone();
            visitor.now();
            on_arrival(staff, "menu.open", request).await?;
            let (_, _, shown) = page(&mut visitor.bot).await?;
            ensure!(shown == label, "{shown:?} instead of {label:?}");
            Ok(())
        };

        let mut ann = Visitor::walk_to(lobby, "Ann", [4.5, 64.0, 3.5]).await?;
        let mut ben = Visitor::walk_to(lobby, "Ben", [6.5, 64.0, 2.5]).await?;
        ann.reads("Lobby\n2 here").await?;
        ann.plays("[Hill]  nobody yet").await?;
        open(&mut ann, "Play Hill").await?;

        // A rule of the open game, and its name to see the release by. Without
        // a value, the template asks for 3 points.
        let rule = json!({"template": "capture", "key": "hill", "name": "Big Hill",
            "values": {"teams": {"red": 1, "blue": 1}, "numbers": {"target": 4}}});
        change(staff, "game.scaffold", rule).await?;
        let release = launch(lobby, "hill").await?;
        stays(&release).await?;
        ensure!(
            pack(staff, &release).await? == build,
            "another pack for a rule"
        );
        for visitor in [&mut ann, &mut ben] {
            visitor.plays("[Big Hill]").await?;
            visitor.undisturbed(false)?;
        }

        // Another game opens.
        let game = json!({"template": "capture", "key": "race", "name": "Race",
            "values": {"teams": {"red": 1, "blue": 1}}});
        change(staff, "game.scaffold", game).await?;
        let release = launch(lobby, "race").await?;
        stays(&release).await?;
        for visitor in [&mut ann, &mut ben] {
            visitor.plays("[Race]").await?;
        }
        // Ann's menu stayed open through the first change. This game brings
        // its own items, so the Java pack has a new build. That closes menus.
        ensure!(pack(staff, &release).await? != build, "the same pack");
        ann.undisturbed(true)?;
        ben.undisturbed(false)?;
        open(&mut ann, "Play Hill").await?;

        // The words in the menu that Ann looks at.
        let input = json!({"environment": "dev", "name": "Words"});
        let draft = change(staff, "kraken.draft.create", input).await?["draft_id"].clone();
        let input = json!({"draft_id": draft, "expected": 0, "id": ids[2], "edits": [
            {"path": "/pages/0/slots/0/label/packaged", "value": "Climb the hill"}]});
        change(staff, "kraken.draft.patch", input).await?;
        let input = json!({"draft_id": draft, "expected": 1});
        let review = change(staff, "kraken.review.request", input).await?;
        stays(&release_submission(staff, &draft, &review).await?).await?;
        ann.undisturbed(true)?;
        ben.undisturbed(false)?;
        open(&mut ann, "Climb the hill").await?;

        // The program of a game. An empty custom section stands for the
        // change, so that nothing has to be compiled here.
        let work = tempfile::tempdir()?;
        let project = work.path().join("mine");
        let made = atoll()
            .args(["--json", "game", "new", "--template", "capture"])
            .arg(&project)
            .output()
            .await?;
        ensure!(made.status.success(), "{made:?}");
        let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
            .map_err(anyhow::Error::msg)?;
        let mut component = fs::read(&guests.capture)?;
        component.extend(b"\0\x05\x04mine");
        let output = project.join("target/wasm32-wasip2/release");
        fs::create_dir_all(&output)?;
        fs::write(output.join("game.wasm"), &component)?;
        let pushed = atoll()
            .args(["--json", "--server", &ready.origin()])
            .arg("--scope")
            .arg(json!(Scope::Network(ready.network_id)).to_string())
            .args(["game", "push", "--key", "hill"])
            .arg(&project)
            .env("ATOLL_SESSION", ready.session(&lobby.password).await?)
            .output()
            .await?;
        ensure!(pushed.status.success(), "{pushed:?}");
        let hill = json!({"key": "hill"});
        let game = staff.read::<Value>("game.get", &hill).await?.output;
        ensure!(
            game["component"] == blake3::hash(&component).to_string(),
            "{game}"
        );
        stays(&launch(lobby, "hill").await?).await?;

        // Somebody new sees both where they stood all along, and the count
        // under the newest release includes the new visitor.
        ann.undisturbed(false)?;
        ben.undisturbed(false)?;
        ann.now();
        let mut cleo = lobby.connect("Cleo").await?;
        let stands = |seen: &[BotEvent], visitor: &Visitor| {
            seen.iter().any(|event| {
                matches!(event, BotEvent::EntitySpawned { uuid, position, .. }
                    if *uuid == visitor.bot.uuid() && *position == visitor.place)
            })
        };
        until(&mut cleo, |seen| stands(seen, &ann) && stands(seen, &ben))
            .await
            .context("waiting for both where they stood")?;
        ann.reads("Lobby\n3 here").await?;
        cleo.disconnect().await?;
        left(staff, "Cleo").await?;

        // The map itself cannot change under the people on it.
        for spawn in map.metadata["spawns"]
            .as_object_mut()
            .context("no spawns")?
            .values_mut()
        {
            spawn["yaw"] = json!(90.0);
        }
        map.save(staff).await?;
        let release = release_map(staff, &map.id, &map.revision).await?;
        ann.now();
        ben.now();
        let new = move_in(ready, staff, &map.id, &release).await?;
        ensure!(new["id"] != home["id"], "{new}");
        for visitor in [&mut ann, &mut ben] {
            visitor
                .bot
                .wait_for(|event| matches!(event, BotEvent::Reconfigured { .. }), WAIT)
                .await
                .context("waiting for the new lobby")?;
        }
        ann.bot.disconnect().await?;
        ben.bot.disconnect().await?;
        Ok(())
    })
    .await
}
