//! Block writes that lose against the world: every failure keeps the carrier,
//! the block data and the revision of the chunk (RT-019). The bot tests in
//! `atoll-testkit` cover the stack of a failed placement.

use std::collections::BTreeSet;

use atoll_content::{AllocationManifest, CarrierPools, ContentSet};
use pumpkin_world::chunk_system::ChunkPos;
use serde_json::json;

use super::*;
use crate::{Engine, EngineConfig, WorldKind};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const ITEM: &str = "cnt_00000000000000000000000001";
const LAMP: &str = "cnt_00000000000000000000000002";

/// The harp part of the Java note block catalog.
fn harp(family: CarrierFamily, slot: u32) -> Option<(&'static str, String)> {
    (family == CarrierFamily::NoteBlock && slot < 50).then(|| {
        (
            "minecraft:note_block",
            format!(
                "instrument=harp,note={},powered={}",
                slot / 2,
                slot % 2 == 1
            ),
        )
    })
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
        ]
    }))?;
    let pools = CarrierPools {
        slots: BTreeMap::from([(CarrierFamily::NoteBlock, BTreeSet::from([3]))]),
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
        states: harp,
        release: None,
        direct_pack: true,
        locale: "en".into(),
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
    let lamp = LogicalBlockState {
        id: LAMP.parse()?,
        schema_version: 1,
        properties: BTreeMap::new(),
    };
    check(&runtime, &world, &lamp);
    engine.shutdown().await?;
    Ok(())
}
