//! Custom items end to end: delivery to a stock client, stable identity across
//! restarts, the retired fallback and the use, hit, consume and equip hooks.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use atoll_content::{ContentId, ContentSet, ItemRegistry, Key};
use atoll_pumpkin::{
    Distro, Engine, EngineConfig, RunningEngine, WorldKind,
    items::{ItemActionKind, ItemError, ItemEvent, ItemListener, Refusal, SlotStack},
};
use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use atoll_wire::items::{Click, ItemPacket};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(10);

pub(super) fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn item(n: usize, key: &str, data: Value) -> Result<Value> {
    Ok(
        json!({"id": id(n)?, "key": key, "schema_version": 1, "definition": {"kind": "item", "data": data}}),
    )
}

/// Wand, relic, snack and crown share no selector. The first three share a material.
pub(super) fn registry(entries: &[usize], renamed: bool) -> Result<Arc<ItemRegistry>> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/token.json", "hash": hash});
    let mut all = vec![
        item(
            1,
            if renamed { "port:staff" } else { "port:wand" },
            json!({
                "display_name": [{"text": if renamed { "Staff" } else { "Wand" }, "color": "#11AA44"}],
                "lore": [[{"text": "Casts once."}]],
                "model": model, "material": "minecraft:paper",
                "components": {"max_stack_size": 1, "use_cooldown": {"seconds": 2.0}, "rarity": "rare"}
            }),
        )?,
        item(
            2,
            "port:relic",
            json!({
                "display_name": [{"text": "Relic"}], "model": model,
                "material": "minecraft:paper", "permission": "port:item.relic"
            }),
        )?,
        item(
            3,
            "port:snack",
            json!({
                "display_name": [{"text": "Snack"}], "model": model, "material": "minecraft:paper",
                "components": {
                    "food": {"nutrition": 1, "saturation": 0.5, "can_always_eat": true},
                    "consumable": {"consume_seconds": 0.1, "animation": "eat", "consume_particles": false}
                }
            }),
        )?,
        item(
            4,
            "port:crown",
            json!({
                "display_name": [{"text": "Crown"}], "model": model, "material": "minecraft:iron_helmet",
                "permission": "port:item.crown",
                "components": {"use_cooldown": {"seconds": 2.0}}
            }),
        )?,
        item(
            5,
            "port:stone",
            json!({
                "display_name": [{"text": if renamed { "Glyph" } else { "Rune" }}], "model": model,
                "material": "minecraft:stone", "permission": "port:item.stone",
                "components": {"use_cooldown": {"seconds": 2.0}}
            }),
        )?,
        item(
            6,
            "port:blade",
            json!({
                "display_name": [{"text": "Blade"}], "model": model,
                "material": "minecraft:iron_sword",
                "components": {"max_stack_size": 1, "durability": 10}
            }),
        )?,
    ];
    let mut selectors = BTreeMap::new();
    let keys = [
        "port:wand",
        "port:relic",
        "port:snack",
        "port:crown",
        "port:stone",
        "port:blade",
    ];
    let mut kept = Vec::new();
    for (index, entry) in all.drain(..).enumerate() {
        if entries.contains(&(index + 1)) {
            selectors.insert(id(index + 1)?, keys[index].parse::<Key>()?);
            kept.push(entry);
        }
    }
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/token.json": hash},
        "entries": kept,
    }))?;
    Ok(Arc::new(
        ItemRegistry::compile(&set, &selectors).map_err(|error| anyhow!("{error:?}"))?,
    ))
}

struct Recorder(mpsc::UnboundedSender<ItemEvent>);

impl ItemListener for Recorder {
    fn on_item(&self, event: &ItemEvent) {
        let _ = self.0.send(event.clone());
    }
}

async fn next(
    events: &mut mpsc::UnboundedReceiver<ItemEvent>,
    action: ItemActionKind,
) -> Result<ItemEvent> {
    tokio::time::timeout(LIMIT, async {
        loop {
            let event = events.recv().await.context("listener closed")?;
            if event.action == action {
                return Ok(event);
            }
        }
    })
    .await
    .with_context(|| format!("no {action:?} event"))?
}

async fn received(bot: &mut Bot, expected: &SlotStack) -> Result<()> {
    bot.wait_for(
        |event| match event {
            BotEvent::Item(ItemPacket::Slot {
                stack: Some(stack), ..
            }) => stack == expected,
            BotEvent::Item(ItemPacket::Content { slots, .. }) => {
                slots.iter().flatten().any(|stack| stack == expected)
            }
            _ => false,
        },
        LIMIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bots_receive_custom_items_and_hooks_enforce_policy() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut holder = Bot::connect_embedded(engine, BotOptions::named("Holder")).await?;
        let target = Bot::connect_embedded(engine, BotOptions::named("Target")).await?;
        let registry = registry(&[1, 2, 3, 4], false)?;
        engine.install_items(Arc::clone(&registry), "en").await?;
        assert_eq!(engine.item_registry().as_deref(), Some(registry.as_ref()));
        let (sender, mut events) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Recorder(sender)));
        let player = holder.uuid();

        // Delivery: the bot sees the compiled model, name, lore and components.
        let wand = engine.give_item(player, id(1)?, 1).await?;
        assert_eq!(wand.stack, engine.describe_item(id(1)?, 1)?);
        received(&mut holder, &wand.stack).await?;
        assert_eq!(wand.stack.material, "minecraft:paper");
        let model = wand.stack.component("minecraft:item_model").context("model")?;
        ensure!(model.contains("port:wand"), "{model}");
        let identity = wand.stack.component("minecraft:custom_data").context("identity")?;
        ensure!(identity.contains(&id(1)?.to_string()), "{identity}");
        let name = wand.stack.component("minecraft:custom_name").context("name")?;
        ensure!(name.contains("Wand"), "{name}");
        ensure!(wand.stack.component("minecraft:lore").is_some_and(|lore| lore.contains("Casts once.")));
        ensure!(wand.stack.component("minecraft:rarity").is_some_and(|r| r.contains("rare")));
        assert!(wand.stack.component("minecraft:use_cooldown").is_some());

        // Delivery fails cleanly for offline players and retired IDs.
        assert_eq!(
            engine.give_item(Uuid::from_u128(7), id(1)?, 1).await,
            Err(ItemError::Offline)
        );
        assert!(matches!(
            engine.give_item(player, id(9)?, 1).await,
            Err(ItemError::Stack(_))
        ));
        assert!(matches!(
            engine.give_item(player, id(1)?, 2).await,
            Err(ItemError::Stack(_))
        ));

        // Use: the first use starts a cooldown the client shows, the second is refused.
        holder.use_item(0, 1).await?;
        let used = next(&mut events, ItemActionKind::Use).await?;
        assert_eq!((used.item, used.refused, used.player), (id(1)?, None, player));
        assert_eq!(used.key.as_ref().map(Key::as_str), Some("port:wand"));
        holder
            .wait_for(
                |event| matches!(event, BotEvent::Item(ItemPacket::Cooldown { group, ticks }) if group == "port:wand" && *ticks == 40),
                LIMIT,
            )
            .await?;
        holder.use_item(0, 2).await?;
        let blocked = next(&mut events, ItemActionKind::Use).await?;
        assert_eq!(blocked.refused, Some(Refusal::Cooldown));

        // Hit dispatches by logical ID.
        holder.attack(target.entity_id()).await?;
        let hit = next(&mut events, ItemActionKind::Hit).await?;
        assert_eq!((hit.item, hit.refused), (id(1)?, None));

        // Permission: refused until the node is granted on this instance.
        let relic = engine.give_item(player, id(2)?, 1).await?;
        received(&mut holder, &relic.stack).await?;
        holder.select_hotbar(1).await?;
        holder.use_item(0, 3).await?;
        let denied = next(&mut events, ItemActionKind::Use).await?;
        assert_eq!((denied.item, denied.refused), (id(2)?, Some(Refusal::Permission)));
        engine.set_player_permission(player, "port:item.relic", true);
        holder.use_item(0, 4).await?;
        let granted = next(&mut events, ItemActionKind::Use).await?;
        assert_eq!((granted.item, granted.refused), (id(2)?, None));

        // Fill both slots before consuming the snack frees its hotbar slot.
        let snack = engine.give_item(player, id(3)?, 1).await?;
        received(&mut holder, &snack.stack).await?;
        let crown = engine.give_item(player, id(4)?, 1).await?;
        received(&mut holder, &crown.stack).await?;

        // Consume fires when the use duration elapses.
        holder.select_hotbar(2).await?;
        holder.use_item(0, 5).await?;
        let eaten = next(&mut events, ItemActionKind::Consume).await?;
        assert_eq!((eaten.item, eaten.refused), (id(3)?, None));

        // A shift-click cannot bypass the equip permission. The crown must
        // remain available for the first accepted use, even with a cooldown.
        holder.quick_move(39).await?;
        let denied = next(&mut events, ItemActionKind::Equip).await?;
        assert_eq!((denied.item, denied.refused), (id(4)?, Some(Refusal::Permission)));
        assert_eq!(engine.inventory(player)?.get(&3), Some(&crown.stack));
        engine.set_player_permission(player, "port:item.crown", true);
        holder.select_hotbar(3).await?;
        holder.use_item(0, 6).await?;
        let worn = next(&mut events, ItemActionKind::Equip).await?;
        assert_eq!((worn.item, worn.refused), (id(4)?, None));

        target.disconnect().await?;
        holder.disconnect().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_worn_armor_keeps_it_on_the_owner_with_a_full_inventory() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut bot = Bot::connect_embedded(engine, BotOptions::named("Wearer")).await?;
        let player = bot.uuid();
        engine
            .install_items(registry(&[1, 4], false)?, "en")
            .await?;
        engine.set_player_permission(player, "port:item.crown", true);
        let crown = engine.give_item(player, id(4)?, 1).await?.stack;
        received(&mut bot, &crown).await?;
        bot.quick_move(36).await?;
        settle(engine, player, |slots| slots.get(&39) == Some(&crown)).await?;
        for _ in 0..36 {
            engine.give_item(player, id(1)?, 1).await?;
        }
        engine.install_items(registry(&[1], false)?, "en").await?;
        // Pass the equipment report in the switch tick.
        engine.commands().try_enqueue(|_| ())?.wait().await?;
        let slots = engine.inventory(player)?;
        assert_eq!(holdings(engine, &slots, id(1)?)?, 36);
        let worn = slots.get(&39).context("lost worn crown")?;
        assert_eq!(
            worn.components.get("minecraft:attribute_modifiers"),
            Some(&None)
        );
        assert!(
            worn.component("minecraft:custom_data")
                .unwrap_or_default()
                .contains(&id(4)?.to_string())
        );
        assert!(engine.item_entities().is_empty());
        engine
            .install_items(registry(&[1, 4], false)?, "en")
            .await?;
        assert_eq!(engine.inventory(player)?.get(&39), Some(&crown));
        bot.disconnect().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn block_use_checks_the_custom_item_without_placing_the_carrier() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        world: WorldKind::Flat,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
    .await?;
    engine.install_items(registry(&[5], false)?, "en").await?;
    let (sender, mut events) = mpsc::unbounded_channel();
    engine.subscribe_items(Arc::new(Recorder(sender)));
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Carver")).await?;
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), LIMIT)
        .await?;
    let [x, _, z] = bot.position().map(|value| value.floor() as i32);
    let ground = [x + 1, -61, z];
    let above = [x + 1, -60, z];
    ensure!(
        engine
            .loaded_block_state(ground)
            .is_some_and(|state| state != 0)
    );
    assert_eq!(engine.loaded_block_state(above), Some(0));
    let stack = engine.give_item(bot.uuid(), id(5)?, 2).await?.stack;
    received(&mut bot, &stack).await?;
    for (sequence, refused) in [
        (1, Some(Refusal::Permission)),
        (2, None),
        (3, Some(Refusal::Cooldown)),
    ] {
        if sequence == 2 {
            engine.set_player_permission(bot.uuid(), "port:item.stone", true);
        }
        bot.use_item_on(ground, sequence).await?;
        let event = next(&mut events, ItemActionKind::Use).await?;
        assert_eq!((event.item, event.refused), (id(5)?, refused));
        bot.wait_for(
            |e| matches!(e, BotEvent::BlockAck(n) if *n == sequence),
            LIMIT,
        )
        .await?;
        assert_eq!(engine.loaded_block_state(above), Some(0));
        assert_eq!(engine.inventory(bot.uuid())?.get(&0), Some(&stack));
    }
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn creative_input_cannot_mint_or_strip_server_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        view_distance: 3,
        simulation_distance: 2,
        ..Distro::Dev.settings()
    })
    .await?;
    engine.install_items(registry(&[1], false)?, "en").await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Creator")).await?;
    let real = engine.give_item(bot.uuid(), id(1)?, 1).await?.stack;
    received(&mut bot, &real).await?;
    let forged = id(1)?.to_string();
    // A normal creative write is still allowed. Each refused write below
    // returns a complete authoritative window, fencing the previous packet.
    bot.creative_paper(37, None, None).await?;
    for (slot, identity, model) in [
        (38, Some(forged.as_str()), Some("port:wand")),
        (38, Some("bad-id"), None),
        (38, None, Some("port:wand")),
        (36, None, None),
    ] {
        bot.creative_paper(slot, identity, model).await?;
        bot.wait_for(|event| matches!(event,
            BotEvent::Item(ItemPacket::Content { window: 0, slots })
            if slots.get(36).and_then(Option::as_ref) == Some(&real) && slots.get(37).is_some_and(Option::is_some)
        ), LIMIT).await?;
        let inventory = engine.inventory(bot.uuid())?;
        assert_eq!(inventory.get(&0), Some(&real));
        assert_eq!(inventory[&1].material, "minecraft:paper");
        assert!(!inventory.contains_key(&2));
    }
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

async fn start(dir: &std::path::Path) -> Result<RunningEngine> {
    Ok(Engine::start(EngineConfig {
        data_dir: dir.to_owned(),
        bind_address: std::net::Ipv4Addr::LOCALHOST.into(),
        port: 0,
        online_mode: false,
        world: WorldKind::Void,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
    .await?)
}

/// Check the first restored inventory on the wire and checkpoint while connected.
async fn first_slot(engine: RunningEngine) -> Result<SlotStack> {
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Keeper")).await?;
    let mut received = None;
    bot.wait_for(
        |event| {
            received = match event {
                BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                    slots.get(36).cloned().flatten()
                }
                BotEvent::Item(ItemPacket::Slot {
                    window: 0,
                    slot: 36,
                    stack,
                }) => stack.clone(),
                _ => None,
            };
            received.is_some()
        },
        LIMIT,
    )
    .await?;
    let slots = engine.inventory(bot.uuid())?;
    assert_eq!(received.as_ref(), slots.get(&0));
    engine.shutdown().await?;
    slots.get(&0).cloned().context("first slot empty")
}

async fn restart(dir: &std::path::Path, registry: Arc<ItemRegistry>) -> Result<RunningEngine> {
    let engine = start(dir).await?;
    engine.install_items(registry, "en").await?;
    Ok(engine)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn items_keep_identity_across_restarts_and_retire_to_the_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Keeper")).await?;
    let given = engine.give_item(bot.uuid(), id(1)?, 1).await?;
    received(&mut bot, &given.stack).await?;
    // CT-003. The same connection keeps the stack through deletion and
    // rollback. Only the restored definition can grant a use.
    let (sender, mut events) = mpsc::unbounded_channel();
    engine.subscribe_items(Arc::new(Recorder(sender)));
    engine.install_items(registry(&[2], false)?, "en").await?;
    let slots = engine.inventory(bot.uuid())?;
    let retired = slots.get(&0).context("deleted item lost")?;
    let data = retired
        .component("minecraft:custom_data")
        .context("missing identity")?;
    ensure!(data.contains("atoll:inert") && data.contains(&id(1)?.to_string()));
    received(&mut bot, retired).await?;
    bot.use_item(0, 1).await?;
    let used = next(&mut events, ItemActionKind::Use).await?;
    assert_eq!(used.refused, Some(Refusal::Inert));
    engine
        .install_items(registry(&[1, 2], false)?, "en")
        .await?;
    received(&mut bot, &given.stack).await?;
    assert_eq!(engine.inventory(bot.uuid())?.get(&0), Some(&given.stack));
    bot.use_item(0, 2).await?;
    let used = next(&mut events, ItemActionKind::Use).await?;
    assert_eq!((used.item, used.refused), (id(1)?, None));
    engine.shutdown().await?;

    // Same release after a restart: same ID and the identical canonical stack.
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let kept = first_slot(engine).await?;
    assert_eq!(kept, given.stack);

    // Renaming the item changes the tooltip but retains its ID and selector.
    let engine = restart(dir.path(), registry(&[1, 2], true)?).await?;
    let renamed = first_slot(engine).await?;
    for field in ["minecraft:custom_data", "minecraft:item_model"] {
        assert_eq!(renamed.component(field), given.stack.component(field));
    }
    ensure!(
        renamed
            .component("minecraft:custom_name")
            .is_some_and(|name| name.contains("Staff"))
    );

    let engine = restart(dir.path(), registry(&[2], false)?).await?;
    let retired = first_slot(engine).await?;
    assert_eq!(
        (retired.material.as_str(), retired.count),
        ("minecraft:paper", 1)
    );
    let identity = retired
        .component("minecraft:custom_data")
        .context("identity lost")?;
    ensure!(
        identity.contains(&id(1)?.to_string()) && identity.contains("atoll:inert"),
        "{identity}"
    );
    let model = retired.component("minecraft:item_model").context("model")?;
    ensure!(model.contains("minecraft:barrier"), "{model}");

    // Restoring the definition revives the same stack.
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let revived = first_slot(engine).await?;
    if revived != given.stack {
        bail!("revived stack differs: {revived:?}");
    }
    Ok(())
}

type Slots = BTreeMap<usize, SlotStack>;

/// Wait until the server-side inventory satisfies `done`. The server handles
/// one connection's packets in order, so a visible later effect also proves
/// that every earlier packet, including a refused one, has been handled.
pub(super) async fn settle(
    engine: &RunningEngine,
    player: Uuid,
    mut done: impl FnMut(&Slots) -> bool,
) -> Result<Slots> {
    let mut last = Slots::new();
    let settled = tokio::time::timeout(LIMIT, async {
        loop {
            last = engine.inventory(player)?;
            if done(&last) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    match settled {
        Ok(result) => result.map(|()| last),
        Err(_) => {
            let seen: Vec<_> = last
                .iter()
                .map(|(slot, stack)| (*slot, stack.material.clone(), stack.count))
                .collect();
            bail!("inventory never settled, last saw {seen:?}")
        }
    }
}

/// Count the items of `item` in the player's inventory and check that every
/// stack of it is the canonical stack for its count.
fn holdings(engine: &RunningEngine, slots: &Slots, item: ContentId) -> Result<u8> {
    let mut total = 0;
    for stack in slots.values() {
        let identity = stack.component("minecraft:custom_data").unwrap_or_default();
        if identity.contains(&item.to_string()) {
            assert_eq!(stack, &engine.describe_item(item, stack.count)?);
            total += stack.count;
        }
    }
    Ok(total)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inventory_transactions_keep_custom_stacks_server_owned() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut bot = Bot::connect_embedded(engine, BotOptions::named("Sorter")).await?;
        engine
            .install_items(registry(&[1, 2, 5], false)?, "en")
            .await?;
        let player = bot.uuid();
        let wand = engine.give_item(player, id(1)?, 1).await?.stack;
        let relic = engine.give_item(player, id(2)?, 1).await?.stack;
        let runes = engine.give_item(player, id(5)?, 2).await?.stack;
        received(&mut bot, &runes).await?;

        // Recipe auto-fill matches carriers only. The two custom papers must
        // stay in place instead of filling the book recipe's paper slots.
        // The number-key swap after it moves the runes into hotbar slot 4.
        bot.place_recipe("minecraft:book", false).await?;
        bot.click(38, 4, Click::Swap).await?;
        // The poll reads from another thread. The engine fills slot 4 before
        // it clears slot 2, so in between both show the one stack. The swap is
        // over once slot 2 is empty. A real copy left there never settles, and
        // one in any other slot fails the count.
        let slots = settle(engine, player, |slots| {
            slots.get(&4) == Some(&runes) && !slots.contains_key(&2)
        })
        .await?;
        assert_eq!((slots.get(&0), slots.get(&1)), (Some(&wand), Some(&relic)));
        assert_eq!(holdings(engine, &slots, id(5)?)?, 2);

        // A left drag splits the stack evenly. Both halves are canonical.
        let single = engine.describe_item(id(5)?, 1)?;
        bot.click(40, 0, Click::Pickup).await?;
        for (slot, button) in [(-999, 0), (9, 1), (10, 1), (-999, 2)] {
            bot.click(slot, button, Click::QuickCraft).await?;
        }
        let slots = settle(engine, player, |slots| {
            slots.get(&9) == Some(&single) && slots.get(&10) == Some(&single)
        })
        .await?;
        assert_eq!(holdings(engine, &slots, id(5)?)?, 2);

        // A double click collects both halves onto the cursor again.
        bot.click(9, 0, Click::Pickup).await?;
        bot.click(9, 0, Click::PickupAll).await?;
        bot.click(11, 0, Click::Pickup).await?;
        let slots = settle(engine, player, |slots| slots.get(&11) == Some(&runes)).await?;
        assert!(!slots.contains_key(&9) && !slots.contains_key(&10));
        assert_eq!(holdings(engine, &slots, id(5)?)?, 2);

        // A shift-click moves the whole stack back into the hotbar.
        bot.quick_move(11).await?;
        // The poll may see the hotbar filled while slot 11 still shows the
        // stack that is on its way. As above, a copy that stays in slot 11
        // never settles, and one elsewhere fails the count.
        let slots = settle(engine, player, |slots| {
            (0..9).any(|slot| slots.get(&slot) == Some(&runes)) && !slots.contains_key(&11)
        })
        .await?;
        assert_eq!(holdings(engine, &slots, id(5)?)?, 2);
        let hotbar = (0..9i16)
            .find(|slot| slots.get(&(*slot as usize)) == Some(&runes))
            .context("runes left the hotbar")?;

        // A survival clone never copies a server-owned stack. The swap after
        // it proves that the server has handled both clicks.
        bot.click(36, 2, Click::Clone).await?;
        bot.click(20, 0, Click::Pickup).await?;
        bot.click(36 + hotbar, 6, Click::Swap).await?;
        let slots = settle(engine, player, |slots| slots.get(&6) == Some(&runes)).await?;
        assert_eq!(holdings(engine, &slots, id(1)?)?, 1);
        assert_eq!(slots.get(&0), Some(&wand));
        assert!(!slots.contains_key(&20));
        bot.disconnect().await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn creative_clone_and_middle_drag_cannot_copy_custom_stacks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        view_distance: 3,
        simulation_distance: 2,
        ..Distro::Dev.settings()
    })
    .await?;
    engine.install_items(registry(&[5], false)?, "en").await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Copier")).await?;
    let player = bot.uuid();
    let runes = engine.give_item(player, id(5)?, 2).await?.stack;
    received(&mut bot, &runes).await?;

    // Middle click in creative would put a full copy on the cursor.
    bot.click(36, 2, Click::Clone).await?;
    bot.click(20, 0, Click::Pickup).await?;
    bot.click(36, 3, Click::Swap).await?;
    // The poll may see slot 3 filled while slot 0 still shows the stack that is
    // being swapped. A copy that stays in slot 0 never settles, and one in any
    // other slot fails the count.
    let slots = settle(&engine, player, |slots| {
        slots.get(&3) == Some(&runes) && !slots.contains_key(&0)
    })
    .await?;
    assert!(!slots.contains_key(&20));
    assert_eq!(holdings(&engine, &slots, id(5)?)?, 2);

    // A creative middle drag would stamp copies into every dragged slot.
    bot.click(39, 0, Click::Pickup).await?;
    for (slot, button) in [(-999, 8), (21, 9), (22, 9), (-999, 10)] {
        bot.click(slot, button, Click::QuickCraft).await?;
    }
    bot.click(40, 0, Click::Pickup).await?;
    let slots = settle(&engine, player, |slots| slots.get(&4) == Some(&runes)).await?;
    assert!(!slots.contains_key(&21) && !slots.contains_key(&22));
    assert_eq!(holdings(&engine, &slots, id(5)?)?, 2);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durability_wear_is_kept_and_never_repaired_by_a_refresh() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let config = || EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        world: WorldKind::Flat,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    };
    let engine = Engine::start(config()).await?;
    engine.install_items(registry(&[6], false)?, "en").await?;
    let (sender, mut events) = mpsc::unbounded_channel();
    engine.subscribe_items(Arc::new(Recorder(sender)));
    let mut holder = Bot::connect_embedded(&engine, BotOptions::named("Fencer")).await?;
    let target = Bot::connect_embedded(&engine, BotOptions::named("Dummy")).await?;
    let player = holder.uuid();
    let blade = engine.give_item(player, id(6)?, 1).await?.stack;
    received(&mut holder, &blade).await?;
    assert_eq!(blade.material, "minecraft:iron_sword");

    // A landed hit wears the blade on the server. Hits inside the victim's
    // invulnerability window do not, so retry a few times.
    let mut worn = None;
    for _ in 0..20 {
        holder.attack(target.entity_id()).await?;
        let hit = next(&mut events, ItemActionKind::Hit).await?;
        assert_eq!((hit.item, hit.refused), (id(6)?, None));
        let held = engine
            .inventory(player)?
            .get(&0)
            .cloned()
            .filter(|held| held.component("minecraft:damage").is_some());
        if held.is_some() {
            worn = held;
            break;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    let worn = worn.context("no hit landed")?;
    for field in [
        "minecraft:custom_data",
        "minecraft:item_model",
        "minecraft:max_damage",
    ] {
        assert_eq!(worn.component(field), blade.component(field), "{field}");
    }

    // The worn stack keeps its behavior and moves like any other stack.
    holder.attack(target.entity_id()).await?;
    let hit = next(&mut events, ItemActionKind::Hit).await?;
    assert_eq!(hit.refused, None);
    holder.click(36, 5, Click::Swap).await?;
    let slots = settle(&engine, player, |slots| slots.contains_key(&5)).await?;
    let moved = slots.get(&5).cloned().context("swap refused")?;
    assert_eq!(
        moved.component("minecraft:custom_data"),
        blade.component("minecraft:custom_data")
    );
    ensure!(moved.component("minecraft:damage").is_some());

    // Neither a restart nor a release refresh repairs it.
    target.disconnect().await?;
    holder.disconnect().await?;
    engine.shutdown().await?;
    let engine = Engine::start(config()).await?;
    engine.install_items(registry(&[6], true)?, "en").await?;
    let holder = Bot::connect_embedded(&engine, BotOptions::named("Fencer")).await?;
    let slots = settle(&engine, holder.uuid(), |slots| slots.contains_key(&5)).await?;
    assert_eq!(slots.get(&5), Some(&moved));
    holder.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The wand after a release that renamed it and moved it to a new carrier
/// and model selector. Its permanent ID is unchanged.
fn remapped() -> Result<Arc<ItemRegistry>> {
    let hash = "b".repeat(64);
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/staff.json": hash},
        "entries": [item(1, "port:staff", json!({
            "display_name": [{"text": "Staff"}],
            "model": {"path": "port:models/staff.json", "hash": hash},
            "material": "minecraft:stick",
            "components": {"max_stack_size": 1}
        }))?],
    }))?;
    Ok(Arc::new(
        ItemRegistry::compile(&set, &BTreeMap::from([(id(1)?, "port:staff".parse()?)]))
            .map_err(|error| anyhow!("{error:?}"))?,
    ))
}

async fn instance(dir: &std::path::Path, distro: Distro) -> Result<RunningEngine> {
    Ok(Engine::start(EngineConfig {
        data_dir: dir.to_owned(),
        port: 0,
        online_mode: false,
        world: WorldKind::Flat,
        view_distance: 3,
        simulation_distance: 2,
        ..distro.settings()
    })
    .await?)
}

/// Join and wait until the restored inventory holds stacks in slots 0 and 1.
/// The caller shuts the engine down while the bot is still connected, so
/// the shutdown checkpoint saves the player, as in a rolling replacement.
async fn restored(engine: &RunningEngine) -> Result<(Bot, Slots)> {
    let bot = Bot::connect_embedded(engine, BotOptions::named("Traveller")).await?;
    let slots = settle(engine, bot.uuid(), |slots| {
        slots.contains_key(&0) && slots.contains_key(&1)
    })
    .await
    .context("restored inventory")?;
    Ok((bot, slots))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replacement_instance_restores_the_same_item_identity() -> Result<()> {
    let first = tempfile::tempdir()?;
    let engine = instance(first.path(), Distro::Build).await?;
    engine
        .install_items(registry(&[1, 5], false)?, "en")
        .await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Traveller")).await?;
    let wand = engine.give_item(bot.uuid(), id(1)?, 1).await?.stack;
    let runes = engine.give_item(bot.uuid(), id(5)?, 2).await?.stack;
    received(&mut bot, &runes).await?;
    engine.shutdown().await?;
    drop(bot);

    // A replacement in another data directory and distro loads the saved
    // world and player data with the same release: identical stacks.
    let second = tempfile::tempdir()?;
    copy_tree(first.path(), second.path())?;
    let engine = instance(second.path(), Distro::Dev).await?;
    engine
        .install_items(registry(&[1, 5], false)?, "en")
        .await?;
    let (bot, slots) = restored(&engine).await?;
    assert_eq!((slots.get(&0), slots.get(&1)), (Some(&wand), Some(&runes)));
    engine.shutdown().await?;
    drop(bot);

    // A third instance runs a release that renamed the wand and changed its
    // carrier and model selector: same ID and count, new appearance.
    let third = tempfile::tempdir()?;
    copy_tree(second.path(), third.path())?;
    let engine = instance(third.path(), Distro::Build).await?;
    let release = remapped()?;
    engine.install_items(release, "en").await?;
    let (bot, slots) = restored(&engine).await?;
    let moved = slots.get(&0).cloned().context("wand lost")?;
    assert_eq!(moved, engine.describe_item(id(1)?, 1)?);
    assert_eq!(
        moved.component("minecraft:custom_data"),
        wand.component("minecraft:custom_data")
    );
    assert_eq!(
        (moved.material.as_str(), moved.count),
        ("minecraft:stick", 1)
    );
    ensure!(
        moved
            .component("minecraft:item_model")
            .is_some_and(|m| m.contains("port:staff"))
    );
    ensure!(
        moved
            .component("minecraft:custom_name")
            .is_some_and(|n| n.contains("Staff"))
    );
    // The runes are not in this release, so they fall back and keep their ID.
    let kept = slots.get(&1).cloned().context("runes lost")?;
    ensure!(
        kept.component("minecraft:custom_data")
            .is_some_and(|d| d.contains("atoll:inert"))
    );
    assert_eq!((kept.material.as_str(), kept.count), ("minecraft:stone", 2));
    engine.shutdown().await?;
    drop(bot);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_custom_stacks_keep_identity_and_wait_for_a_free_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Survival, so a full inventory really is full.
    let running = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        world: WorldKind::Flat,
        view_distance: 3,
        simulation_distance: 2,
        ..EngineConfig::default()
    })
    .await?;
    let engine = &running;
    {
        engine
            .install_items(registry(&[1, 5], false)?, "en")
            .await?;
        let mut thrower = Bot::connect_embedded(engine, BotOptions::named("Thrower")).await?;
        let mut catcher = Bot::connect_embedded(engine, BotOptions::named("Catcher")).await?;
        let runes = engine.give_item(thrower.uuid(), id(5)?, 2).await?.stack;
        received(&mut thrower, &runes).await?;
        // Fill the catcher completely, then drop the runes.
        let wand = engine.describe_item(id(1)?, 1)?;
        for _ in 0..36 {
            engine.give_item(catcher.uuid(), id(1)?, 1).await?;
        }
        received(&mut catcher, &wand).await?;
        thrower.click(36, 1, Click::Throw).await?;
        settle(engine, thrower.uuid(), |slots| slots.is_empty())
            .await
            .context("throwing the runes")?;
        // Fill the thrower too. With both inventories full, the stack stays
        // on the ground, past its pickup delay, with identity and count.
        for _ in 0..36 {
            engine.give_item(thrower.uuid(), id(1)?, 1).await?;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        let ground = engine.item_entities();
        let [(at, stack)] = ground.as_slice() else {
            bail!("expected only the runes on the ground: {ground:?}");
        };
        assert_eq!(stack, &runes);
        let [x, y, z] = *at;
        engine.install_items(registry(&[1, 5], true)?, "en").await?;
        let renamed = engine.describe_item(id(5)?, 2)?;
        assert_ne!(runes, renamed);
        let wand = engine.describe_item(id(1)?, 1)?;
        for bot in [&thrower, &catcher] {
            let slots = engine.inventory(bot.uuid())?;
            assert_eq!(holdings(engine, &slots, id(5)?)?, 0);
        }
        // Throwing one wand frees a slot. The runes are past their pickup
        // delay and the new wand is not, so the catcher takes the runes.
        catcher.click(20, 1, Click::Throw).await?;
        catcher.move_to(x, y, z).await?;
        let slots = settle(engine, catcher.uuid(), |slots| {
            slots.get(&20) == Some(&renamed)
        })
        .await
        .context("picking up the runes")?;
        assert_eq!(holdings(engine, &slots, id(5)?)?, 2);
        assert_eq!(holdings(engine, &slots, id(1)?)?, 35);
        let ground: Vec<_> = engine.item_entities().into_iter().map(|(_, s)| s).collect();
        assert_eq!(ground, vec![wand]);
        thrower.disconnect().await?;
        catcher.disconnect().await?;
    }
    running.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forged_creative_drops_mint_nothing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().to_owned(),
        port: 0,
        online_mode: false,
        view_distance: 3,
        simulation_distance: 2,
        ..Distro::Dev.settings()
    })
    .await?;
    engine.install_items(registry(&[1], false)?, "en").await?;
    let mut bot = Bot::connect_embedded(&engine, BotOptions::named("Forger")).await?;
    let wand = engine.give_item(bot.uuid(), id(1)?, 1).await?.stack;
    received(&mut bot, &wand).await?;
    let forged = id(1)?.to_string();
    // Slot -1 is a creative drop. A made-up identity, a real identity with a
    // tampered count or model, and a stripped identity with the real model.
    for (count, identity, model) in [
        (1, Some(forged.as_str()), Some("port:wand")),
        (64, Some(forged.as_str()), Some("port:wand")),
        (1, Some(forged.as_str()), Some("minecraft:diamond")),
        (1, Some(forged.as_str()), None),
        (1, None, Some("port:wand")),
    ] {
        bot.creative_stack(-1, count, identity, model).await?;
    }
    // A plain creative drop after them proves the server handled them all.
    bot.creative_stack(-1, 1, None, None).await?;
    tokio::time::timeout(LIMIT, async {
        while engine.item_entities().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("plain creative drop missing")?;
    let dropped: Vec<_> = engine.item_entities().into_iter().map(|(_, s)| s).collect();
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(dropped[0].component("minecraft:custom_data").is_none());
    assert!(dropped[0].component("minecraft:item_model").is_none());
    let slots = engine.inventory(bot.uuid())?;
    assert_eq!(holdings(&engine, &slots, id(1)?)?, 1);
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bot_receives_an_item_without_a_model_as_its_base_material() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut holder = Bot::connect_embedded(engine, BotOptions::named("Plain")).await?;
        // No model and no selector: the item keeps the iron sword's look.
        let set: ContentSet = serde_json::from_value(json!({
            "entries": [item(7, "port:ember", json!({
                "display_name": [{"text": "Ember blade"}],
                "lore": [[{"text": "Warm to the touch"}]],
                "material": "minecraft:iron_sword",
                "components": {"use_cooldown": {"seconds": 1.0}}
            }))?],
        }))?;
        let registry = Arc::new(
            ItemRegistry::compile(&set, &BTreeMap::new()).map_err(|error| anyhow!("{error:?}"))?,
        );
        ensure!(
            registry
                .get(id(7)?)
                .is_some_and(|item| item.item_model.is_none())
        );
        engine.install_items(Arc::clone(&registry), "en").await?;
        let given = engine.give_item(holder.uuid(), id(7)?, 1).await?;
        received(&mut holder, &given.stack).await?;
        assert_eq!(given.stack.material, "minecraft:iron_sword");
        ensure!(
            given.stack.component("minecraft:item_model").is_none(),
            "an item without a model sends no item_model"
        );
        let identity = given
            .stack
            .component("minecraft:custom_data")
            .context("identity")?;
        ensure!(identity.contains(&id(7)?.to_string()), "{identity}");
        let name = given
            .stack
            .component("minecraft:custom_name")
            .context("name")?;
        ensure!(name.contains("Ember blade"), "{name}");
        ensure!(
            given
                .stack
                .component("minecraft:lore")
                .is_some_and(|l| l.contains("Warm"))
        );
        // Its cooldown is its own, never the iron sword's.
        let cooldown = given
            .stack
            .component("minecraft:use_cooldown")
            .context("cooldown")?;
        ensure!(cooldown.contains("atoll:item/cnt_"), "{cooldown}");
        Ok(())
    })
    .await
}
