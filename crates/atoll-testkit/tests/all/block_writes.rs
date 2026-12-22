//! Block writes that the engine refuses or fails (RT-019): the carrier, the
//! block data and the stack that would have been spent stay unchanged.
//!
//! In the engine a conditional write fails outside the build height, in an
//! unloaded chunk, in immutable terrain, when the cell changed in between and
//! when it already holds the requested state. The host's own checks run
//! before the write and do not cover the build height or the last case, so
//! those two reach the engine here.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use atoll_content::{
    AllocationManifest, BlockRegistry, ContentId, ContentSet, ItemRegistry, Key, LogicalBlockState,
};
use atoll_pack::compiler::{Target, carrier_state};
use atoll_pumpkin::{BlockContent, BlockEditError, Engine, EngineConfig, RunningEngine, WorldKind};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use serde_json::json;

const LIMIT: Duration = Duration::from_secs(20);
const ITEM: usize = 1;
const LAMP: usize = 2;
const CLICK: usize = 3;
/// Protocol state of `minecraft:stone`.
const STONE: u16 = 1;
/// Highest Y of the overworld's build height.
const TOP: i32 = 319;

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

/// A lamp on a note block carrier, the item that places it and its sound.
fn content(permission: Option<&str>) -> Result<BlockContent> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/lamp.json", "hash": hash});
    let mut item = json!({
        "display_name": [{"text": "Lamp"}], "model": model, "material": "minecraft:paper",
        "components": {"max_stack_size": 64}
    });
    if let Some(node) = permission {
        item["permission"] = json!(node);
    }
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/lamp.json": hash, "port:sounds/click.ogg": hash},
        "entries": [
            {"id": id(ITEM)?, "key": "port:lamp_item", "schema_version": 1,
                "definition": {"kind": "item", "data": item}},
            {"id": id(CLICK)?, "key": "port:click", "schema_version": 1,
                "definition": {"kind": "sound", "data": {"variants": [
                    {"source": {"kind": "file",
                        "asset": {"path": "port:sounds/click.ogg", "hash": hash}}}
                ]}}},
            {"id": id(LAMP)?, "key": "port:lamp", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "note_block", "collision": "full",
                    "hardness": 0.8, "fallback": "minecraft:stone", "item": id(ITEM)?,
                    "drops": [{"item": id(ITEM)?, "min": 1, "max": 1, "chance": 1.0}],
                    "sounds": {"place": id(CLICK)?, "break_sound": id(CLICK)?}
                }}},
        ]
    }))?;
    let pools = Target::Java26_4_1.carrier_pools();
    let plan = set
        .plan_carriers(&pools, &AllocationManifest::default())
        .map_err(|errors| anyhow!("{errors:?}"))?;
    let registry =
        BlockRegistry::compile(&set, &pools, &plan).map_err(|error| anyhow!("{error:?}"))?;
    let selectors = BTreeMap::from([(id(ITEM)?, "port:lamp_item".parse::<Key>()?)]);
    let items = ItemRegistry::compile(&set, &selectors).map_err(|error| anyhow!("{error:?}"))?;
    Ok(BlockContent {
        registry: Arc::new(registry),
        items: Arc::new(items),
        states: carrier_state,
        release: None,
        direct_pack: true,
        locale: "en".into(),
    })
}

fn lamp() -> Result<LogicalBlockState> {
    Ok(LogicalBlockState {
        id: id(LAMP)?,
        schema_version: 1,
        properties: BTreeMap::new(),
    })
}

async fn start(dir: &std::path::Path, content: BlockContent) -> Result<RunningEngine> {
    let engine = Engine::start(EngineConfig {
        data_dir: dir.to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..EngineConfig::default()
    })
    .await?;
    engine.install_blocks(content)?;
    Ok(engine)
}

async fn join(engine: &RunningEngine, name: &str) -> Result<Bot> {
    let options = BotOptions {
        observe_chunks: true,
        ..BotOptions::named(name)
    };
    let mut bot = Bot::connect_embedded(engine, options).await?;
    // Whole batches that cover the spawn chunk and its neighbours.
    let mut chunks = 0;
    bot.wait_for(
        |event| {
            chunks += usize::from(matches!(event, BotEvent::Chunk { .. }));
            chunks >= 9 && matches!(event, BotEvent::ChunkBatchFinished)
        },
        LIMIT,
    )
    .await?;
    Ok(bot)
}

/// Collect every event until the server has acknowledged `sequence`. The
/// acknowledgement follows the block updates of the tick that handled it.
async fn answered(bot: &mut Bot, sequence: i32) -> Result<Vec<BotEvent>> {
    let mut seen = Vec::new();
    bot.wait_for(
        |event| {
            seen.push(event.clone());
            matches!(event, BotEvent::BlockAck(n) if *n == sequence)
        },
        LIMIT,
    )
    .await
    .with_context(|| format!("action {sequence} was not acknowledged"))?;
    Ok(seen)
}

/// The states sent for one block, in order, and whether the lamp was heard.
fn shown(events: &[BotEvent], at: [i32; 3]) -> (Vec<u16>, bool) {
    let mut states = Vec::new();
    let mut heard = false;
    for event in events {
        match event {
            BotEvent::BlocksChanged { states: sent, .. } => states.extend(
                sent.iter()
                    .filter(|(position, _)| *position == at)
                    .map(|(_, state)| *state),
            ),
            BotEvent::Sound { name, .. } => heard |= name == "port:click",
            _ => {}
        }
    }
    (states, heard)
}

async fn set_block(engine: &RunningEngine, [x, y, z]: [i32; 3], block: &str) -> Result<()> {
    engine
        .run_console_command(&format!("setblock {x} {y} {z} {block} strict"))
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_placement_the_engine_fails_spends_and_shows_nothing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), content(None)?).await?;
    let mut builder = join(&engine, "Builder").await?;
    let mut viewer = join(&engine, "Viewer").await?;

    // A stand just below the build height, away from the protected spawn.
    let [x, _, z] = builder.position().map(|v| v.floor() as i32);
    let x = x + 24;
    engine
        .load_chunk(x.div_euclid(16), z.div_euclid(16), true)
        .await?;
    let stand = [x, TOP - 2, z];
    let highest = [x + 1, TOP, z];
    let lower = [x - 1, TOP - 1, z];
    for at in [stand, highest, lower] {
        set_block(&engine, at, "minecraft:stone").await?;
        assert_eq!(engine.loaded_block_state(at), Some(STONE), "{at:?}");
    }
    engine
        .run_console_command(&format!(
            "tp Builder {:.1} {} {:.1}",
            f64::from(x) + 0.5,
            TOP - 1,
            f64::from(z) + 0.5
        ))
        .await?;
    builder
        .wait_for(
            |event| {
                matches!(event, BotEvent::PositionSync { position, .. }
                    if position[1] == f64::from(TOP - 1))
            },
            LIMIT,
        )
        .await?;
    engine.give_block_item(builder.uuid(), id(LAMP)?, 2)?;
    let stack = engine.inventory(builder.uuid())?;
    assert_eq!(stack.get(&0).map(|stack| stack.count), Some(2));

    // Every host check passes for the cell above the highest block: it reads
    // as free air within reach. The engine then writes nothing.
    builder.use_item_on(highest, 1).await?;
    answered(&mut builder, 1).await?;
    assert!(engine.placed_blocks().is_empty());
    assert_eq!(engine.loaded_block_state(highest), Some(STONE));
    assert_eq!(engine.inventory(builder.uuid())?, stack);

    // The viewer saw no lamp and heard nothing. The marker is a click far
    // out of the viewer's reach.
    viewer.use_item_on([x, -60, z], 1).await?;
    let events = answered(&mut viewer, 1).await?;
    let (states, heard) = shown(&events, [x + 1, TOP + 1, z]);
    assert!(states.iter().all(|state| *state == 0), "{states:?}");
    assert!(!heard);

    // The failed write left nothing behind: the same stack places the next
    // lamp one block lower, and only that one is paid for, seen and heard.
    builder.use_item_on(lower, 2).await?;
    answered(&mut builder, 2).await?;
    let target = [x - 1, TOP, z];
    let placed = engine.placed_blocks();
    assert_eq!(placed.len(), 1);
    assert_eq!((placed[0].position, placed[0].active), (target, true));
    let carrier = engine.loaded_block_state(target).context("unloaded")?;
    assert_ne!(carrier, 0);
    let slots = engine.inventory(builder.uuid())?;
    assert_eq!(slots.get(&0).map(|stack| stack.count), Some(1));
    viewer.use_item_on([x, -60, z], 2).await?;
    let events = answered(&mut viewer, 2).await?;
    let (states, heard) = shown(&events, target);
    assert_eq!(states.last(), Some(&carrier));
    assert!(heard);

    builder.disconnect().await?;
    viewer.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_host_edit_the_engine_fails_keeps_the_carrier_and_the_block_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), content(None)?).await?;
    let bot = join(&engine, "Viewer").await?;
    let [x, _, z] = bot.position().map(|v| v.floor() as i32);
    let first = [x + 3, 10, z];
    let second = [x + 5, 10, z];
    engine
        .set_custom_blocks(vec![(first, Some(lamp()?))])
        .await?;
    let placed = engine.placed_blocks();
    let carrier = engine.loaded_block_state(first).context("unloaded")?;
    let unchanged = |cell: [i32; 3], state: Option<u16>| {
        assert_eq!(engine.placed_blocks(), placed);
        assert_eq!(engine.loaded_block_state(first), Some(carrier));
        assert_eq!(engine.loaded_block_state(cell), state);
    };

    // Outside the build height and in a chunk nobody loaded. The adapter
    // cannot read such a cell and stops before the engine write.
    for cell in [[x + 5, TOP + 1, z], [x + 4096, 10, z]] {
        let edit = engine.set_custom_blocks(vec![(cell, Some(lamp()?))]).await;
        ensure!(
            matches!(edit, Err(BlockEditError::Rejected(_))),
            "{cell:?}: {edit:?}"
        );
        unchanged(cell, engine.loaded_block_state(cell));
        ensure!(engine.loaded_block_state(cell) != Some(carrier));
    }

    // The cell already holds the carrier as an ordinary block. The engine has
    // no change to write, so the host must not claim the cell either.
    let state = placed.first().context("no lamp")?.carrier;
    let (name, selector) = carrier_state(state.family, state.slot).context("no such carrier")?;
    set_block(&engine, second, &format!("{name}[{selector}]")).await?;
    assert_eq!(engine.loaded_block_state(second), Some(carrier));
    let edit = engine
        .set_custom_blocks(vec![(second, Some(lamp()?))])
        .await;
    ensure!(matches!(edit, Err(BlockEditError::Rejected(_))), "{edit:?}");
    unchanged(second, Some(carrier));

    // No failed edit is left waiting for the next write of its cell.
    set_block(&engine, second, "minecraft:stone").await?;
    unchanged(second, Some(STONE));

    // The other way round, a vanilla write to an owned cell is refused.
    set_block(&engine, first, "minecraft:stone").await?;
    unchanged(first, Some(carrier));

    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

/// Known gap: the placement hook answers a click before the item hook sees
/// it. It checks the identity of the stack, not its components, permission or
/// cooldown, and sends no item event.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "placing a custom block skips the item permission (atoll-pumpkin/src/blocks/events.rs)"]
async fn placing_a_block_obeys_the_permission_of_its_item() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let content = content(Some("port:item.lamp"))?;
    let items = Arc::clone(&content.items);
    let engine = start(dir.path(), content).await?;
    engine.install_items(items, "en").await?;
    let mut builder = join(&engine, "Builder").await?;
    let [x, y, z] = builder.position();
    builder.move_to(x + 24.0, y, z).await?;
    let [x, y, z] = builder.position().map(|v| v.floor() as i32);
    engine.give_item(builder.uuid(), id(ITEM)?, 1).await?;
    let slots = engine.inventory(builder.uuid())?;
    builder.use_item_on([x + 2, y - 1, z], 1).await?;
    answered(&mut builder, 1).await?;
    assert!(engine.placed_blocks().is_empty());
    assert_eq!(engine.inventory(builder.uuid())?, slots);
    builder.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
