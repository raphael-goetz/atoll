//! Custom stacks in dispensers, droppers and hoppers, driven through the
//! engine's own world API and redstone, without a client.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use atoll_content::{ContentId, ContentSet, ItemRegistry};
use pumpkin_core::{
    block::entities::{
        BlockEntity, chest::ChestBlockEntity, dispenser::DispenserBlockEntity,
        dropper::DropperBlockEntity, hopper::HopperBlockEntity,
    },
    world::{BlockFlags, World},
};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
use pumpkin_inventory::Inventory;
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::chunk_system::ChunkPos;
use serde_json::json;

use super::same_stack;
use crate::{Distro, Engine, EngineConfig, RunningEngine, WorldKind};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const LIMIT: Duration = Duration::from_secs(20);

fn id() -> ContentId {
    "cnt_00000000000000000000000007"
        .parse()
        .unwrap_or_else(|_| ContentId::generate())
}

/// A custom bolt on the arrow carrier, whose vanilla dispense behavior shoots.
fn registry() -> Result<Arc<ItemRegistry>> {
    let hash = "a".repeat(64);
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/bolt.json": hash},
        "entries": [{"id": id(), "key": "port:bolt", "schema_version": 1, "definition": {
            "kind": "item", "data": {
                "material": "minecraft:arrow", "display_name": [{"text": "Bolt"}],
                "model": {"path": "port:models/bolt.json", "hash": hash}
            }
        }}]
    }))?;
    let registry = ItemRegistry::compile(&set, &BTreeMap::from([(id(), "port:bolt".parse()?)]))
        .map_err(|error| format!("{error:?}"))?;
    Ok(Arc::new(registry))
}

#[test]
fn a_changed_inventory_slot_keeps_both_stacks() {
    use pumpkin_inventory::{
        build_equipment_slots, entity_equipment::EntityEquipment,
        player::player_inventory::PlayerInventory,
    };
    let inventory = PlayerInventory::new(
        Arc::new(std::sync::Mutex::new(EntityEquipment::new())),
        Arc::new(build_equipment_slots()),
    );
    // The destination was empty when selected, then another writer filled it.
    let mut incoming = ItemStack::new(2, &Item::DIRT);
    inventory.set_slot(0, ItemStack::new(1, &Item::STONE));
    assert!(!inventory.insert_stack(0, &mut incoming));
    assert_eq!(incoming.item_count, 2);
    assert_eq!(inventory.get_slot(0).item, &Item::STONE);
    assert_eq!(inventory.get_slot(0).item_count, 1);
    inventory.set_slot(0, ItemStack::new(63, &Item::DIRT));
    assert!(inventory.insert_stack(0, &mut incoming));
    assert_eq!(inventory.get_slot(0).item_count, 64);
    assert_eq!(incoming.item_count, 1);
}

/// Run `work` on the tick thread with the overworld.
pub(crate) async fn on_tick<T: Send + 'static>(
    engine: &RunningEngine,
    work: impl FnOnce(&Arc<World>) -> T + Send + 'static,
) -> Result<T> {
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    Ok(engine
        .commands()
        .try_enqueue(move |_| work(&world))?
        .wait()
        .await?
        .1)
}

/// Place a block with its block entity, as a player placement would.
pub(crate) fn place(world: &Arc<World>, position: BlockPos, block: &'static Block) {
    world.set_block_state(&position, block.default_state.id, BlockFlags::NOTIFY_ALL);
    if world.get_block_entity(&position).is_none() {
        let entity: Arc<dyn BlockEntity> = match block.id {
            id if id == Block::DISPENSER.id => Arc::new(DispenserBlockEntity::new(position)),
            id if id == Block::DROPPER.id => Arc::new(DropperBlockEntity::new(position)),
            id if id == Block::HOPPER.id => Arc::new(HopperBlockEntity::new(position)),
            _ => Arc::new(ChestBlockEntity::new(position)),
        };
        world.add_block_entity(entity);
    }
}

pub(crate) fn inventory(world: &Arc<World>, position: BlockPos) -> Option<Arc<dyn Inventory>> {
    HopperBlockEntity::get_container_at(world, &position)
}

pub(crate) fn stack_at(world: &Arc<World>, position: BlockPos, slot: usize) -> ItemStack {
    inventory(world, position).map_or(ItemStack::EMPTY.clone(), |inv| inv.get_stack(slot))
}

/// Poll the world on tick boundaries until `done` holds. On timeout, report
/// the block state and first slot of every position in `watch`.
pub(crate) async fn until(
    engine: &RunningEngine,
    label: &str,
    watch: &[BlockPos],
    done: impl Fn(&Arc<World>) -> bool + Clone + Send + 'static,
) -> Result {
    let finished = tokio::time::timeout(LIMIT, async {
        loop {
            let check = done.clone();
            if on_tick(engine, move |world| check(world)).await? {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if let Ok(result) = finished {
        return result;
    }
    let watch = watch.to_vec();
    let seen = on_tick(engine, move |world| {
        watch
            .iter()
            .map(|position| {
                let stack = stack_at(world, *position, 0);
                format!(
                    "{:?}: block {} entity {} slot {}x{}",
                    position.0,
                    world.get_block_state(position).id.as_u16(),
                    world.get_block_entity(position).is_some(),
                    stack.item.registry_key,
                    stack.item_count
                )
            })
            .collect::<Vec<_>>()
    })
    .await?;
    Err(format!("{label}: {seen:?}").into())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_ground_stack_merges_without_an_empty_slot() -> Result {
    use pumpkin_core::entity::{Entity, EntityBase, item::ItemEntity};
    use pumpkin_data::entity::EntityType;
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..Default::default()
    })
    .await?;
    engine.install_items(registry()?, "en").await?;
    let current = engine.items.current().ok_or("missing")?.stack(id(), 1)?;
    let old = super::fallback(
        &current,
        super::ItemIdentity {
            id: id(),
            schema_version: 1,
        },
    );
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = Vector3::new(0.5, 80., 0.5);
    let bot = engine
        .server
        .spawn_simulated_player(&world, "Picker", at, GameMode::Survival)
        .await?;
    let p = bot.player();
    for i in 1..36 {
        p.inventory.set_slot(i, ItemStack::new(64, &Item::DIRT));
    }
    p.inventory.set_slot(0, current);
    assert!(!p.inventory.can_hold_any(&old));
    let drop = ItemEntity::new(Entity::new(world, at, &EntityType::ITEM), old);
    drop.set_pickup_delay(0);
    drop.on_player_collision(p);
    assert_eq!(p.inventory.get_slot(0).item_count, 2);
    assert!(
        drop.get_item_stack()
            .lock()
            .map_err(|_| "stack")?
            .is_empty()
    );
    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn containers_move_custom_stacks_and_dispensers_refuse_their_behavior() -> Result {
    let dir = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Distro::Survival.settings()
    };
    let engine = Engine::start(config.clone()).await?;
    engine.install_items(registry()?, "en").await?;
    let installed = engine.items.current().ok_or("no registry")?;
    let bolts = installed.stack(id(), 4)?;
    let single = installed.stack(id(), 1)?;
    keep_loaded(&engine).await?;
    // Block entities such as hoppers tick only in chunks near a player.
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let watcher = engine
        .server
        .spawn_simulated_player(
            &world,
            "Watcher",
            Vector3::new(24.5, 12.0, 24.5),
            GameMode::Creative,
        )
        .await?;

    // Default dispenser and dropper states face north, towards -z.
    let y = 10;
    let custom = BlockPos::new(2, y, 8);
    let vanilla = BlockPos::new(6, y, 8);
    let dropper = BlockPos::new(10, y, 8);
    let feeder = BlockPos::new(13, y, 8);
    let chest = BlockPos::new(13, y, 7);
    let hopper = BlockPos::new(2, y + 1, 2);
    let below = BlockPos::new(2, y, 2);
    let (cb, sb) = (bolts.clone(), single.clone());
    on_tick(&engine, move |world| {
        for (position, block) in [
            (custom, &Block::DISPENSER),
            (vanilla, &Block::DISPENSER),
            (dropper, &Block::DROPPER),
            (feeder, &Block::DROPPER),
            (chest, &Block::CHEST),
            (below, &Block::CHEST),
            (hopper, &Block::HOPPER),
        ] {
            place(world, position, block);
        }
        let set = |position, stack| {
            if let Some(inv) = inventory(world, position) {
                inv.set_stack(0, stack);
            }
        };
        set(custom, cb.clone());
        set(vanilla, ItemStack::new(4, &Item::ARROW));
        set(dropper, sb.clone());
        set(feeder, sb.clone());
        set(hopper, cb);
        // Power every dispenser and dropper from its east side.
        for position in [custom, vanilla, dropper, feeder] {
            world.set_block_state(
                &position.east(),
                Block::REDSTONE_BLOCK.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
    })
    .await?;

    // A hopper moves the custom stack into the chest below, item by item,
    // and every moved item keeps its identity.
    let watch = [custom, vanilla, dropper, feeder, chest, hopper, below];
    // The vanilla arrow is shot, so redstone and block ticks did run.
    until(&engine, "vanilla dispense", &watch, move |world| {
        stack_at(world, vanilla, 0).item_count < 4
    })
    .await?;
    let expected = bolts.clone();
    until(&engine, "hopper into chest", &watch, move |world| {
        same_stack(&stack_at(world, below, 0), &expected)
    })
    .await?;
    // A dropper in front of a chest inserts the stack with its identity.
    let expected = single.clone();
    until(&engine, "dropper into chest", &watch, move |world| {
        same_stack(&stack_at(world, chest, 0), &expected)
    })
    .await?;
    // A dropper with free space ejects an item entity with its identity.
    let canonical = atoll_wire::items::describe(&single).ok_or("describe")?;
    tokio::time::timeout(LIMIT, async {
        while !engine
            .item_entities()
            .iter()
            .any(|(_, stack)| *stack == canonical)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| "dropper did not eject the custom item")?;
    let (kept, ejected, fed) = on_tick(&engine, move |world| {
        (
            stack_at(world, custom, 0),
            stack_at(world, dropper, 0),
            stack_at(world, feeder, 0),
        )
    })
    .await?;
    // The powered dispenser keeps every custom bolt and shoots nothing.
    assert!(same_stack(&kept, &bolts));
    assert!(ejected.is_empty() && fed.is_empty());
    watcher.disconnect().await?;
    drop((watcher, world));
    engine.shutdown().await?;

    // The saved chests restore the same stacks in the next instance.
    let engine = Engine::start(config).await?;
    engine.install_items(registry()?, "en").await?;
    keep_loaded(&engine).await?;
    let (hopped, dropped) = on_tick(&engine, move |world| {
        (stack_at(world, below, 0), stack_at(world, chest, 0))
    })
    .await?;
    assert!(same_stack(&hopped, &bolts) && same_stack(&dropped, &single));
    engine.shutdown().await?;
    Ok(())
}

pub(crate) async fn keep_loaded(engine: &RunningEngine) -> Result {
    {
        let worlds = engine.server.worlds.load();
        let mut tickets = worlds[0]
            .level
            .chunk_loading
            .lock()
            .map_err(|_| "ticket lock")?;
        tickets.add_force_ticket(ChunkPos::new(0, 0));
        tickets.send_change();
    }
    engine.load_chunk(0, 0, true).await?;
    Ok(())
}
