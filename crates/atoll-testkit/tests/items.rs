//! Custom items end to end: delivery to a stock client, stable identity across
//! restarts, the retired fallback and the use, hit, consume and equip hooks.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use atoll_content::{ContentId, ContentSet, ItemRegistry, Key};
use atoll_pumpkin::{
    Engine, EngineConfig, RunningEngine, WorldKind,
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
    Ok(json!({"id": id(n)?, "key": key, "schema_version": 1, "definition": {"kind": "item", "data": data}}))
}

/// Wand, relic, snack and crown share no selector. The first three share a material.
fn registry(entries: &[usize], renamed: bool) -> Result<Arc<ItemRegistry>> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/token.json", "hash": hash});
    let mut all = vec![
        item(1, if renamed { "port:staff" } else { "port:wand" }, json!({
            "display_name": [{"text": if renamed { "Staff" } else { "Wand" }, "color": "#11AA44"}],
            "lore": [[{"text": "Casts once."}]],
            "model": model, "material": "minecraft:paper",
            "components": {"use_cooldown": {"seconds": 2.0}, "rarity": "rare"}
        }))?,
        item(2, "port:relic", json!({
            "display_name": [{"text": "Relic"}], "model": model,
            "material": "minecraft:paper", "permission": "port:item.relic"
        }))?,
        item(3, "port:snack", json!({
            "display_name": [{"text": "Snack"}], "model": model, "material": "minecraft:paper",
            "components": {
                "food": {"nutrition": 1, "saturation": 0.5, "can_always_eat": true},
                "consumable": {"consume_seconds": 0.1, "animation": "eat", "consume_particles": false}
            }
        }))?,
        item(4, "port:crown", json!({
            "display_name": [{"text": "Crown"}], "model": model, "material": "minecraft:iron_helmet"
        }))?,
    ];
    let mut selectors = BTreeMap::new();
    let keys = ["port:wand", "port:relic", "port:snack", "port:crown"];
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
    .context("no item event")?
}

async fn received(bot: &mut Bot, expected: &SlotStack) -> Result<()> {
    bot.wait_for(
        |event| match event {
            BotEvent::Item(ItemPacket::Slot { stack: Some(stack), .. }) => stack == expected,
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

        // Consume fires when the use duration elapses.
        let snack = engine.give_item(player, id(3)?, 1).await?;
        received(&mut holder, &snack.stack).await?;
        holder.select_hotbar(2).await?;
        holder.use_item(0, 5).await?;
        let eaten = next(&mut events, ItemActionKind::Consume).await?;
        assert_eq!((eaten.item, eaten.refused), (id(3)?, None));

        // Equip fires when the armor piece is worn.
        let crown = engine.give_item(player, id(4)?, 1).await?;
        received(&mut holder, &crown.stack).await?;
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

/// Join, read the first slot and leave so the player file is written.
async fn first_slot(engine: &RunningEngine) -> Result<SlotStack> {
    let bot = Bot::connect_embedded(engine, BotOptions::named("Keeper")).await?;
    let slots = engine.inventory(bot.uuid())?;
    bot.disconnect().await?;
    slots.get(&0).cloned().context("first slot empty")
}

async fn restart(dir: &std::path::Path, registry: Arc<ItemRegistry>) -> Result<RunningEngine> {
    let engine = start(dir).await?;
    engine.install_items(registry, "en").await?;
    Ok(engine)
}

async fn leave(engine: RunningEngine) -> Result<()> {
    // The disconnect save runs on the server; give it time before stopping.
    for _ in 0..100 {
        if engine.online_players().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn items_keep_identity_across_restarts_and_retire_to_the_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let bot = Bot::connect_embedded(&engine, BotOptions::named("Keeper")).await?;
    let given = engine.give_item(bot.uuid(), id(2)?, 1).await?;
    bot.disconnect().await?;
    leave(engine).await?;

    // Same release after a restart: same ID and the identical canonical stack.
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let kept = first_slot(&engine).await?;
    assert_eq!(kept, given.stack);
    leave(engine).await?;

    // A rename keeps the identity of other items; the retired item falls back.
    let engine = restart(dir.path(), registry(&[1], true)?).await?;
    let retired = first_slot(&engine).await?;
    leave(engine).await?;
    assert_eq!((retired.material.as_str(), retired.count), ("minecraft:paper", 1));
    let identity = retired.component("minecraft:custom_data").context("identity lost")?;
    ensure!(identity.contains(&id(2)?.to_string()) && identity.contains("atoll:inert"), "{identity}");
    let model = retired.component("minecraft:item_model").context("model")?;
    ensure!(model.contains("minecraft:barrier"), "{model}");

    // Restoring the definition revives the same stack.
    let engine = restart(dir.path(), registry(&[1, 2], false)?).await?;
    let revived = first_slot(&engine).await?;
    leave(engine).await?;
    if revived != given.stack {
        bail!("revived stack differs: {revived:?}");
    }
    Ok(())
}
