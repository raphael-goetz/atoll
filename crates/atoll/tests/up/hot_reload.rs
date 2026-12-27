//! A followed release changes what people already have in a writable world.
//! All edits, deployments and player actions go through the running network.

use std::collections::BTreeSet;

use atoll_testkit::InteractionChange;
use atoll_types::instances::LogPage;
use atoll_wire::{
    items::{ItemPacket, SlotStack},
    menus::WindowPacket,
    packs::Status,
    player::PlayerPacket,
};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::*;

// Grants, mob spawns and menus share the same per-server console budget.
// Retry a rejected command only when the relay explicitly says to do so.
async fn relay(staff: &Client, name: &str, input: Value) -> Result<()> {
    timeout(WAIT, async {
        loop {
            match on_arrival(staff, name, input.clone()).await {
                Err(error)
                    if error
                        .downcast_ref::<ApiError>()
                        .is_some_and(|e| e.code == ErrorCode::RateLimited && e.retryable) =>
                {
                    sleep(Duration::from_millis(500)).await;
                }
                result => return result.map(|_| ()),
            }
        }
    })
    .await
    .with_context(|| format!("waiting for the relay to accept {name}"))?
}

/// Edit several entries in a single draft and publish their exact candidate.
async fn edit(staff: &Client, patches: &[(&Value, Value)]) -> Result<String> {
    let input = json!({"environment": "dev", "name": "Harbor changes"});
    let draft = change(staff, "kraken.draft.create", input).await?["draft_id"].clone();
    for (expected, (id, edits)) in patches.iter().enumerate() {
        let input = json!({"draft_id": draft, "expected": expected, "id": id, "edits": edits});
        change(staff, "kraken.draft.patch", input).await?;
    }
    let input = json!({"draft_id": draft, "expected": patches.len()});
    let review = change(staff, "kraken.review.request", input).await?;
    release_submission(staff, &draft, &review).await
}

async fn pack_hash(staff: &Client, release: &str) -> Result<String> {
    let input = json!({"release": release});
    let delivery = staff.read::<Value>("pack.delivery", &input).await?.output;
    Ok(delivery["packs"][0]["sha1"]
        .as_str()
        .context("missing base pack")?
        .to_owned())
}

/// A separate receiver observes the whole connection, even while the test
/// waits for one particular inventory or menu packet on the bot.
struct Viewer {
    bot: Bot,
    wire: Receiver<BotEvent>,
    visible: BTreeSet<i32>,
    offer: Option<String>,
    /// The menu the client shows, 0 for none.
    window: i32,
    /// What the client holds in its first hotbar slot now.
    hand: Option<SlotStack>,
}

/// The first hotbar slot is 36 in both the player window and our one-row
/// menu. A direct inventory update numbers the same slot from zero.
/// The outer `None` stands for an event that says nothing about the slot.
fn held(event: &BotEvent) -> Option<Option<&SlotStack>> {
    match event {
        BotEvent::Item(
            ItemPacket::Slot {
                slot: 36, stack, ..
            }
            | ItemPacket::Inventory { slot: 0, stack },
        ) => Some(stack.as_ref()),
        BotEvent::Item(ItemPacket::Content { slots, .. }) => Some(slots.get(36)?.as_ref()),
        _ => None,
    }
}

fn matches_item(stack: &SlotStack, id: &Value, name: &str, limit: u8, model: bool) -> bool {
    let has = |key, text: &str| stack.component(key).is_some_and(|s| s.contains(text));
    stack.count == 1
        && stack.material == "minecraft:paper"
        && id.as_str().is_some_and(|s| has("minecraft:custom_data", s))
        && has("minecraft:custom_name", name)
        && has("minecraft:max_stack_size", &limit.to_string())
        && if model {
            has("minecraft:item_model", "port:pass")
        } else {
            stack.component("minecraft:item_model").is_none()
        }
}

impl Viewer {
    async fn join(world: &Ready, name: &str, slow: bool, baseline: &str) -> Result<Self> {
        let mut options = collector(name);
        options.connect_timeout = WAIT;
        if slow {
            // Hold the first live edit at Downloaded until the other viewer
            // actually sees the new item. Subsequent offers load normally.
            options.pack_responses[1] = vec![Status::Accepted, Status::Downloaded];
        }
        let mut bot = Bot::connect(world.public, options).await?;
        let event = bot
            .wait_for(|e| matches!(e, BotEvent::PackPush { .. }), WAIT)
            .await?;
        ensure!(
            matches!(event, BotEvent::PackPush { in_play: false, pack } if pack.sha1 == baseline)
        );
        Ok(Self {
            wire: bot.events().resubscribe(),
            bot,
            visible: BTreeSet::new(),
            offer: None,
            window: 0,
            hand: None,
        })
    }

    async fn open(
        &mut self,
        staff: &Client,
        server: &Value,
        menu: &Value,
        label: &str,
    ) -> Result<()> {
        let mut input = server.clone();
        input["player"] = json!(self.bot.uuid());
        input["menu"] = menu.clone();
        // A page the client got earlier must not count as this one.
        self.catch_up();
        if let Err(error) = relay(staff, "menu.open", input).await {
            // Report an intervening disconnect or transfer at its source.
            self.check_wire(None, false)?;
            return Err(error).with_context(|| format!("opening the {label} menu"));
        }
        let (window, _, actual) = page(&mut self.bot).await?;
        ensure!(
            actual == label,
            "menu showed {actual:?} instead of {label:?}"
        );
        self.window = window;
        Ok(())
    }

    fn observe(&mut self, event: BotEvent, waiting: bool) -> Result<()> {
        if let Some(stack) = held(&event) {
            self.hand = stack.cloned();
        }
        match event {
            BotEvent::PackPush { pack, in_play } => {
                ensure!(in_play && self.offer.is_none(), "unexpected pack offer");
                self.offer = Some(pack.sha1.clone());
            }
            BotEvent::Interaction(InteractionChange::Spawned(id, _)) => {
                self.visible.insert(id);
            }
            BotEvent::EntitiesRemoved(ids) => {
                self.visible.retain(|id| !ids.contains(id));
            }
            BotEvent::Reconfigured { .. }
            | BotEvent::Disconnect { .. }
            | BotEvent::Transfer { .. } => anyhow::bail!("player moved: {event:?}"),
            // Whoever dies drops the items this test is about.
            BotEvent::Player(PlayerPacket::Death(cause)) => {
                anyhow::bail!("player died: {cause}")
            }
            BotEvent::Player(PlayerPacket::Health { health, .. }) if health <= 0. => {
                anyhow::bail!("player died")
            }
            BotEvent::Window(WindowPacket::Close(id)) if id == self.window => self.window = 0,
            _ if waiting => ensure!(
                !held(&event).flatten().is_some_and(|stack| stack
                    .component("minecraft:item_model")
                    .is_some_and(|s| s.contains("port:pass"))),
                "the model appeared before Loaded"
            ),
            _ => {}
        }
        Ok(())
    }

    /// Check every intervening event. A move, a dropped observation or an
    /// unexpected extra push must fail this test even if the final item is right.
    fn check_wire(&mut self, expected: Option<&str>, waiting: bool) -> Result<()> {
        loop {
            match self.wire.try_recv() {
                Err(TryRecvError::Empty) => break,
                Err(error) => return Err(error.into()),
                Ok(event) => self.observe(event, waiting)?,
            }
        }
        let offered = self.offer.take();
        ensure!(
            offered.as_deref() == expected,
            "expected {expected:?}, offered {offered:?}"
        );
        Ok(())
    }

    /// Keep the original open window and stack until this release takes over.
    /// They can be closed and refreshed in either order. This reads what the
    /// client shows after every event so far, so it does not matter whether
    /// the change arrived before or after the call.
    async fn updated(
        &mut self,
        item: &Value,
        name: &str,
        limit: u8,
        model: bool,
        pending: Option<&str>,
    ) -> Result<()> {
        if let Some(expected) = pending {
            timeout(WAIT, async {
                while self.offer.is_none() {
                    let event = self.wire.recv().await?;
                    self.observe(event, true)?;
                }
                anyhow::Ok(())
            })
            .await
            .context("waiting for the live offer")??;
            self.check_wire(Some(expected), true)?;
            let pack = self
                .bot
                .wait_for(|event| matches!(event, BotEvent::PackPush { .. }), WAIT)
                .await?;
            let BotEvent::PackPush {
                pack,
                in_play: true,
            } = pack
            else {
                anyhow::bail!("no live offer");
            };
            ensure!(pack.sha1 == expected, "an older offer was still unread");
            self.bot.respond_pack(pack.uuid, Status::Loaded).await?;
        }
        let done = timeout(WAIT, async {
            while self.window != 0
                || !self.wire.is_empty()
                || !self
                    .hand
                    .as_ref()
                    .is_some_and(|stack| matches_item(stack, item, name, limit, model))
            {
                let event = self.wire.recv().await?;
                self.observe(event, false)?;
            }
            anyhow::Ok(())
        })
        .await;
        match done {
            Ok(result) => {
                result.with_context(|| format!("waiting for {name} with limit {limit}"))?;
            }
            Err(_) => anyhow::bail!(
                "no {name} with limit {limit} after {WAIT:?}: window {}, first slot {:?}",
                self.window,
                self.hand
            ),
        }
        // The bot's own receiver still holds what was read here. The next
        // menu must not be mistaken for one of those pages.
        self.catch_up();
        Ok(())
    }

    /// Let the bot's own receiver start at the present. The separate observer
    /// keeps its place and still checks every event.
    fn catch_up(&mut self) {
        let since = self.bot.events().resubscribe();
        *self.bot.events() = since;
    }
}

/// Keep the same interaction ID across seat edits. The vehicle itself exists
/// only while someone sits, so measure each new anchor on the wire.
struct Stool {
    cell: [i32; 3],
    shown: i32,
}

impl Stool {
    async fn place(
        staff: &Client,
        deployment: &Value,
        item: &Value,
        builder: &mut Viewer,
        guest: &mut Viewer,
    ) -> Result<Self> {
        let mut give = deployment.clone();
        give["player"] = json!(builder.bot.uuid());
        give["id"] = item.clone();
        give["count"] = json!(1);
        relay(staff, "item.deliver", give).await?;
        builder.updated(item, "Stool", 16, false, None).await?;
        let [x, y, z] = builder.bot.position().map(|n| n.floor() as i32);
        let floor = [x + 2, y - 1, z];
        aim(&mut builder.bot, floor).await?;
        builder.bot.use_item_on(floor, 1).await?;
        let shown = piece(&mut builder.bot).await.context("placing the stool")?;
        ensure!(piece(&mut guest.bot).await? == shown);
        Ok(Self {
            cell: [x + 2, y, z],
            shown,
        })
    }

    // The hitbox can appear while the server is still saving the payment.
    // The server refuses clicks until the placement is committed.
    async fn wait_ready(&self, staff: &Client, server: &Value) -> Result<()> {
        let mut poll = tokio::time::interval(Duration::from_millis(500));
        timeout(WAIT, async {
            loop {
                poll.tick().await;
                let page = match staff.read::<Value>("furniture.list", server).await {
                    Ok(page) => page.output,
                    // The first report may not have reached the node yet.
                    Err(error) if error.code == ErrorCode::NotFound => continue,
                    Err(error) => return Err(error.into()),
                };
                let stool = &page["pieces"][0];
                if stool["state"] == "ready" && stool["cell"] == json!(self.cell) {
                    return anyhow::Ok(());
                }
            }
        })
        .await
        .context("waiting for the stool placement to finish")?
    }

    async fn check(&self, viewer: &mut Viewer, expected: f64, offer: Option<&str>) -> Result<()> {
        // A plain item can refresh before its owner's new pack has loaded.
        // Only click when the client can see the stool again.
        timeout(WAIT, async {
            while !viewer.wire.is_empty()
                || !viewer.visible.contains(&self.shown)
                || (offer.is_some() && viewer.offer.is_none())
            {
                let event = viewer.wire.recv().await?;
                viewer.observe(event, false)?;
            }
            anyhow::Ok(())
        })
        .await
        .context("waiting for the original stool")??;
        viewer.check_wire(offer, false)?;
        // Ignore an earlier withdrawal of the display while the pack loaded.
        viewer.catch_up();
        let bot = &mut viewer.bot;
        let height = sit_and_stand(bot, self.cell, self.shown, None).await?;
        ensure!(
            (height - expected).abs() < 0.001,
            "seat was at {height} instead of {expected}"
        );
        bot.input(0).await?;
        Ok(())
    }
}

/// One mob per viewer so each sees the changed drop in their own inventory.
struct Wolf {
    at: [f64; 3],
    hitbox: i32,
}

impl Wolf {
    async fn spawn(
        staff: &Client,
        deployment: &Value,
        kind: &Value,
        offset: f64,
        hunter: &mut Bot,
        other: &mut Bot,
    ) -> Result<Self> {
        let [x, y, z] = hunter.position();
        let at = [x, y, z + offset];
        let mut input = deployment.clone();
        input["mob"] = kind.clone();
        input["position"] = json!(at);
        input["yaw"] = json!(180);
        relay(staff, "mob.spawn", input).await?;
        let hitbox = piece(hunter).await.context("the mob's hitbox")?;
        ensure!(piece(other).await? == hitbox);
        Ok(Self { at, hitbox })
    }

    async fn collect(self, bot: &mut Bot, other: &mut Bot, fang: &Value) -> Result<()> {
        // The bots share a spawn. Drops bounce in a random direction, so the
        // bystander must leave pickup range before the hunter strikes.
        let [ox, oy, oz] = other.position();
        other.move_to(ox - 4., oy, oz).await?;
        let start = bot.position();
        aim(bot, self.at.map(|p| p.floor() as i32)).await?;
        let mut seen = bot.events().resubscribe();
        bot.attack(self.hitbox).await?;
        timeout(WAIT, async {
            let (mut gone, mut dropped) = (false, false);
            while !gone || !dropped {
                match seen.recv().await? {
                    BotEvent::EntitiesRemoved(ids) => gone |= ids.contains(&self.hitbox),
                    BotEvent::OtherSpawned { kind: "item", .. } => dropped = true,
                    BotEvent::Disconnect { reason } => anyhow::bail!("lost the hunter: {reason}"),
                    _ => {}
                }
            }
            anyhow::Ok(())
        })
        .await
        .context("killing the mob that was spawned before the edit")??;
        let [x, y, z] = self.at;
        bot.move_to(x, y, z).await?;
        // Cover the edges as well as the center of the drop area.
        for (dx, dz) in [(-0.75, -0.75), (0.75, -0.75), (0.75, 0.75), (-0.75, 0.75)] {
            bot.move_to(x + dx, y, z + dz).await?;
        }
        let id = fang.as_str().context("missing fang ID")?;
        let two = |stack: &SlotStack| {
            stack.material == "minecraft:bone"
                && stack.count == 2
                && stack
                    .component("minecraft:custom_data")
                    .is_some_and(|data| data.contains(id))
        };
        bot.wait_for(
            |event| match event {
                BotEvent::Item(
                    ItemPacket::Slot {
                        window: 0,
                        stack: Some(stack),
                        ..
                    }
                    | ItemPacket::Inventory {
                        stack: Some(stack), ..
                    },
                ) => two(stack),
                BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                    slots.iter().flatten().any(two)
                }
                _ => false,
            },
            WAIT,
        )
        .await
        .context("picking up two fangs instead of one")?;
        bot.move_to(start[0], start[1], start[2]).await?;
        other.move_to(ox, oy, oz).await?;
        Ok(())
    }
}

async fn check_live(world: &Ready, staff: &Client, initial: &Value, release: &str) -> Result<()> {
    let row = world.serving_release(staff, release).await?;
    for field in ["id", "generation", "restarts"] {
        ensure!(row[field] == initial[field], "lifetime changed: {row}");
    }
    ensure!(row["runtime"]["connections"] == 2, "{row}");
    let group = staff
        .read::<Value>("group.get", &world.group())
        .await?
        .output;
    ensure!(group["rollout"]["strategy"] == "live", "{group}");
    consumer(staff, &row, release).await?;
    // This also checks the runtime's new private manifest against the public build.
    let input = engine(world, &row, release);
    staff.read::<Vec<Value>>("item.engine.list", &input).await?;
    Ok(())
}

async fn consumer(staff: &Client, row: &Value, release: &str) -> Result<Value> {
    let input = json!({"environment": "dev"});
    let consumers = staff
        .read::<Value>("kraken.consumer.list", &input)
        .await?
        .output;
    consumers["items"]
        .as_array()
        .context("missing consumers")?
        .iter()
        .find(|entry| entry["consumer"] == row["id"] && entry["active_release"] == release)
        .cloned()
        .with_context(|| format!("release missing from consumer status: {consumers}"))
}

fn drops(fang: &Value, count: u8) -> Value {
    json!([{"item": fang, "min": count, "max": count, "chance": 1}])
}

async fn publish(staff: &Client, model: &Value) -> Result<(String, Vec<Value>)> {
    let wolf = wolf_model(staff).await?;
    let item = |_: &[Value]| {
        json!({"material": "minecraft:paper", "display_name": [{"text": "Ticket"}],
         "components": {"max_stack_size": 16}})
    };
    let text = |s: &str| json!({"translations": {}, "packaged": s});
    let menu = |ids: &[Value]| {
        json!({"locales": {"network_default": "en", "required": []},
        "pages": [{"title": text("Board"), "rows": 1, "slots": [
            {"index": 0, "item": ids[0], "label": text("Harbor")}]}]})
    };
    let stool_item = |_: &[Value]| {
        json!({"material": "minecraft:paper", "display_name": [{"text": "Stool"}],
         "components": {"max_stack_size": 16}})
    };
    let stool = |ids: &[Value]| {
        json!({"item": ids[2], "shape": {
        "model": model, "rotation": "cardinal",
        "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [0.5, 1, 0.5]}],
        "seats": [{"position": [0, 0.5, 0], "yaw": 0}]}})
    };
    let rig = |_: &[Value]| json!({"model": {"path": wolf["path"], "hash": wolf["hash"]}});
    let fang =
        |_: &[Value]| json!({"display_name": [{"text": "Fang"}], "material": "minecraft:bone"});
    let mob = |ids: &[Value]| {
        json!({
            "model": ids[4], "drops": drops(&ids[5], 1),
            "stats": {"max_health": 1, "movement_speed": 0, "attack_damage": 0},
            "hitboxes": [{"min": [-0.5, 0, -0.5], "max": [0.5, 2, 0.5], "damage": 8}],
        })
    };
    publish_entries(
        staff,
        &[
            ("port:pass", "atoll.item", &item),
            ("port:board", "atoll.menu", &menu),
            ("port:stool_item", "atoll.item", &stool_item),
            ("port:stool", "atoll.furniture", &stool),
            ("port:rig", "atoll.rig", &rig),
            ("port:fang", "atoll.item", &fang),
            ("port:wolf", "atoll.mob", &mob),
        ],
    )
    .await
}

#[tokio::test]
async fn survival_refreshes_both_players_in_place_until_a_block_needs_a_restart() -> Result<()> {
    let data = tempfile::tempdir()?;
    let password = bootstrap(data.path(), true).await?;
    let range = free_ports(23_300..23_400)?;
    let (network, lobby) =
        Network::start_with_args(data.path(), true, &["--game-ports", &range]).await?;
    let owner = lobby.studio(&password).await?;
    let staff = owner.clone().with_scope(Scope::Network(lobby.network_id));
    for schemas in ["install_packs", "install_interactions"] {
        change(&staff, &format!("kraken.schema.{schemas}"), json!({})).await?;
    }
    let model = register(
        &staff,
        "port:models/stone.json",
        "model",
        br#"{"parent":"minecraft:block/stone"}"#.to_vec(),
    )
    .await?;
    let model = json!({"path": model["path"], "hash": model["hash"]});
    let (first, ids) = publish(&staff, &model).await?;
    let [item, menu, stool_item, kind, _, fang, mob] = ids.as_slice() else {
        anyhow::bail!("incomplete first release");
    };
    lobby.serving_release(&staff, &first).await?;
    // Keep an unchanged lobby as the fallback during the final writer restart.
    lobby.follow(&staff, None).await?;
    let baseline = pack_hash(&staff, &first).await?;
    let world = writable_server(&staff, lobby, &first, "survival").await?;
    let mut follow = world.group();
    follow["follow"] = json!("dev");
    follow["accept_replacement"] = json!(true);
    replanned(&staff, "group.content.set", follow).await?;
    route_joins(&staff, &world, data.path()).await?;
    // The ground is low enough for slimes, which come by day and can kill a
    // player who stands still. Keep them away before anybody joins.
    let ready = world
        .until(&staff, "the survival server", |row, _| {
            row["phase"] == "ready"
        })
        .await?;
    let mut logs = world.group();
    logs["instance_id"] = ready["id"].clone();
    logs["generation"] = ready["generation"].clone();
    let mut rule = logs.clone();
    rule["command"] = json!("gamerule spawn_monsters false");
    replanned(&owner, "instance.console.send", rule).await?;
    // The receipt only confirms queuing. Pumpkin prints this after changing the rule.
    logs["filter"] = json!({"contains": "Game rule spawn_monsters is now set to false"});
    timeout(WAIT, async {
        while owner
            .read::<LogPage>("instance.logs", &logs)
            .await?
            .output
            .lines
            .is_empty()
        {
            sleep(Duration::from_millis(250)).await;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for survival to disable monster spawning")??;
    let mut fast = Viewer::join(&world, "Builder", false, &baseline).await?;
    let mut slow = Viewer::join(&world, "Guest", true, &baseline).await?;
    let initial = world
        .until(&staff, "both players on survival", |row, _| {
            row["phase"] == "allocated" && row["runtime"]["connections"] == 2
        })
        .await?;
    ensure!(capable(&initial, "distro.survival"), "{initial}");
    let mut server = world.group();
    server["instance_id"] = initial["id"].clone();
    server["generation"] = initial["generation"].clone();
    // The operator may build at spawn. Place and spawn only before the edit.
    let mut op = server.clone();
    op["command"] = json!("op Builder");
    replanned(&owner, "instance.console.send", op).await?;
    let deployment = engine(&world, &initial, &first);
    let stool = Stool::place(&staff, &deployment, stool_item, &mut fast, &mut slow).await?;
    stool.wait_ready(&staff, &server).await?;
    stool.check(&mut fast, 0.5, None).await?;
    let north = Wolf::spawn(&staff, &deployment, mob, -2., &mut fast.bot, &mut slow.bot).await?;
    let south = Wolf::spawn(&staff, &deployment, mob, 2., &mut slow.bot, &mut fast.bot).await?;
    for viewer in [&mut fast, &mut slow] {
        let mut give = engine(&world, &initial, &first);
        give["player"] = json!(viewer.bot.uuid());
        give["id"] = item.clone();
        give["count"] = json!(1);
        relay(&staff, "item.deliver", give).await?;
        viewer.updated(item, "Ticket", 16, false, None).await?;
        viewer.open(&staff, &server, menu, "Harbor").await?;
        viewer.check_wire(None, false)?;
    }

    let changed = edit(&staff, &[
        (item, json!([{"path": "/display_name/0/text", "value": "Pass"}, {"path": "/model", "value": model}])),
        (menu, json!([{"path": "/pages/0/slots/0/label/packaged", "value": "Pier"}])),
        (kind, json!([{"path": "/shape/seats/0/position/1", "value": 0.75}])),
        (mob, json!([{"path": "/drops", "value": drops(fang, 2)}])),
    ]).await?;
    fast.updated(item, "Pass", 16, true, None).await?;
    let visuals = pack_hash(&staff, &changed).await?;
    ensure!(visuals != baseline);
    slow.updated(item, "Pass", 16, true, Some(&visuals)).await?;
    check_live(&world, &staff, &initial, &changed).await?;
    stool.check(&mut fast, 0.75, Some(&visuals)).await?;
    stool.check(&mut slow, 0.75, None).await?;
    north
        .collect(&mut fast.bot, &mut slow.bot, fang)
        .await
        .context("first hunter")?;
    south
        .collect(&mut slow.bot, &mut fast.bot, fang)
        .await
        .context("second hunter")?;
    for viewer in [&mut fast, &mut slow] {
        viewer
            .open(&staff, &server, menu, "Pier")
            .await
            .context("after the new pack and drops")?;
    }

    // New registry, identical ZIP. Check the effective limit on the wire and
    // at the operation that has to enforce it.
    let balanced = edit(
        &staff,
        &[(
            item,
            json!([
                {"path": "/components/max_stack_size", "value": 12}
            ]),
        )],
    )
    .await?;
    check_live(&world, &staff, &initial, &balanced).await?;
    ensure!(pack_hash(&staff, &balanced).await? == visuals);
    let mut give = engine(&world, &initial, &balanced);
    give["player"] = json!(fast.bot.uuid());
    give["id"] = item.clone();
    give["count"] = json!(13);
    let rejected = staff
        .plan("item.deliver", &give)
        .await
        .err()
        .context("thirteen were accepted")?;
    ensure!(rejected.code == ErrorCode::InvalidInput, "{rejected:?}");
    for viewer in [&mut fast, &mut slow] {
        viewer.updated(item, "Pass", 12, true, None).await?;
        viewer
            .open(&staff, &server, menu, "Pier")
            .await
            .context("after the balance change")?;
        viewer.check_wire(None, false)?;
    }

    // The edit passes schema validation, but nobody uploaded the model. It
    // ends at the review request, and the servers keep what they run.
    let missing = json!({"path": "port:models/absent.json", "hash": "a".repeat(64)});
    let refused = edit(
        &staff,
        &[(item, json!([{"path": "/model", "value": missing}]))],
    )
    .await
    .err()
    .context("a release without its model was accepted")?;
    let refused = format!("{refused:#}");
    ensure!(refused.contains("port:models/absent.json"), "{refused}");
    check_live(&world, &staff, &initial, &balanced).await?;
    for viewer in [&mut fast, &mut slow] {
        viewer
            .open(&staff, &server, menu, "Pier")
            .await
            .context("after the refused model")?;
        viewer.check_wire(None, false)?;
    }

    let restore = change(
        &staff,
        "kraken.release.restore",
        json!({"release_id": first}),
    )
    .await?;
    let back = release_submission(&staff, &restore["draft_id"], &restore).await?;
    check_live(&world, &staff, &initial, &back).await?;
    ensure!(pack_hash(&staff, &back).await? == baseline);
    for viewer in [&mut fast, &mut slow] {
        viewer.updated(item, "Ticket", 16, false, None).await?;
        stool.check(viewer, 0.5, Some(&baseline)).await?;
        viewer.open(&staff, &server, menu, "Harbor").await?;
        viewer.check_wire(None, false)?;
    }

    let block = json!({"model": model, "carrier": "note_block",
        "collision": "full", "hardness": 2.5, "fallback": "minecraft:stone"});
    let incompatible = publish_entry(&staff, "port:marker", "atoll.block", block).await?;
    let replacement = world.serving_release(&staff, &incompatible).await?;
    ensure!(
        replacement["id"] == initial["id"] && replacement["generation"] != initial["generation"]
    );
    let group = staff
        .read::<Value>("group.get", &world.group())
        .await?
        .output;
    let rollout = &group["rollout"];
    ensure!(
        rollout["strategy"] == "in_place"
            && rollout["reason"]
                .as_str()
                .is_some_and(|text| text.to_lowercase().contains("block")),
        "{group}"
    );
    let visible = consumer(&staff, &replacement, &incompatible).await?;
    ensure!(
        visible["server"]["replacement_reason"] == rollout["reason"],
        "{visible}"
    );
    network.shutdown().await
}
