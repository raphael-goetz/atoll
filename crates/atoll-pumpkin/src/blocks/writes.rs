//! Block writes that lose against the world: every failure keeps the carrier,
//! the block data and the revision of the chunk (RT-019). The bot tests in
//! `atoll-testkit` cover the stack of a failed placement.

use std::collections::BTreeSet;

use atoll_content::{AllocationManifest, CarrierPools, ContentSet};
use pumpkin_data::item::Item;
use pumpkin_util::{GameMode, math::vector3::Vector3};
use pumpkin_world::chunk_system::ChunkPos;
use serde_json::json;

use super::*;
use crate::{
    Engine, EngineConfig, WorldKind,
    items::containers::{inventory, keep_loaded, on_tick, place, stack_at, until},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const ITEM: &str = "cnt_00000000000000000000000001";
const LAMP: &str = "cnt_00000000000000000000000002";
const LEDGE: &str = "cnt_00000000000000000000000003";
const THREAD: &str = "cnt_00000000000000000000000004";

/// The part of the Java carrier catalog that [`content`] uses: the harp, one
/// slab and one tripwire, each with its vanilla replacement.
fn catalog(family: CarrierFamily, slot: u32) -> Option<(&'static str, String)> {
    match (family, slot) {
        (CarrierFamily::NoteBlock, 0..50) => Some((
            "minecraft:note_block",
            format!(
                "instrument=harp,note={},powered={}",
                slot / 2,
                slot % 2 == 1
            ),
        )),
        (CarrierFamily::Slab, 0 | 5) => Some((
            ["minecraft:petrified_oak_slab", "minecraft:oak_slab"][usize::from(slot == 5)],
            "type=bottom,waterlogged=false".into(),
        )),
        (CarrierFamily::Tripwire, 0 | 64) => Some((
            "minecraft:tripwire",
            format!(
                "attached=false,disarmed={},east=false,north=false,powered=false,south=false,west=false",
                slot == 64
            ),
        )),
        _ => None,
    }
}

fn content() -> Result<BlockContent> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/lamp.json", "hash": hash});
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/lamp.json": hash},
        "entries": [
            {"id": ITEM, "key": "port:lamp_item", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Lamp"}], "model": model,
                    "material": "minecraft:paper"
                }}},
            {"id": LAMP, "key": "port:lamp", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "note_block", "collision": "full",
                    "hardness": 0.8, "fallback": "minecraft:stone", "item": ITEM,
                    "drops": [{"item": ITEM, "min": 1, "max": 1, "chance": 1.0}]
                }}},
            {"id": LEDGE, "key": "port:ledge", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "slab", "collision": "slab",
                    "hardness": 0.8, "fallback": "minecraft:stone_slab"
                }}},
            {"id": THREAD, "key": "port:thread", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "tripwire", "collision": "none",
                    "hardness": 0.0, "fallback": "minecraft:air"
                }}},
        ]
    }))?;
    let pools = CarrierPools {
        slots: BTreeMap::from([
            (CarrierFamily::NoteBlock, BTreeSet::from([3])),
            (CarrierFamily::Slab, BTreeSet::from([0])),
            (CarrierFamily::Tripwire, BTreeSet::from([64])),
        ]),
    };
    let plan = set
        .plan_carriers(&pools, &AllocationManifest::default())
        .map_err(|errors| format!("{errors:?}"))?;
    let registry =
        BlockRegistry::compile(&set, &pools, &plan).map_err(|error| format!("{error:?}"))?;
    let selectors = BTreeMap::from([(ITEM.parse()?, "port:lamp_item".parse()?)]);
    let items = ItemRegistry::compile(&set, &selectors).map_err(|error| format!("{error:?}"))?;
    Ok(BlockContent {
        registry: Arc::new(registry),
        items: Arc::new(items),
        states: catalog,
        release: None,
        direct_pack: true,
        locale: "en".into(),
    })
}

fn block(id: &str) -> Result<LogicalBlockState> {
    Ok(LogicalBlockState {
        id: id.parse()?,
        schema_version: 1,
        properties: BTreeMap::new(),
    })
}

/// Everything a failed write could have touched in the first chunk.
type Snapshot = (Vec<PlacedBlock>, u64, Vec<BlockStateId>);

fn snapshot(runtime: &BlockRuntime, world: &World, cells: &[BlockPos]) -> Snapshot {
    let revision = runtime
        .chunks()
        .get(&(0, 0))
        .map_or(0, BlockChunk::revision);
    let physical = cells.iter().map(|cell| world.get_block_state_id(cell));
    (runtime.placed(), revision, physical.collect())
}

fn check(runtime: &BlockRuntime, world: &Arc<World>, lamp: &LogicalBlockState) {
    let air = BlockStateId::AIR;
    let stone = Block::STONE.default_state.id;
    let owned = BlockPos::new(4, 10, 4);
    let free = BlockPos::new(6, 10, 4);
    let same = BlockPos::new(8, 10, 4);
    let cells = [owned, free, same];
    assert!(runtime.write(world, owned, Some(lamp.clone()), air).is_ok());
    let carrier = world.get_block_state_id(&owned);
    assert_ne!(carrier, air);
    world.set_block_state(&same, carrier, BlockFlags::NOTIFY_ALL);
    let before = snapshot(runtime, world, &cells);
    assert_eq!(before.0.len(), 1);

    let place = || Some(lamp.clone());
    let failures = [
        // Another write changed the cell after the caller looked at it.
        ("changed cell", free, place(), stone),
        ("changed owned cell", owned, None, air),
        // The physical state is already there, so the engine writes nothing.
        ("same state", same, place(), carrier),
        (
            "above the build height",
            BlockPos::new(4, 320, 4),
            place(),
            air,
        ),
        (
            "below the build height",
            BlockPos::new(4, -65, 4),
            place(),
            air,
        ),
        ("unloaded chunk", BlockPos::new(4096, 10, 4), place(), air),
    ];
    for (name, cell, replacement, expected) in failures {
        assert!(
            matches!(
                runtime.write(world, cell, replacement, expected),
                Err(BlockMutationError::StaleRevision)
            ),
            "{name}"
        );
        assert_eq!(snapshot(runtime, world, &cells), before, "{name}");
        // Nothing is left that a later write of the cell could commit.
        assert!(PLANNED.with(|planned| planned.borrow().is_none()), "{name}");
    }
    assert!(!runtime.chunks().contains_key(&(256, 0)));

    // A competing commit in the same chunk between planning and writing: the
    // guard refuses under the chunk lock although the cell looks as expected.
    let (_, local) = split(&free).unwrap();
    let plan = |revision| {
        PLANNED.with(|planned| {
            *planned.borrow_mut() = Some(Planned {
                position: free,
                expected: air,
                revision,
                edit: BlockEdit {
                    position: local,
                    replacement: Some(lamp.clone()),
                },
            });
        });
    };
    let write = || world.set_block_state_if(&free, carrier, BlockFlags::NOTIFY_ALL, |_| true);
    plan(before.1 + 1);
    assert!(write().is_none());
    assert_eq!(snapshot(runtime, world, &cells), before);

    // With the current revision the same write commits both halves.
    plan(before.1);
    assert!(write().is_some());
    let after = snapshot(runtime, world, &cells);
    assert_eq!(after.0.len(), 2);
    assert_ne!(after.1, before.1);
    assert_eq!(after.2, [carrier, carrier, carrier]);

    // Removing takes the data and the carrier together as well.
    assert!(runtime.write(world, free, None, carrier).is_ok());
    let after = snapshot(runtime, world, &cells);
    assert_eq!((after.0, after.2), (before.0, before.2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_write_keeps_the_carrier_the_data_and_the_revision() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..EngineConfig::default()
    })
    .await?;
    engine.install_blocks(content()?)?;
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
    let runtime = Arc::clone(engine.blocks.0.get().ok_or("no blocks")?);
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let lamp = block(LAMP)?;
    check(&runtime, &world, &lamp);
    runtime.save()?;
    let saved = std::fs::read(&runtime.path)?;
    // The second edit fails. The first stays and the third never runs.
    let at = [11, 10, 4];
    let place = (at, Some(lamp));
    let result = engine
        .set_custom_blocks(vec![place.clone(), place, (at, None)])
        .await;
    assert!(matches!(
        result,
        Err(BlockEditError::Rejected(BlockMutationError::NoChange))
    ));
    assert!(engine.placed_blocks().iter().any(|b| b.position == at));
    // A failed terrain save must not publish the later placement on restart.
    world
        .level
        .record_write_error("terrain write failed".into());
    assert!(matches!(
        engine.shutdown().await,
        Err(EngineError::Shutdown(_))
    ));
    assert_eq!(std::fs::read(&runtime.path)?, saved);
    Ok(())
}

/// The engine empties the bucket although the guard keeps the liquid out of
/// the custom block in front of the dispenser.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_dispenser_does_not_empty_a_bucket_into_a_custom_block() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..EngineConfig::default()
    })
    .await?;
    engine.install_blocks(content()?)?;
    keep_loaded(&engine).await?;
    // Scheduled block ticks run only in chunks near a player.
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

    // Default dispensers face north. What each one holds at the end:
    let cases = [
        (2, Some(LEDGE), &Item::WATER_BUCKET, &Item::WATER_BUCKET),
        (4, Some(LEDGE), &Item::COD_BUCKET, &Item::COD_BUCKET),
        (6, Some(THREAD), &Item::WATER_BUCKET, &Item::WATER_BUCKET),
        (8, Some(THREAD), &Item::LAVA_BUCKET, &Item::LAVA_BUCKET),
        // No slab takes lava, so the engine drops the full bucket.
        (10, Some(LEDGE), &Item::LAVA_BUCKET, &Item::AIR),
        // Powered last: once it is empty, the others have had their turn.
        (13, None, &Item::WATER_BUCKET, &Item::BUCKET),
    ];
    let at = |x| BlockPos::new(x, 10, 8);
    let runtime = Arc::clone(engine.blocks.0.get().ok_or("no blocks")?);
    let mut custom = Vec::new();
    for (x, id, _, _) in cases {
        if let Some(id) = id {
            custom.push((at(x).north(), block(id)?));
        }
    }
    let cells: Vec<_> = custom.iter().map(|(cell, _)| *cell).collect();
    let (blocks, watched) = (Arc::clone(&runtime), cells.clone());
    let before = on_tick(&engine, move |world| {
        for (cell, state) in custom {
            assert!(
                blocks
                    .write(world, cell, Some(state), BlockStateId::AIR)
                    .is_ok()
            );
        }
        let before = snapshot(&blocks, world, &watched);
        for (x, _, bucket, _) in cases {
            place(world, at(x), &Block::DISPENSER);
            if let Some(slots) = inventory(world, at(x)) {
                slots.set_stack(0, ItemStack::new(1, bucket));
            }
        }
        for (x, ..) in cases {
            world.set_block_state(
                &at(x).up(),
                Block::REDSTONE_BLOCK.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }
        before
    })
    .await?;
    assert_eq!(before.0.len(), cells.len());

    let all = cases.map(|(x, ..)| at(x));
    until(&engine, "water in front of the last", &all, move |world| {
        stack_at(world, at(13), 0).item.id == Item::BUCKET.id
    })
    .await?;
    let (held, after) = on_tick(&engine, move |world| {
        let held = cases.map(|(x, ..)| {
            let stack = stack_at(world, at(x), 0);
            // A spent stack keeps its item with a count of zero.
            if stack.is_empty() {
                Item::AIR.registry_key
            } else {
                stack.item.registry_key
            }
        });
        (held, snapshot(&runtime, world, &cells))
    })
    .await?;
    assert_eq!(held, cases.map(|(.., expected)| expected.registry_key));
    assert_eq!(after, before);
    watcher.disconnect().await?;
    drop((watcher, world));
    engine.shutdown().await?;
    Ok(())
}
