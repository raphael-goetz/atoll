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
use atoll_wire::items::ItemPacket;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(10);

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn item(n: usize, key: &str, data: Value) -> Result<Value> {
    Ok(
        json!({"id": id(n)?, "key": key, "schema_version": 1, "definition": {"kind": "item", "data": data}}),
    )
}

/// Wand, relic, snack and crown share no selector. The first three share a material.
fn registry(entries: &[usize], renamed: bool) -> Result<Arc<ItemRegistry>> {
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
                "display_name": [{"text": "Rune"}], "model": model,
                "material": "minecraft:stone", "permission": "port:item.stone",
                "components": {"use_cooldown": {"seconds": 2.0}}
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
