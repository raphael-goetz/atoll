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
use atoll_pumpkin::{
    BlockContent, BlockEditError, Engine, EngineConfig, RunningEngine, WorldKind,
    items::{ItemActionKind, ItemError, ItemEvent, ItemListener, Refusal},
};
use atoll_testkit::{Bot, BotEvent, BotOptions};
use atoll_wire::items::{ItemPacket, SlotStack};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const LIMIT: Duration = Duration::from_secs(20);
const ITEM: usize = 1;
const LAMP: usize = 2;
const CLICK: usize = 3;
const PEARL: usize = 4;
const BROKEN: usize = 5;
const LEDGE: usize = 6;
const THREAD: usize = 7;
const NODE: &str = "port:item.lamp";
/// Protocol state of `minecraft:stone`.
const STONE: u16 = 1;
/// Highest Y of the overworld's build height.
const TOP: i32 = 319;

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

/// A lamp on a note block carrier, the item that places it and its sound. An
/// ender pearl is there to be thrown at it, and a ledge on a slab carrier
/// and a thread on a tripwire carrier to be flooded.
/// With `policy` the item has a permission and a long cooldown.
fn content(policy: bool) -> Result<BlockContent> {
    content_with(policy, None)
}

/// The same content with one more item that no block uses.
fn content_with(policy: bool, unused: Option<Value>) -> Result<BlockContent> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/lamp.json", "hash": hash});
    let mut item = json!({
        "display_name": [{"text": "Lamp"}], "model": model, "material": "minecraft:paper",
        "components": {"max_stack_size": 64}
    });
    if policy {
        item["permission"] = json!(NODE);
        item["components"]["use_cooldown"] = json!({"seconds": 60.0});
    }
    let mut set = json!({
        "assets": {"port:models/lamp.json": hash, "port:sounds/click.ogg": hash},
        "entries": [
            {"id": id(ITEM)?, "key": "port:lamp_item", "schema_version": 1,
                "definition": {"kind": "item", "data": item}},
            {"id": id(PEARL)?, "key": "port:pearl", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Pearl"}], "model": model,
                    "material": "minecraft:ender_pearl",
                    "components": {"max_stack_size": 16, "use_cooldown": {"seconds": 60.0}}
                }}},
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
                    "sounds": {"place": id(CLICK)?, "break_sound": id(CLICK)?,
                        "interact": id(CLICK)?}
                }}},
            {"id": id(LEDGE)?, "key": "port:ledge", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "slab", "collision": "slab",
                    "hardness": 0.8, "fallback": "minecraft:stone_slab"
                }}},
            {"id": id(THREAD)?, "key": "port:thread", "schema_version": 1,
                "definition": {"kind": "block", "data": {
                    "model": model, "carrier": "tripwire", "collision": "none",
                    "hardness": 0.0, "fallback": "minecraft:air"
                }}},
        ]
    });
    let mut selectors = BTreeMap::from([
        (id(ITEM)?, "port:lamp_item".parse::<Key>()?),
        (id(PEARL)?, "port:pearl".parse::<Key>()?),
    ]);
    if let Some(components) = unused {
        set["entries"]
            .as_array_mut()
            .context("no entries")?
            .push(json!({
                "id": id(BROKEN)?, "key": "port:broken", "schema_version": 1,
                "definition": {"kind": "item", "data": {
                    "display_name": [{"text": "Broken"}], "model": model,
                    "material": "minecraft:paper", "components": components
                }}
            }));
        selectors.insert(id(BROKEN)?, "port:broken".parse()?);
    }
    let set: ContentSet = serde_json::from_value(set)?;
    let pools = Target::Java26_4_1.carrier_pools();
    let plan = set
        .plan_carriers(&pools, &AllocationManifest::default())
        .map_err(|errors| anyhow!("{errors:?}"))?;
    let registry =
        BlockRegistry::compile(&set, &pools, &plan).map_err(|error| anyhow!("{error:?}"))?;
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
    block(LAMP)
}

fn block(n: usize) -> Result<LogicalBlockState> {
    Ok(LogicalBlockState {
        id: id(n)?,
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
    let engine = start(dir.path(), content(false)?).await?;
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
    let engine = start(dir.path(), content(false)?).await?;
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

struct Recorder(mpsc::UnboundedSender<ItemEvent>);

impl ItemListener for Recorder {
    fn on_item(&self, event: &ItemEvent) {
        let _ = self.0.send(event.clone());
    }
}

/// A builder away from the protected spawn and a viewer of the same ground.
struct Site<'a> {
    engine: &'a RunningEngine,
    builder: Bot,
    viewer: Bot,
    events: mpsc::UnboundedReceiver<ItemEvent>,
    sequence: i32,
    ground: [i32; 3],
    /// Selected hotbar slot of the builder.
    held: i16,
}

/// What one right click on a block caused.
struct Clicked {
    uses: Vec<(ItemActionKind, Option<Refusal>)>,
    cooldowns: Vec<(String, i32)>,
    /// States of the target cell and inventory slots sent to the builder.
    corrected: (Vec<u16>, Vec<(i32, Option<SlotStack>)>),
    /// States of the target cell sent to the viewer, and whether it heard it.
    shown: (Vec<u16>, bool),
}

impl<'a> Site<'a> {
    async fn new(engine: &'a RunningEngine) -> Result<Self> {
        let (sender, events) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Recorder(sender)));
        let mut builder = join(engine, "Builder").await?;
        let viewer = join(engine, "Viewer").await?;
        let [x, y, z] = builder.position();
        builder.move_to(x + 24.0, y, z).await?;
        let [x, y, z] = builder.position().map(|v| v.floor() as i32);
        Ok(Self {
            engine,
            builder,
            viewer,
            events,
            sequence: 0,
            ground: [x, y - 1, z],
            held: 0,
        })
    }

    /// Click the ground `dx` blocks away with both packets of a stock client.
    async fn click(&mut self, dx: i32) -> Result<Clicked> {
        let [x, y, z] = self.ground;
        let block = [x + dx, y, z];
        self.builder.use_item_on(block, self.sequence + 1).await?;
        self.sequence += 2;
        self.builder.use_item(0, self.sequence).await?;
        let mine = answered(&mut self.builder, self.sequence).await?;
        // Far out of reach: only marks the end of what the click caused.
        self.viewer.use_item_on([x, 300, z], self.sequence).await?;
        let theirs = answered(&mut self.viewer, self.sequence).await?;
        let mut uses = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            assert_eq!((event.player, event.item), (self.builder.uuid(), id(ITEM)?));
            uses.push((event.action, event.refused));
        }
        let target = [x + dx, y + 1, z];
        let states = shown(&mine, target).0;
        let (mut cooldowns, mut slots) = (Vec::new(), Vec::new());
        for event in mine {
            match event {
                BotEvent::Item(ItemPacket::Cooldown { group, ticks }) => {
                    cooldowns.push((group, ticks));
                }
                BotEvent::Item(ItemPacket::Inventory { slot, stack }) => slots.push((slot, stack)),
                _ => {}
            }
        }
        Ok(Clicked {
            uses,
            cooldowns,
            corrected: (states, slots),
            shown: shown(&theirs, target),
        })
    }

    /// The click was refused once and changed nothing for anybody. The builder
    /// gets back the block and the stack that its client predicted away.
    async fn refused(&mut self, dx: i32, why: Refusal) -> Result<()> {
        let blocks = self.engine.placed_blocks();
        let slots = self.engine.inventory(self.builder.uuid())?;
        let clicked = self.click(dx).await?;
        assert_eq!(clicked.uses, [(ItemActionKind::Use, Some(why))]);
        assert!(clicked.cooldowns.is_empty(), "{:?}", clicked.cooldowns);
        assert_eq!(clicked.shown, (vec![], false));
        let held = slots.get(&usize::try_from(self.held)?).cloned();
        ensure!(held.is_some(), "nothing in hand");
        assert_eq!(
            clicked.corrected,
            (vec![0], vec![(i32::from(self.held), held)])
        );
        assert_eq!(self.engine.placed_blocks(), blocks);
        assert_eq!(self.engine.inventory(self.builder.uuid())?, slots);
        let [x, y, z] = self.ground;
        assert_eq!(self.engine.loaded_block_state([x + dx, y + 1, z]), Some(0));
        Ok(())
    }

    /// Hold a paper with the real identity but none of the other components.
    async fn hold_forgery(&mut self, slot: i16) -> Result<()> {
        let real = id(ITEM)?;
        self.engine
            .run_console_command(&format!(
                "give Builder minecraft:paper[minecraft:custom_data={{\"atoll:id\":\"{real}\",\"atoll:schema_version\":1}}] 1"
            ))
            .await?;
        let slots = self.engine.inventory(self.builder.uuid())?;
        ensure!(
            slots.contains_key(&usize::try_from(slot)?),
            "no forgery in slot {slot}: {slots:?}"
        );
        self.builder.select_hotbar(slot).await?;
        self.held = slot;
        Ok(())
    }

    async fn finish(self) -> Result<()> {
        self.builder.disconnect().await?;
        self.viewer.disconnect().await?;
        Ok(())
    }
}

/// A placement is a use of the item: one event, the same checks, the same
/// cooldown. Nothing changes when it is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn placing_a_block_obeys_the_permission_of_its_item() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let content = content(true)?;
    let items = Arc::clone(&content.items);
    let engine = start(dir.path(), content).await?;
    engine.install_items(items, "en").await?;
    let mut site = Site::new(&engine).await?;
    let builder = site.builder.uuid();
    engine.give_item(builder, id(ITEM)?, 3).await?;

    site.refused(2, Refusal::Permission).await?;

    engine.set_player_permission(builder, NODE, true);
    let clicked = site.click(2).await?;
    assert_eq!(clicked.uses, [(ItemActionKind::Use, None)]);
    assert_eq!(clicked.cooldowns, [("port:lamp_item".to_owned(), 1200)]);
    let placed = engine.placed_blocks();
    assert_eq!(placed.len(), 1);
    let carrier = engine
        .loaded_block_state(placed[0].position)
        .context("unloaded")?;
    assert_eq!(clicked.shown.0.last(), Some(&carrier));
    assert!(clicked.shown.1);
    let count = |slot: usize| -> Result<Option<u8>> {
        Ok(engine
            .inventory(builder)?
            .get(&slot)
            .map(|stack| stack.count))
    };
    assert_eq!(count(0)?, Some(2));

    site.refused(-2, Refusal::Cooldown).await?;

    // The stack is checked before the cooldown that it would share.
    site.hold_forgery(1).await?;
    site.refused(-2, Refusal::Inert).await?;

    site.finish().await?;
    engine.shutdown().await?;
    Ok(())
}

/// Without an item registry the block release itself defines the item.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_forged_stack_places_no_block() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), content(false)?).await?;
    let mut site = Site::new(&engine).await?;
    site.hold_forgery(0).await?;
    site.refused(2, Refusal::Inert).await?;

    // The real item in the same place works, also twice in a row.
    engine.give_block_item(site.builder.uuid(), id(LAMP)?, 2)?;
    for (dx, blocks) in [(2, 1), (-2, 2)] {
        let clicked = site.click(dx).await?;
        assert_eq!(clicked.uses, [(ItemActionKind::Use, None)]);
        assert!(clicked.cooldowns.is_empty());
        assert_eq!(engine.placed_blocks().len(), blocks);
    }
    assert!(engine.inventory(site.builder.uuid())?.is_empty());
    site.finish().await?;
    engine.shutdown().await?;
    Ok(())
}

/// An item that the engine cannot encode keeps a release of items from being
/// installed, but not the blocks that have nothing to do with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_unused_item_that_cannot_be_encoded_does_not_stop_the_blocks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tool = json!({"tool": {"default_mining_speed": 1.0, "damage_per_block": 1, "rules": [
        {"block_tag": "port:unknown", "speed": 2.0, "correct_for_drops": false}
    ]}});
    let content = content_with(false, Some(tool))?;
    let items = Arc::clone(&content.items);
    let engine = start(dir.path(), content).await?;
    let refused = engine.install_items(items, "en").await;
    ensure!(
        matches!(refused, Err(ItemError::Unsupported("minecraft:tool"))),
        "{refused:?}"
    );

    let mut site = Site::new(&engine).await?;
    engine.give_block_item(site.builder.uuid(), id(LAMP)?, 1)?;
    let clicked = site.click(2).await?;
    assert_eq!(clicked.uses, [(ItemActionKind::Use, None)]);
    assert_eq!(engine.placed_blocks().len(), 1);
    site.finish().await?;
    engine.shutdown().await?;
    Ok(())
}

/// How often the lamp was heard.
fn lamp_sounds(events: &[BotEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, BotEvent::Sound { name, .. } if name == "port:click"))
        .count()
}

/// A use without a target looks through a custom block: the block neither
/// swallows the throw nor answers it. Only a click on the block is one. A
/// bucket is the exception, because the block cannot take its content.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_pearl_is_thrown_while_looking_at_a_custom_block() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let content = content(false)?;
    let items = Arc::clone(&content.items);
    let engine = start(dir.path(), content).await?;
    engine.install_items(items, "en").await?;
    let mut site = Site::new(&engine).await?;
    engine.give_item(site.builder.uuid(), id(PEARL)?, 2).await?;
    engine
        .run_console_command("give Viewer minecraft:ender_pearl 2")
        .await?;
    engine
        .run_console_command("give Viewer minecraft:stick 1")
        .await?;

    for bucket in ["water_bucket", "cod_bucket", "powder_snow_bucket"] {
        engine
            .run_console_command(&format!("give Viewer minecraft:{bucket} 1"))
            .await?;
    }

    // One lamp for each player, at eye height in the direction every bot
    // looks. A pearl takes its thrower along, so each player throws once.
    let ahead = |bot: &Bot| {
        let [x, y, z] = bot.position().map(|v| v.floor() as i32);
        [x, y + 1, z + 3]
    };
    let lamps = [ahead(&site.builder), ahead(&site.viewer)];
    engine
        .set_custom_blocks(vec![(lamps[0], Some(lamp()?)), (lamps[1], Some(lamp()?))])
        .await?;
    assert_eq!(engine.placed_blocks().len(), 2);

    // A click on the block with an ordinary item: two packets, one sound.
    site.viewer.select_hotbar(1).await?;
    site.viewer.use_item_on(lamps[1], 1).await?;
    site.viewer.use_item(0, 2).await?;
    let heard = answered(&mut site.viewer, 2).await?;
    assert_eq!(lamp_sounds(&heard), 1);
    // The builder heard it as well. This marker is far out of reach.
    let [x, _, z] = lamps[0];
    site.builder.use_item_on([x, 300, z], 1).await?;
    answered(&mut site.builder, 1).await?;

    // A ledge to the west, seen from above. Water would enter the slab and be
    // lost there. Powder snow lands in front of it like at any other block.
    let [x, y, z] = site.viewer.position().map(|v| v.floor() as i32);
    let ledge = [x - 3, y + 1, z];
    let front = [x - 2, y + 1, z];
    engine
        .set_custom_blocks(vec![(ledge, Some(block(LEDGE)?))])
        .await?;
    let carrier = engine.loaded_block_state(ledge);
    let full = engine.inventory(site.viewer.uuid())?;
    assert_eq!(full.len(), 5, "{full:?}");
    let mut sequence = 2;
    for slot in [2, 3, 4] {
        site.viewer.select_hotbar(slot).await?;
        site.viewer.use_item_on(ledge, sequence + 1).await?;
        sequence += 2;
        site.viewer
            .use_item_towards(0, sequence, 90.0, 10.0)
            .await?;
        answered(&mut site.viewer, sequence).await?;
        let slots = engine.inventory(site.viewer.uuid())?;
        let placed = slot == 4;
        assert_eq!(slots == full, !placed, "{slots:?}");
        assert_eq!(engine.loaded_block_state(front) == Some(0), !placed);
        assert_eq!(engine.loaded_block_state(ledge), carrier);
    }
    let slots = engine.inventory(site.viewer.uuid())?;
    let empty = slots.get(&4).context("bucket lost")?;
    assert_eq!(empty.material, "minecraft:bucket");

    // The ordinary pearl, then the custom one.
    site.viewer.select_hotbar(0).await?;
    let last = sequence + 1;
    for (bot, sequence) in [(&mut site.viewer, last), (&mut site.builder, 2)] {
        bot.use_item(0, sequence).await?;
        let heard = answered(bot, sequence).await?;
        assert_eq!(lamp_sounds(&heard), 0);
        let slots = engine.inventory(bot.uuid())?;
        assert_eq!(slots.get(&0).map(|stack| stack.count), Some(1));
    }
    let used = site.events.try_recv()?;
    assert_eq!(
        (used.item, used.action, used.refused),
        (id(PEARL)?, ItemActionKind::Use, None)
    );
    ensure!(site.events.try_recv().is_err(), "one throw is one use");
    assert_eq!(engine.placed_blocks().len(), 3);
    site.finish().await?;
    engine.shutdown().await?;
    Ok(())
}

/// The player looks over a custom slab or thread at the stone behind it. The
/// content of a bucket would go into the custom cell, which cannot take it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_bucket_is_not_emptied_into_a_custom_cell_in_front_of_a_block() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = start(dir.path(), content(false)?).await?;
    let mut bot = join(&engine, "Builder").await?;
    let buckets = ["lava_bucket", "cod_bucket", "water_bucket"];
    for bucket in buckets {
        engine
            .run_console_command(&format!("give Builder minecraft:{bucket} 1"))
            .await?;
    }
    let full = engine.inventory(bot.uuid())?;
    assert_eq!(full.len(), buckets.len(), "{full:?}");

    // At eye height straight ahead: the custom cell, then the stone.
    let [x, y, z] = bot.position().map(|v| v.floor() as i32);
    let cell = [x, y + 1, z + 2];
    set_block(&engine, [x, y + 1, z + 3], "minecraft:stone").await?;
    let mut sequence = 0;
    for custom in [LEDGE, THREAD] {
        engine
            .set_custom_blocks(vec![(cell, Some(block(custom)?))])
            .await?;
        let carrier = engine.loaded_block_state(cell);
        ensure!(!matches!(carrier, None | Some(0)), "{carrier:?}");
        for slot in [0, 1, 2] {
            bot.select_hotbar(slot).await?;
            sequence += 1;
            bot.use_item(0, sequence).await?;
            answered(&mut bot, sequence).await?;
            assert_eq!(engine.inventory(bot.uuid())?, full, "{custom} {slot}");
            assert_eq!(engine.loaded_block_state(cell), carrier);
            assert_eq!(engine.placed_blocks().len(), 1);
        }
    }

    // The same use does empty the bucket once the cell is free.
    engine.set_custom_blocks(vec![(cell, None)]).await?;
    assert_eq!(engine.loaded_block_state(cell), Some(0));
    sequence += 1;
    bot.use_item(0, sequence).await?;
    answered(&mut bot, sequence).await?;
    let slots = engine.inventory(bot.uuid())?;
    let used = slots.get(&2).context("bucket lost")?;
    assert_eq!(used.material, "minecraft:bucket");
    ensure!(engine.loaded_block_state(cell) != Some(0), "no water");

    bot.disconnect().await?;
    engine.shutdown().await?;
    Ok(())
}
