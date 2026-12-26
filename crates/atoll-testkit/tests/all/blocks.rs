//! Custom blocks in a running engine, observed through real Java packets.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    path::Path,
    sync::Arc,
    time::Duration,
};

use atoll_content::{
    AllocationManifest, BlockRegistry, ContentId, ContentSet, ItemRegistry, Key, LogicalBlockState,
};
use atoll_pack::compiler::{Target, carrier_state};
use atoll_pumpkin::{BlockContent, Engine, EngineConfig, PlacedBlock, RunningEngine, WorldKind};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_wire::blocks::ChunkColumn;
use serde_json::json;
use tokio::time::timeout;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WAIT: Duration = Duration::from_secs(20);
const MIN_Y: i32 = -64;
/// Protocol state of `minecraft:stone`, the block's declared fallback.
const STONE: u16 = 1;

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}")
        .parse()
        .unwrap_or_else(|_| unreachable!())
}

const ITEM: usize = 1;
const LAMP: usize = 2;
const CLICK: usize = 3;

/// One item, the note block that it places and drops, and a sound for both.
fn content(lamp: bool) -> ContentSet {
    let hash = "a".repeat(64);
    let model = json!({"path":"port:models/lamp.json","hash":hash});
    let mut entries = vec![
        json!({"id":id(ITEM),"key":"port:lamp_item","schema_version":1,"definition":{"kind":"item","data":{
            "display_name":[{"text":"Lamp"}], "model":model, "material":"minecraft:paper",
            "components":{"max_stack_size":64}
        }}}),
        json!({"id":id(CLICK),"key":"port:click","schema_version":1,"definition":{"kind":"sound","data":{
            "variants":[{"source":{"kind":"file","asset":{"path":"port:sounds/click.ogg","hash":hash}}}]
        }}}),
    ];
    if lamp {
        entries.push(json!({"id":id(LAMP),"key":"port:lamp","schema_version":1,"definition":{"kind":"block","data":{
            "model":model, "carrier":"note_block", "collision":"full", "hardness":0.8,
            "fallback":"minecraft:stone", "item":id(ITEM),
            "drops":[{"item":id(ITEM),"min":1,"max":1,"chance":1.0}],
            "sounds":{"place":id(CLICK),"break_sound":id(CLICK),"interact":id(CLICK)}
        }}}));
    }
    serde_json::from_value(json!({
        "assets":{"port:models/lamp.json":hash, "port:sounds/click.ogg":hash},
        "entries":entries,
    }))
    .unwrap_or_else(|error| panic!("fixture: {error}"))
}

/// The release with the lamp, or a later one that retired it.
pub(crate) fn blocks(lamp: bool, direct_pack: bool) -> Result<BlockContent> {
    let pools = Target::Java26_4_1.carrier_pools();
    let first = content(true).plan_carriers(&pools, &AllocationManifest::default());
    let first = first.map_err(|errors| format!("{errors:?}"))?;
    let set = content(lamp);
    let plan = set
        .plan_carriers(&pools, &first)
        .map_err(|errors| format!("{errors:?}"))?;
    let registry = BlockRegistry::compile(&set, &pools, &plan).map_err(|d| d.message)?;
    let selectors = BTreeMap::from([(id(ITEM), "port:lamp_item".parse::<Key>()?)]);
    let items = ItemRegistry::compile(&set, &selectors).map_err(|d| d.message)?;
    Ok(BlockContent {
        registry: Arc::new(registry),
        items: Arc::new(items),
        states: carrier_state,
        release: None,
        direct_pack,
        locale: "en".into(),
    })
}

fn config(data_dir: &Path) -> EngineConfig {
    EngineConfig {
        data_dir: data_dir.to_owned(),
        port: 0,
        online_mode: false,
        april_fools: false,
        view_distance: 2,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Default::default()
    }
}

async fn start(dir: &Path, lamp: bool, pack: bool) -> Result<RunningEngine> {
    let engine = Engine::start(config(dir)).await?;
    engine.install_blocks(blocks(lamp, pack)?)?;
    Ok(engine)
}

async fn join(engine: &RunningEngine, name: &str) -> Result<(Bot, HashMap<[i32; 2], Vec<u8>>)> {
    let mut bot = Bot::connect(
        engine.local_addr(),
        BotOptions {
            observe_chunks: true,
            ..BotOptions::named(name)
        },
    )
    .await?;
    // Wait for complete batches covering the spawn chunk and its neighbours.
    let mut chunks = HashMap::new();
    timeout(WAIT, async {
        loop {
            match bot.events().recv().await? {
                BotEvent::Chunk { position, packet } => {
                    chunks.insert(position, packet.to_vec());
                }
                BotEvent::ChunkBatchFinished if chunks.len() >= 9 => {
                    return Ok::<_, Box<dyn Error>>(());
                }
                _ => {}
            }
        }
    })
    .await??;
    Ok((bot, chunks))
}

/// The state a client decoded for one block from its initial chunk.
fn sent(chunks: &HashMap<[i32; 2], Vec<u8>>, [x, y, z]: [i32; 3]) -> Result<u16> {
    let packet = chunks
        .get(&[x.div_euclid(16), z.div_euclid(16)])
        .ok_or("chunk not sent")?;
    let column = ChunkColumn::decode(&packet[1..])?;
    let local = |v: i32| v.rem_euclid(16) as usize;
    Ok(column.get(local(x), y, local(z), MIN_Y).ok_or("outside")?)
}

/// The new state of one block and its sound, in either order. The sound is
/// sent at once and block changes at the end of the tick.
async fn change_with_sound(bot: &mut Bot, at: [i32; 3]) -> Result<u16> {
    let center = at.map(|v| f64::from(v) + 0.5);
    let (mut state, mut sound) = (None, false);
    let deadline = tokio::time::Instant::now() + WAIT;
    while state.is_none() || !sound {
        if tokio::time::Instant::now() > deadline {
            return Err(format!("no change and sound at {at:?}: {state:?} {sound}").into());
        }
        match bot
            .wait_for(
                |e| matches!(e, BotEvent::BlocksChanged { .. } | BotEvent::Sound { .. }),
                WAIT,
            )
            .await?
        {
            BotEvent::BlocksChanged { states, .. } => {
                if let Some((_, s)) = states.into_iter().rev().find(|(p, _)| *p == at) {
                    state = Some(s);
                }
            }
            BotEvent::Sound { name, position } => {
                sound |= name == "port:click" && position == center;
            }
            _ => {}
        }
    }
    Ok(state.unwrap_or_default())
}

fn above(bot: &Bot, dx: i32) -> ([i32; 3], [i32; 3]) {
    let [x, y, z] = bot.position().map(|v| v.floor() as i32);
    ([x + dx, y - 1, z], [x + dx, y, z])
}

/// Walk past the default spawn protection radius of 16 blocks. Players who
/// are not operators can neither place nor break blocks inside it.
async fn leave_spawn(bot: &mut Bot) -> Result {
    let [x, y, z] = bot.position();
    bot.move_to(x + 24.0, y, z).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn placed_block_reaches_viewers_with_its_sound_and_survives_restarts() -> Result {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("world");

    // Place two lamps. A second client sees each change and its sound.
    // Survival mining through the testkit never reaches the break event yet,
    // so the break, drop and sound path has no bot check here.
    let engine = start(&dir, true, true).await?;
    let (mut builder, _) = join(&engine, "Builder").await?;
    let (mut viewer, _) = join(&engine, "Viewer").await?;
    leave_spawn(&mut builder).await?;
    let (ground, kept) = above(&builder, 2);
    let (other_ground, second) = above(&builder, -2);
    let mut carrier = 0;
    for (sequence, (click, target)) in [(1, (ground, kept)), (2, (other_ground, second))] {
        engine.give_block_item(builder.uuid(), id(LAMP), 1)?;
        builder.use_item_on(click, sequence).await?;
        let state = change_with_sound(&mut viewer, target).await?;
        assert_eq!(engine.loaded_block_state(target), Some(state));
        assert_ne!(state, 0);
        carrier = state;
    }
    let placed: Vec<PlacedBlock> = engine.placed_blocks();
    assert_eq!(
        placed.iter().map(|p| p.position).collect::<Vec<_>>(),
        [second, kept]
    );
    assert!(placed.iter().all(|p| p.active && p.logical.id == id(LAMP)));
    builder.disconnect().await?;
    viewer.disconnect().await?;
    engine.shutdown().await?;

    // A restart restores the identity. Clients with the pack get the carrier.
    let engine = start(&dir, true, true).await?;
    assert_eq!(engine.placed_blocks(), placed);
    let (viewer, chunks) = join(&engine, "Viewer").await?;
    assert_eq!(sent(&chunks, kept)?, carrier);
    assert_ne!(sent(&chunks, second)?, 0);
    viewer.disconnect().await?;
    engine.shutdown().await?;

    // Without the pack the block shows its declared fallback.
    let engine = start(&dir, true, false).await?;
    let (viewer, chunks) = join(&engine, "Viewer").await?;
    assert_eq!(sent(&chunks, kept)?, STONE);
    assert_eq!(engine.loaded_block_state(kept), Some(carrier));
    viewer.disconnect().await?;
    engine.shutdown().await?;

    // A release that retired the block keeps the cell inert and recoverable.
    let engine = start(&dir, false, true).await?;
    let inert = engine.placed_blocks();
    assert_eq!(inert.len(), 2);
    assert_eq!(inert[0].logical, placed[0].logical);
    assert!(!inert[0].active);
    let (viewer, chunks) = join(&engine, "Viewer").await?;
    // An inert cell takes the genuine vanilla path: its reserved carrier.
    assert_eq!(sent(&chunks, kept)?, carrier);
    assert_eq!(engine.loaded_block_state(kept), Some(carrier));
    assert_eq!(engine.placed_blocks(), inert);
    assert!(engine.dropped_items().is_empty());
    viewer.disconnect().await?;
    engine.shutdown().await?;

    // Restoring the block in a later release reactivates the same cell.
    let engine = start(&dir, true, true).await?;
    assert_eq!(engine.placed_blocks(), placed);
    engine.shutdown().await?;
    Ok(())
}

pub(crate) fn lamp() -> LogicalBlockState {
    LogicalBlockState {
        id: id(LAMP),
        schema_version: 1,
        properties: BTreeMap::new(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn chunk_single_and_section_forms_agree_at_section_boundaries_after_many_edits() -> Result {
    let root = tempfile::tempdir()?;
    let engine = start(root.path(), true, true).await?;
    let (mut viewer, _) = join(&engine, "Viewer").await?;
    let [x, _, z] = viewer.position().map(|v| v.floor() as i32);
    let carrier = |at| engine.loaded_block_state(at);

    // Every cell at the edges of four sections, in columns of two chunks.
    let mut expected = BTreeMap::new();
    let mut seen = HashMap::new();
    let mut forms = [false; 2];
    let mut cells = Vec::new();
    for dx in [3, 17] {
        for y in [-1, 0, 15, 16, MIN_Y, MIN_Y + 15] {
            cells.push([x + dx, y, z]);
        }
    }
    // Each round is one tick. Several cells of one section produce a section
    // update and a lone cell a single block update.
    for round in 0..8 {
        let edits: Vec<_> = cells
            .iter()
            .enumerate()
            .filter(|(i, _)| (i + round) % 3 != 0)
            .map(|(_, at)| *at)
            .collect();
        let mut batch = Vec::new();
        for at in &edits {
            let place = !expected.get(at).copied().unwrap_or(false);
            expected.insert(*at, place);
            batch.push((*at, place.then(lamp)));
        }
        engine.set_custom_blocks(batch).await?;
        for at in &edits {
            let state = loop {
                if let Some(state) = seen.get(at) {
                    break *state;
                }
                let event = viewer
                    .wait_for(|e| matches!(e, BotEvent::BlocksChanged { .. }), WAIT)
                    .await?;
                if let BotEvent::BlocksChanged { section, states } = event {
                    forms[usize::from(section)] = true;
                    seen.extend(states);
                }
            };
            let physical = carrier(*at).ok_or("unloaded")?;
            assert_eq!(state, physical, "delta for {at:?}");
            assert_eq!(physical != 0, expected[at]);
        }
        seen.clear();
    }
    assert_eq!(forms, [true, true], "single and section forms");

    // A fresh viewer's chunks match the committed state cell for cell.
    let (late, chunks) = join(&engine, "Late").await?;
    let placed: Vec<_> = engine.placed_blocks().iter().map(|p| p.position).collect();
    for (at, present) in &expected {
        let state = sent(&chunks, *at)?;
        assert_eq!(Some(state), carrier(*at));
        assert_eq!(state != 0, *present, "chunk for {at:?}");
        assert_eq!(placed.contains(at), *present);
    }
    // Untouched neighbours inside the edited sections stay vanilla air.
    for at in [[x + 3, 1, z], [x + 17, 14, z], [x + 4, 16, z]] {
        assert_eq!(sent(&chunks, at)?, 0);
    }
    late.disconnect().await?;
    viewer.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn survival_bot_breaks_a_custom_block_with_its_drop_and_sound() -> Result {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("world");
    let engine = start(&dir, true, true).await?;
    let (mut builder, _) = join(&engine, "Builder").await?;
    let (mut viewer, _) = join(&engine, "Viewer").await?;
    // Inside spawn protection the placement is refused, like vanilla.
    let (ground, _) = above(&builder, 2);
    engine.give_block_item(builder.uuid(), id(LAMP), 1)?;
    builder.use_item_on(ground, 1).await?;
    builder
        .wait_for(|e| matches!(e, BotEvent::BlockAck(1)), WAIT)
        .await?;
    assert!(engine.placed_blocks().is_empty());
    leave_spawn(&mut builder).await?;
    let (ground, target) = above(&builder, 2);
    builder.use_item_on(ground, 2).await?;
    assert_ne!(change_with_sound(&mut viewer, target).await?, 0);
    assert_eq!(engine.placed_blocks().len(), 1);

    // The placement used up the stack, so the builder mines by hand. Like a
    // real client it keeps ending its ticks until the server breaks the block.
    builder.dig(target, 3).await?;
    let pump = async {
        loop {
            builder.tick_end().await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        #[allow(unreachable_code)]
        Ok::<_, Box<dyn Error>>(())
    };
    let state = tokio::select! {
        state = change_with_sound(&mut viewer, target) => state?,
        error = pump => return error,
    };
    assert_eq!(state, 0);
    assert_eq!(engine.loaded_block_state(target), Some(0));
    assert!(engine.placed_blocks().is_empty());
    timeout(WAIT, async {
        while engine.dropped_items() != [(id(ITEM), 1)] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    builder.disconnect().await?;
    viewer.disconnect().await?;
    engine.shutdown().await?;

    // The removal was saved together with the terrain.
    let engine = start(&dir, true, true).await?;
    assert!(engine.placed_blocks().is_empty());
    let (viewer, chunks) = join(&engine, "Viewer").await?;
    assert_eq!(sent(&chunks, target)?, 0);
    viewer.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
