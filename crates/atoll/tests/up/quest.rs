//! One quest from its installation to its payment on a running network. Every
//! account, right, click and result here is a real one.

use atoll_control::{
    CLICKS_DIR, LIVE_FILE, LiveFile,
    settlement::{
        ledger::{self, Account, Owner},
        publication::{PUBLISHED, Published},
    },
};
use atoll_store::{EventStream, ReadTransaction, Storage};
use atoll_testkit::InteractionChange;
use atoll_wire::menus::ClickMode;

use super::*;

const READ: &str = "trail.progress.read";
const TOKENS: u64 = 10;

/// Somebody with one role in this network.
async fn person(ready: &Ready, owner: &Client, handle: &str, role: &str) -> Result<Client> {
    let secret = OperationId::generate().to_string();
    let input = json!({"handle": handle, "display_name": handle,
        "password": handed_over(&secret)});
    let account = change(owner, "account.create", input).await?;
    let input = json!({"account_id": account, "role": role,
        "scope": Scope::Network(ready.network_id)});
    change(owner, "role.assign", input).await?;
    accept_invitation(ready, handle, &secret).await
}

/// A published course for one player, which knows nothing of quests. Returns
/// its map entry and the map itself.
pub(super) async fn publish_course(staff: &Client) -> Result<[Value; 2]> {
    let input = json!({"template": "parkour", "key": "course", "name": "Course",
        "values": {"players": 1, "numbers": {"runs": 1}}});
    let made = change(staff, "game.scaffold", input).await?;
    let entry = made["entries"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["key"] == "games:course/map"))
        .context("no map entry")?;
    let report = report_for_game(staff, "course").await?;
    ensure!(levels(&report) == [true; 5], "{report}");
    change(staff, "game.publish", json!({"key": "course"})).await?;
    let maps = staff
        .read::<Vec<Value>>("map.list", &json!({}))
        .await?
        .output;
    let map = maps
        .iter()
        .find(|row| row["branches"]["main"] == made["manifest"]["world"])
        .context("no generated map")?;
    Ok([entry["id"].clone(), map["id"].clone()])
}

/// The folder of the example.
pub(super) const TRAIL: &str = "examples/parts/beacon-quests";

/// Install an unchanged folder, then review and publish what it brings.
pub(super) async fn install(staff: &Client, folder: &str) -> Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(folder);
    let files =
        atoll_part::read_folder(&folder).map_err(|_| anyhow::anyhow!("read the part's folder"))?;
    let bytes = atoll_part::encode_folder(&files)?;
    let receipt: Value = staff.upload("part", None, bytes).await?;
    let input = json!({"upload": receipt["upload"]});
    let installed = change(staff, "part.install", input).await?;
    publish_draft(staff, &installed["draft_id"]).await
}

/// Review and publish a draft that an operation has written.
pub(super) async fn publish_draft(staff: &Client, draft: &Value) -> Result<()> {
    let input = json!({"environment": "dev"});
    let drafts = staff
        .read::<Value>("kraken.draft.list", &input)
        .await?
        .output;
    let row = drafts["items"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["draft_id"] == *draft))
        .with_context(|| format!("no draft {draft}: {drafts}"))?;
    let input = json!({"draft_id": draft, "expected": row["edit_version"]});
    let submitted = change(staff, "kraken.review.request", input).await?;
    release_submission(staff, draft, &submitted).await?;
    Ok(())
}

/// A quest that needs a win on the course and then its beacon, the menu that
/// offers it and the sign at the beacon. Returns the release, the quest and
/// the menu.
async fn publish_quest(staff: &Client, [map, world]: &[Value; 2]) -> Result<(String, [Value; 2])> {
    let text = |line: &str| json!({"translations": {}, "packaged": line});
    let locales = json!({"network_default": "en", "required": []});
    let action = |quest: &Value, name: &str| {
        json!({"kind": "interact", "family": "trail.quest",
        "entry": quest, "action": name})
    };
    let prize = |_: &[Value]| {
        json!({"grants": [{"kind": "currency",
            "currency": "trail:tokens", "amount": TOKENS}]})
    };
    let beacon = |_: &[Value]| json!({"map": map, "marker": "beacon"});
    let quest = |ids: &[Value]| {
        json!({"title": "Light the beacon", "reward": ids[0], "steps": [
            {"id": "course", "condition": "win", "map": map},
            {"id": "beacon", "condition": "return", "map": map, "place": ids[1]}]})
    };
    let note =
        |_: &[Value]| json!({"display_name": [{"text": "Quest"}], "material": "minecraft:paper"});
    let menu = |ids: &[Value]| {
        json!({"locales": locales, "pages": [{"title": text("Quests"), "rows": 1, "slots": [{
            "index": 0, "item": ids[3], "label": text("Light it · <online:int> online"),
            "action": action(&ids[2], "accept")}]}]})
    };
    // Two blocks in front of the start, at eye level.
    let sign = |ids: &[Value]| {
        let mut light = action(&ids[2], "turn_in");
        light["place"] = ids[1].clone();
        json!({"locales": locales, "on_click": light,
            "lines": [text("The beacon is dark"), text("Finish the course"), text("Then light it")],
            "placements": [{"place": {"kind": "map", "map": world},
                "position": [0.5, 65.0, 2.5], "yaw": 180}]})
    };
    let (release, ids) = publish_entries(
        staff,
        &[
            ("hub:prize", "atoll.reward", &prize),
            ("hub:beacon", "trail.place", &beacon),
            ("hub:light", "trail.quest", &quest),
            ("hub:note", "atoll.item", &note),
            ("hub:quests", "atoll.menu", &menu),
            ("hub:sign", "atoll.hologram", &sign),
        ],
    )
    .await?;
    Ok((release, [ids[2].clone(), ids[4].clone()]))
}

/// Open the course for one player at a time. Returns its group and its first
/// server.
pub(super) async fn open_course(
    ready: &Ready,
    staff: &Client,
    release: &str,
) -> Result<(Ready, Value)> {
    let input = json!({"key": "course", "release": release,
        "room": {"minimum": 1, "capacity": 1, "countdown_seconds": 0}});
    let opened = placed(staff, "game.launch", input).await?;
    let arena = Ready {
        group_id: serde_json::from_value(opened["group_id"].clone())?,
        ..ready.clone()
    };
    let first = arena
        .until(staff, "the arena", started(release, &Value::Null))
        .await?;
    Ok((arena, first))
}

/// One lifetime of the lobby, for a single visitor.
pub(super) struct Town<'a> {
    pub(super) ready: &'a Ready,
    pub(super) staff: &'a Client,
    pub(super) lobby: Value,
}

impl Town<'_> {
    async fn visitor(&self) -> Result<Bot> {
        let options = BotOptions {
            connect_timeout: WAIT,
            ..collector("Visitor")
        };
        let bot = Bot::connect(self.ready.public, options).await?;
        self.home(1).await?;
        Ok(bot)
    }

    /// Wait until the seats and the rounds of the network look like this.
    pub(super) async fn wait_for(
        &self,
        what: &str,
        found: impl Fn(&Value, &Value) -> bool,
    ) -> Result<()> {
        let input = json!({"network_id": self.ready.network_id});
        let mut last = Value::Null;
        let result = timeout(WAIT * 3, async {
            loop {
                let read = async |name: &'static str| {
                    let answer = self.staff.read::<Value>(name, &input).await?;
                    anyhow::Ok(answer.output)
                };
                let seats = read("reservation.inspect").await?;
                let queue = read("queue.inspect").await?;
                if found(&seats, &queue) {
                    return anyhow::Ok(());
                }
                last = json!([seats, queue]);
                sleep(Duration::from_millis(500)).await;
            }
        })
        .await;
        result.with_context(|| format!("waiting for {what}, last seen {last}"))?
    }

    /// Wait until every visitor stands in the lobby and no round is left.
    pub(super) async fn home(&self, visitors: usize) -> Result<()> {
        self.wait_for("the lobby", |seats, queue| {
            let rows = seats["reservations"].as_array().into_iter().flatten();
            let seated = rows.filter(|row| {
                row["status"] == "occupied"
                    && row["target"]["replica"] == self.lobby["id"]
                    && row["target"]["generation"] == self.lobby["generation"]
            });
            seated.count() == visitors
                && seats["occupied"] == visitors
                && seats["held"] == 0
                && queue["matches"] == json!([])
        })
        .await
    }

    async fn accept(&self, bot: &mut Bot, menu: &Value) -> Result<()> {
        let mut request = self.ready.group();
        request["instance_id"] = self.lobby["id"].clone();
        request["generation"] = self.lobby["generation"].clone();
        request["player"] = json!(bot.uuid());
        request["menu"] = menu.clone();
        on_arrival(self.staff, "menu.open", request).await?;
        // A number instead of a dash proves that the lobby can send the click.
        let (window, state) = timeout(WAIT, async {
            loop {
                let (window, state, label) = page(bot).await?;
                if !label.contains('–') {
                    return anyhow::Ok((window, state));
                }
            }
        })
        .await
        .context("waiting for live network values in the menu")??;
        bot.click_window(window, state, 0, 0, ClickMode::Pickup)
            .await?;
        until(bot, |seen| told(seen, "Quest accepted."))
            .await
            .context("waiting for the quest")?;
        Ok(())
    }

    /// Start a round, face the sign at the beacon and return its click box.
    async fn enter(&self, bot: &mut Bot) -> Result<i32> {
        self.home(1).await?;
        // The sign of an earlier round is among the old events.
        forget(bot);
        bot.command("/play course").await?;
        let sign = |seen: &[BotEvent]| {
            seen.iter().find_map(|event| match event {
                BotEvent::Interaction(InteractionChange::Spawned(id, _)) => Some(*id),
                _ => None,
            })
        };
        let seen = until(bot, |seen| {
            told(seen, "go when ready") && sign(seen).is_some()
        })
        .await
        .context("waiting for the course and its sign")?;
        // A round counts once the network has heard of its start. If the arena
        // dies before that, the visitor keeps the place in the queue and gets
        // another round instead of the lobby.
        self.wait_for("the arena's start acknowledgement", |_, queue| {
            queue["matches"][0]["phase"] == "running"
        })
        .await?;
        aim(bot, [0, 65, 2]).await?;
        sign(&seen).context("no sign")
    }
}

/// Skip what the bot has seen and not read yet.
pub(super) fn forget(bot: &mut Bot) {
    let next = bot.events().resubscribe();
    *bot.events() = next;
}

/// Run the course once, over the checkpoints of the template, until the part
/// says what the round has changed.
pub(super) async fn win(bot: &mut Bot, result: &str) -> Result<()> {
    for ([x, y, z], answer) in [
        ([11.5, 64.0, 1.5], "checkpoint 1 at"),
        ([19.5, 65.0, 1.5], "checkpoint 2 at"),
        ([28.0, 66.0, 1.5], " finished in"),
    ] {
        bot.move_to(x, y, z).await?;
        until(bot, |seen| told(seen, answer))
            .await
            .with_context(|| format!("waiting for {answer:?}"))?;
    }
    until(bot, |seen| told(seen, result))
        .await
        .context("waiting for the result of the round")?;
    Ok(())
}

/// How many deliveries of the parts are in the audit log.
async fn deliveries(owner: &Client) -> Result<usize> {
    let filter = json!({"operation": "part.deliver", "limit": 100});
    let page = owner.read::<Value>("audit.query", &filter).await?.output;
    Ok(page["items"].as_array().context("no audit entries")?.len())
}

/// A ready server with this release in another process than before.
fn started(release: &str, before: &Value) -> impl Fn(&Value, &Value) -> bool {
    move |row, _| {
        row["phase"] == "ready"
            && row["runtime"]["release"] == release
            && ["id", "generation", "restarts"]
                .iter()
                .any(|key| row[key] != before[key])
    }
}

/// The directory that one server shares with its node.
pub(super) struct Exchange(PathBuf);

impl Exchange {
    pub(super) async fn of(data: &Path, server: &Value) -> Result<Self> {
        let id = server["id"].as_str().context("missing instance")?;
        let exchange = Self(data.join("node/dev/instances").join(id));
        // A server without fresh values from the network refuses every click.
        timeout(WAIT, async {
            loop {
                if let Ok(bytes) = fs::read(exchange.0.join("data").join(LIVE_FILE))
                    && let Ok(file) = serde_json::from_slice::<LiveFile>(&bytes)
                    && server["generation"] == file.values.generation
                {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("waiting for the arena to hear from the network")?;
        Ok(exchange)
    }

    /// End the server's process the way a crash does.
    fn crash(&self, server: &Value) -> Result<()> {
        let generation = self.0.join(server["generation"].to_string());
        let record: Value = serde_json::from_slice(&fs::read(generation.join("status.json"))?)?;
        let pid = record["pid"].as_u64().context("missing PID")?;
        signal(Pid::from_u32(u32::try_from(pid)?), Signal::Kill)
    }

    fn click(&self) -> Result<Option<PathBuf>> {
        for entry in fs::read_dir(self.0.join("data").join(CLICKS_DIR))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// Wait until the node has sent every click and has read the answer.
    pub(super) async fn sent(&self) -> Result<()> {
        timeout(WAIT, async {
            while self.click()?.is_some() {
                sleep(Duration::from_millis(50)).await;
            }
            anyhow::Ok(())
        })
        .await
        .context("waiting for the node to hand the click over")?
    }

    /// Click while the node stands still, and return its copy of the click.
    /// The node deletes a click only once it has the answer.
    pub(super) async fn hold(
        &self,
        node: u32,
        click: impl AsyncFnOnce() -> Result<()>,
    ) -> Result<(PathBuf, Vec<u8>)> {
        let node = Pid::from_u32(node);
        signal(node, Signal::Stop)?;
        let click = timeout(Duration::from_secs(5), async {
            click().await?;
            loop {
                if let Some(path) = self.click()? {
                    let bytes = fs::read(&path)?;
                    return anyhow::Ok((path, bytes));
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        signal(node, Signal::Continue)?;
        click.context("waiting for the click in the spool")?
    }

    /// Put the click back. The node has never had an answer then, so it asks
    /// again.
    pub(super) async fn repeat(&self, (path, click): (PathBuf, Vec<u8>)) -> Result<()> {
        self.sent().await?;
        let copy = path.with_extension("copy");
        fs::write(&copy, click)?;
        fs::rename(copy, path)?;
        self.sent().await
    }
}

/// How many players are on their way and how many have finished.
async fn progress(reader: &Client, quest: &Value) -> Result<[Value; 2]> {
    let page = reader
        .read::<Value>("trail.participation", &json!({"quest": quest}))
        .await?
        .output;
    Ok([page["active"].clone(), page["completed"].clone()])
}

/// Read the stopped installation: one payment, and one public event that does
/// not say who caused it.
async fn settled(data: &Path, network: NetworkId, player: PlayerRef) -> Result<()> {
    let store = Store::open(data)?;
    let player = player.to_string();
    let account = Account {
        owner: Owner::Player(player.clone()),
        currency: "trail:tokens".into(),
    };
    let balance = store.read(|tx| ledger::balance(tx, network, &account))?;
    ensure!(balance.amount == TOKENS, "paid {}", balance.amount);

    let tail = store.read(ReadTransaction::outbox_tail)?;
    let mut events = store.subscribe_from(0);
    let mut kinds = Vec::new();
    loop {
        let event = events.recv().await?.context("the log ended early")?;
        if event.topic == PUBLISHED {
            ensure!(!event.payload.to_string().contains(&player));
            kinds.push(serde_json::from_value::<Published>(event.payload)?.kind);
        }
        if event.seq >= tail {
            break;
        }
    }
    ensure!(kinds == ["trail.completed"], "{kinds:?}");
    Ok(())
}

// Accept in the lobby, win in the arena and light the beacon there. In between
// the arena crashes under the player. The answer to the click on the beacon
// gets lost, then the power fails and the player clicks once more.
#[tokio::test]
async fn beacon_quests_survives_transfer_restart_and_a_lost_receipt() -> Result<()> {
    let guests = atoll_game_host::testing::fixtures(Path::new(env!("CARGO_TARGET_TMPDIR")))
        .map_err(anyhow::Error::msg)?;
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let data = dir.path();
    let ports = 24_660..24_680;
    let password = bootstrap(data, true).await?;
    let (network, ready, fixture) = game_network(data, home.path(), ports.clone(), &guests).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    for schemas in ["install_packs", "install_interactions", "install_gameplay"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    let course = publish_course(&staff).await?;
    install(&staff, TRAIL).await?;
    let (release, [quest, menu]) = publish_quest(&staff, &course).await?;
    let lobby = ready.serving_release(&staff, &release).await?;
    let (arena, first) = open_course(&ready, &staff, &release).await?;
    let group_id = arena.group_id;

    // The owner may read the numbers of the quest. Others need the right.
    let input = json!({"name": "guide", "capabilities": ["network.read", READ]});
    change(&owner, "role.create", input).await?;
    let guide = person(&ready, &owner, "guide", "guide").await?;
    let guest = person(&ready, &owner, "guest", "viewer").await?;
    for reader in [&staff, &guide] {
        ensure!(progress(reader, &quest).await? == [0, 0]);
    }
    let input = json!({"quest": quest});
    let denied = guest.read::<Value>("trail.participation", &input).await;
    ensure!(denied.is_err_and(|error| error.code == ErrorCode::Forbidden));
    let pages = guest
        .read::<Value>("part.studio.list", &json!({}))
        .await?
        .output;
    ensure!(pages["items"] == json!([]), "{pages}");

    let town = Town {
        ready: &ready,
        staff: &staff,
        lobby,
    };
    let mut bot = town.visitor().await?;
    let player = staff
        .read::<PlayerRef>("player.lookup", &json!({"name": "Visitor"}))
        .await?
        .output;
    town.accept(&mut bot, &menu).await?;
    town.enter(&mut bot).await?;
    win(&mut bot, "Step complete.").await?;
    ensure!(progress(&guide, &quest).await? == [1, 0]);

    town.enter(&mut bot).await?;
    Exchange::of(data, &first).await?.crash(&first)?;
    let second = arena
        .until(
            &staff,
            "the arena after its crash",
            started(&release, &first),
        )
        .await?;
    let exchange = Exchange::of(data, &second).await?;
    let sign = town.enter(&mut bot).await?;
    let light = async || Ok(bot.interact(sign).await?);
    let click = exchange.hold(ready.node_pid, light).await?;
    until(&mut bot, |seen| told(seen, "You lit the beacon."))
        .await
        .context("waiting for the reward")?;
    exchange.repeat(click).await?;
    ensure!(progress(&guide, &quest).await? == [0, 1]);

    network.hard_stop().await?;
    drop((bot, fixture));
    let (network, ready, _fixture) = game_network(data, home.path(), ports, &guests).await?;
    let owner = ready.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(ready.network_id));
    let lobby = ready
        .until(
            &staff,
            "the lobby after the power cut",
            started(&release, &town.lobby),
        )
        .await?;
    let arena = Ready {
        group_id,
        ..ready.clone()
    };
    let third = arena
        .until(
            &staff,
            "the arena after the power cut",
            started(&release, &second),
        )
        .await?;
    Exchange::of(data, &third).await?;
    let town = Town {
        ready: &ready,
        staff: &staff,
        lobby,
    };
    let mut bot = town.visitor().await?;
    let sign = town.enter(&mut bot).await?;
    // The part has nothing to say about another click, so the player reads
    // nothing. The audit log shows that it has dealt with it.
    let before = deliveries(&owner).await?;
    bot.interact(sign).await?;
    timeout(WAIT, async {
        while deliveries(&owner).await? == before {
            sleep(Duration::from_millis(200)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for the part to deal with another click")??;
    ensure!(progress(&staff, &quest).await? == [0, 1]);
    bot.disconnect().await?;
    network.shutdown().await?;
    settled(data, ready.network_id, player).await
}
