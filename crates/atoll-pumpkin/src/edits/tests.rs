use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

use super::*;
use crate::{Distro, Engine, EngineConfig, SaveOutcome, WorldKind};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn state(name: &str) -> u16 {
    state_from_name(name).unwrap_or_else(|| panic!("unknown state {name}"))
}

fn plain(name: &str) -> EditBlock {
    let state = state(name);
    EditBlock {
        state,
        entity: canonical_entity(state, None).flatten(),
        custom: None,
    }
}

fn air() -> EditBlock {
    plain("minecraft:air")
}

/// A chest with three diamonds in its second slot.
fn chest() -> EditBlock {
    let mut item = NbtCompound::new();
    item.put("Slot", NbtTag::Byte(1));
    item.put_string("id", "minecraft:diamond".into());
    item.put_int("count", 3);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:chest".into());
    nbt.put_list("Items", vec![NbtTag::Compound(item)]);
    let state = state("minecraft:chest[facing=east,type=single,waterlogged=false]");
    let bytes = encode(&nbt).expect("encodable data");
    EditBlock {
        state,
        entity: canonical_entity(state, Some(&bytes)).flatten(),
        custom: None,
    }
}

#[test]
fn states_resolve_and_turn_with_the_registry() {
    let stairs = |facing: &str, shape: &str| {
        state(&format!(
            "minecraft:oak_stairs[facing={facing},half=bottom,shape={shape},waterlogged=false]"
        ))
    };
    let start = stairs("north", "inner_left");
    assert_eq!(
        turn_state(start, false, 1),
        Some(stairs("east", "inner_left"))
    );
    assert_eq!(turn_state(start, false, 4), Some(start));
    // The mirror comes before the turn.
    assert_eq!(
        turn_state(stairs("east", "inner_left"), true, 1),
        Some(stairs("north", "inner_right"))
    );
    // Left and right change places whatever the direction, also along Z,
    // which is the image along X turned by half.
    for (facing, x, z) in [
        ("north", "north", "south"),
        ("east", "west", "east"),
        ("south", "south", "north"),
        ("west", "east", "west"),
    ] {
        for (shape, image) in [
            ("straight", "straight"),
            ("inner_left", "inner_right"),
            ("outer_right", "outer_left"),
        ] {
            let state = stairs(facing, shape);
            assert_eq!(turn_state(state, true, 0), Some(stairs(x, image)));
            assert_eq!(turn_state(state, true, 2), Some(stairs(z, image)));
        }
    }
    let chest = |facing: &str, kind: &str| {
        state(&format!(
            "minecraft:chest[facing={facing},type={kind},waterlogged=false]"
        ))
    };
    assert_eq!(
        turn_state(chest("north", "left"), true, 0),
        Some(chest("north", "right"))
    );
    assert_eq!(
        block_of_state(start),
        block_of_state(stairs("east", "straight"))
    );
    assert_eq!(state_from_name("minecraft:air"), Some(0));
    for unknown in [
        "minecraft:nothing",
        "minecraft:oak_stairs[facing=north]",
        "minecraft:oak_stairs[facing=north",
        "",
    ] {
        assert_eq!(state_from_name(unknown), None, "{unknown}");
    }
    assert_eq!(block_of_state(u16::MAX), None);
    assert_eq!(turn_state(u16::MAX, false, 1), None);
}

#[test]
fn a_name_and_an_exported_display_are_read_back() {
    for name in [
        "minecraft:stone",
        "minecraft:oak_stairs[facing=east,half=top,shape=inner_left,waterlogged=true]",
        "minecraft:chest[facing=west,type=left,waterlogged=false]",
    ] {
        let state = state(name);
        let complete = state_name(state).expect("a known state");
        assert_eq!(state_from_name(&complete), Some(state), "{complete}");
    }
    assert_eq!(state_name(0).as_deref(), Some("minecraft:air"));
    assert_eq!(state_name(u16::MAX), None);

    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:block_display".into());
    nbt.put_int("block_state", i32::from(state("minecraft:oak_log[axis=x]")));
    nbt.put_string("text", r#"{"bold":true,"text":"hello"}"#.into());
    let own = encode(&nbt).expect("encodable data");
    let game = decode(&export_display(&own).expect("a known state")).expect("readable data");
    let named = game.get_compound("block_state").expect("a named state");
    assert_eq!(named.get_string("Name"), Some("minecraft:oak_log"));
    assert!(matches!(
        game.child_tags.get("text"),
        Some(NbtTag::Compound(_))
    ));
    let back = import_display(&encode(&game).expect("encodable data")).expect("translated");
    let back = decode(&back).expect("readable data");
    assert_eq!(back.get_int("block_state"), nbt.get_int("block_state"));
    let shown = back.get_string("text").expect("a text");
    assert_eq!(
        serde_json::from_str::<TextComponent>(shown).ok(),
        serde_json::from_str::<TextComponent>(r#"{"bold":true,"text":"hello"}"#).ok()
    );
}

#[test]
fn block_entity_data_is_canonical_and_belongs_to_its_block() {
    let full = chest();
    let bytes = full.entity.clone().expect("chest data");
    // A second pass changes nothing, and the order of keys never matters.
    assert_eq!(
        canonical_entity(full.state, Some(&bytes)),
        Some(Some(bytes.clone()))
    );
    for _ in 0..8 {
        assert_eq!(chest(), full);
    }
    assert_ne!(plain("minecraft:chest").entity, None);
    assert_ne!(plain("minecraft:chest").entity, full.entity);
    let stone = state("minecraft:stone");
    assert_eq!(canonical_entity(stone, None), Some(None));
    assert_eq!(canonical_entity(stone, Some(&bytes)), None);
    let furnace = plain("minecraft:furnace").state;
    assert_eq!(canonical_entity(furnace, Some(&bytes)), None);
    assert_eq!(canonical_entity(full.state, Some(b"\x0a\x08")), None);
}

#[test]
fn counters_of_a_ticking_block_entity_are_no_difference() {
    let entity = |id: &str, name: &str, value: NbtTag| {
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", format!("minecraft:{id}"));
        nbt.put_int("kept", 1);
        nbt.put(name, value);
        EditBlock {
            state: 1,
            entity: encode(&nbt),
            custom: None,
        }
    };
    for (id, name) in [
        ("hopper", "TransferCooldown"),
        ("mob_spawner", "Delay"),
        ("furnace", "lit_time_remaining"),
        ("smoker", "cooking_time_spent"),
        ("brewing_stand", "BrewTime"),
        ("potent_sulfur", "countdown"),
    ] {
        let [a, b] = [0, 7].map(|n| entity(id, name, NbtTag::Int(n)));
        assert_ne!(a, b, "the record keeps {name}");
        assert!(same_block(&a, &b), "{id}");
        let [a, b] = [0, 7].map(|n| entity(id, "Items", NbtTag::Int(n)));
        assert!(!same_block(&a, &b), "contents of {id}");
        // The same name means something else elsewhere.
        let [a, b] = [0, 7].map(|n| entity("chest", name, NbtTag::Int(n)));
        assert!(!same_block(&a, &b), "{name}");
    }
    let bees = |ticks, kind: &str| {
        let mut bee = NbtCompound::new();
        bee.put_int("ticks_in_hive", ticks);
        bee.put_string("kind", kind.into());
        entity("beehive", "bees", NbtTag::List(vec![NbtTag::Compound(bee)]))
    };
    assert!(same_block(&bees(1, "a"), &bees(2, "a")));
    assert!(!same_block(&bees(1, "a"), &bees(1, "b")));
    assert!(!same_block(&air(), &plain("minecraft:chest")));
}

struct Fixture {
    _root: tempfile::TempDir,
    config: EngineConfig,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let config = EngineConfig {
            data_dir: root.path().join("instance"),
            port: 0,
            online_mode: false,
            world: WorldKind::Void,
            ..Distro::Build.settings()
        };
        Ok(Self {
            _root: root,
            config,
        })
    }

    async fn start(&self) -> Result<RunningEngine> {
        Ok(Engine::start_build(self.config.clone(), Arc::new(|_| None)).await?)
    }
}

fn options(budget: Duration, slices: &Arc<Mutex<Vec<u64>>>) -> EditOptions {
    let slices = Arc::clone(slices);
    EditOptions {
        budget,
        neighbors: false,
        allowed: Arc::new(|| true),
        written: Arc::new(move |results| {
            slices
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(results.len() as u64);
            Ok(())
        }),
    }
}

/// A 32 by 1 row of stone across two chunks, in negative coordinates.
fn row() -> Vec<BlockWrite> {
    (-24..8)
        .map(|x| BlockWrite {
            position: [x, 80, -1],
            old: air(),
            new: plain("minecraft:stone"),
        })
        .collect()
}

fn swapped(batch: &[BlockWrite]) -> Vec<BlockWrite> {
    batch
        .iter()
        .map(|change| BlockWrite {
            position: change.position,
            old: change.new.clone(),
            new: change.old.clone(),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_batch_spreads_over_ticks_and_releases_its_tickets() -> Result {
    let fixture = Fixture::new()?;
    let engine = fixture.start().await?;
    let mut held = Vec::new();
    for x in [-24, -8, 0] {
        held.push(engine.hold_build_chunk([x, 80, -1]).await?);
    }
    let blocks = row();
    let batch = Arc::new(EditBatch {
        blocks: blocks.clone(),
        displays: Vec::new(),
    });
    let slices = Arc::new(Mutex::new(Vec::new()));
    let before = engine.metrics().tick_count;
    let skipped = engine
        .write_edit(Arc::clone(&batch), options(Duration::ZERO, &slices))
        .await?;
    assert_eq!(skipped, EditSkipped::default());
    // An exhausted budget still makes progress, one slice in each tick.
    let written = slices
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(written, [1; 32]);
    engine.commands().try_enqueue(|_| ())?.wait().await?;
    assert!(engine.metrics().tick_count >= before + 32);
    for change in &blocks {
        assert_eq!(engine.edit_block(change.position), Some(change.new.clone()));
    }

    // Again: nothing has its old content any more, so nothing is written.
    let again = engine
        .write_edit(batch, options(Duration::from_millis(5), &slices))
        .await?;
    assert_eq!(again.blocks.len(), blocks.len());

    // Losing the permission in the third tick stops there.
    let asked = Arc::new(AtomicUsize::new(0));
    let mut revoked = options(Duration::ZERO, &slices);
    revoked.allowed = Arc::new(move || asked.fetch_add(1, Relaxed) < 2);
    let back = Arc::new(EditBatch {
        blocks: swapped(&blocks),
        displays: Vec::new(),
    });
    let result = engine.write_edit(back, revoked).await;
    assert!(matches!(result, Err(EditWriteError::Denied)));
    let gone = blocks
        .iter()
        .filter(|change| engine.edit_block(change.position) == Some(air()))
        .count();
    assert_eq!(gone, 2);

    let world = engine.build_world().ok_or("no world")?;
    let forced = || {
        let position = pumpkin_world::chunk_system::ChunkPos::new(-2, -1);
        world.level.is_chunk_loaded(&position)
    };
    assert!(forced());
    drop(held);
    tokio::time::timeout(Duration::from_secs(20), async {
        while forced() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    drop(world);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_container_is_replaced_restored_and_saved_without_spilling() -> Result {
    let fixture = Fixture::new()?;
    let engine = fixture.start().await?;
    let position = [1, 80, 1];
    let held = engine.hold_build_chunk(position).await?;
    let slices = Arc::default();
    let write = |old: EditBlock, new: EditBlock| {
        let batch = EditBatch {
            blocks: vec![BlockWrite { position, old, new }],
            displays: Vec::new(),
        };
        engine.write_edit(Arc::new(batch), options(Duration::from_millis(5), &slices))
    };
    let stone = plain("minecraft:stone");
    assert_eq!(write(air(), chest()).await?, EditSkipped::default());
    assert_eq!(engine.edit_block(position), Some(chest()));
    // Another block, the same block with other contents, and back.
    let empty = EditBlock {
        entity: canonical_entity(chest().state, None).flatten(),
        ..chest()
    };
    for (old, new) in [
        (chest(), stone.clone()),
        (stone, chest()),
        (chest(), empty.clone()),
        (empty.clone(), chest()),
    ] {
        assert_eq!(write(old, new.clone()).await?, EditSkipped::default());
        assert_eq!(engine.edit_block(position), Some(new));
    }
    // A write that expects other contents leaves the chest alone.
    assert_eq!(write(empty, air()).await?.blocks, [position]);
    let world = engine.build_world().ok_or("no world")?;
    assert!(world.entities.load().is_empty(), "nothing was dropped");
    drop(world);

    // The step runs after the save, and its failure is the save's.
    let marker = fixture.config.data_dir.join("closed");
    let path = marker.clone();
    engine.save_edit(move || std::fs::write(path, b"")).await?;
    assert!(marker.exists());
    let failed = engine.save_edit(|| Err(io::Error::other("no space"))).await;
    assert!(matches!(failed, Err(EngineError::Checkpoint(_))));
    drop(held);
    let SaveOutcome::Saved { .. } = engine.drain(Duration::ZERO).await? else {
        panic!("missing checkpoint");
    };

    let engine = fixture.start().await?;
    let _held = engine.hold_build_chunk(position).await?;
    assert_eq!(engine.edit_block(position), Some(chest()));
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_display_is_added_once_read_back_and_removed() -> Result {
    let fixture = Fixture::new()?;
    let engine = fixture.start().await?;
    // The display stands at X -0.5, in the chunk before the origin.
    let _held = engine.hold_build_chunk([-1, 80, 0]).await?;
    engine.load_edit_displays([-1, 0]).await?;
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:block_display".into());
    let display = engine
        .canonical_display(&EditDisplay {
            id: Uuid::from_u128(7),
            position: [-0.5, 80.25, 0.5],
            rotation: [270.0, 12.0],
            nbt: encode(&nbt).ok_or("encodable data")?,
            untransformed: true,
            stacked: false,
        })
        .ok_or("a display")?;
    assert!(display.untransformed);
    assert_eq!(display.rotation, [270.0, 12.0]);
    assert_eq!(engine.canonical_display(&display), Some(display.clone()));
    let slices = Arc::default();
    let write = |write: DisplayWrite| {
        let batch = EditBatch {
            blocks: Vec::new(),
            displays: vec![write],
        };
        engine.write_edit(Arc::new(batch), options(Duration::from_millis(5), &slices))
    };
    let shown = || engine.edit_displays([-1, 80, 0], [-1, 80, 0]);
    let none = EditSkipped::default();
    let left = EditSkipped {
        displays: vec![display.id],
        ..none.clone()
    };
    assert_eq!(write(DisplayWrite::Add(display.clone())).await?, none);
    // A matching display already there belongs to the first write. A
    // cancelled second write must not acquire it for rollback.
    assert_eq!(write(DisplayWrite::Add(display.clone())).await?, left);
    assert_eq!(shown(), std::slice::from_ref(&display));
    assert!(engine.edit_displays([0, 80, 0], [0, 80, 0]).is_empty());
    // Somebody changed it: neither removed nor passed off as added.
    let changed = EditDisplay {
        rotation: [90.0, 12.0],
        ..display.clone()
    };
    for change in [
        DisplayWrite::Add(changed.clone()),
        DisplayWrite::Remove(changed),
    ] {
        assert_eq!(write(change).await?, left);
        assert_eq!(shown(), std::slice::from_ref(&display));
    }

    // A display that carries another one is seen, but never removed.
    let rider = EditDisplay {
        id: Uuid::from_u128(8),
        ..display.clone()
    };
    assert_eq!(write(DisplayWrite::Add(rider.clone())).await?, none);
    let world = engine.build_world().ok_or("no world")?;
    let entity = |id| world.get_entity_by_uuid(id).ok_or("no entity");
    let (below, above) = (entity(display.id)?, entity(rider.id)?);
    assert!(
        below
            .get_entity()
            .add_passenger_forced(below.clone(), above)
    );
    // The rider may sit higher.
    let stack = || engine.edit_displays([-1, 78, 0], [-1, 83, 0]);
    assert_eq!(stack().iter().filter(|shown| shown.stacked).count(), 2);
    assert_eq!(write(DisplayWrite::Remove(display.clone())).await?, left);
    assert_eq!(stack().len(), 2);
    drop(below);
    drop(world);

    let alone = EditDisplay {
        id: Uuid::from_u128(9),
        ..display.clone()
    };
    let gone = EditSkipped {
        displays: vec![alone.id],
        ..none.clone()
    };
    assert_eq!(write(DisplayWrite::Add(alone.clone())).await?, none);
    assert_eq!(write(DisplayWrite::Remove(alone.clone())).await?, none);
    assert_eq!(write(DisplayWrite::Remove(alone)).await?, gone);

    let mut cow = NbtCompound::new();
    cow.put_string("id", "minecraft:cow".into());
    let cow = EditDisplay {
        nbt: encode(&cow).ok_or("encodable data")?,
        ..display
    };
    assert_eq!(engine.canonical_display(&cow), None);
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_refused_custom_block_leaves_the_chest_full() -> Result {
    use atoll_content::{
        AllocationManifest, BlockRegistry, CarrierPools, ContentId, ContentSet, ItemRegistry,
    };
    let fixture = Fixture::new()?;
    let engine = fixture.start().await?;
    // A release without the block that the edit wants to place.
    let set = ContentSet::default();
    let blocks = BlockRegistry::compile(
        &set,
        &CarrierPools::default(),
        &AllocationManifest::default(),
    )
    .map_err(|error| error.message)?;
    let items = ItemRegistry::compile(&set, &std::collections::BTreeMap::new())
        .map_err(|error| error.message)?;
    engine.install_blocks(crate::BlockContent {
        registry: Arc::new(blocks),
        items: Arc::new(items),
        states: |_, _| None,
        release: None,
        direct_pack: true,
        locale: "en".into(),
    })?;
    let position = [1, 80, 1];
    let _held = engine.hold_build_chunk(position).await?;
    let gone = LogicalBlockState {
        id: ContentId::generate(),
        schema_version: 1,
        properties: Default::default(),
    };
    let gone = EditBlock {
        custom: Some(serde_json::to_string(&gone)?),
        ..plain("minecraft:note_block")
    };
    let slices = Arc::default();
    for (old, new, skipped) in [(air(), chest(), vec![]), (chest(), gone, vec![position])] {
        let batch = EditBatch {
            blocks: vec![BlockWrite { position, old, new }],
            displays: Vec::new(),
        };
        let result = engine
            .write_edit(Arc::new(batch), options(Duration::from_millis(5), &slices))
            .await?;
        assert_eq!(result.blocks, skipped);
        assert_eq!(engine.edit_block(position), Some(chest()));
    }
    engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_last_save_waits_for_a_place_in_a_full_queue() -> Result {
    let mut fixture = Fixture::new()?;
    fixture.config.command_capacity = std::num::NonZeroU16::MIN;
    let engine = fixture.start().await?;
    let (started, running) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    // Hold a tick, then fill the only place in the queue behind it.
    let first = engine.commands().try_enqueue(move |_| {
        let _ = started.send(());
        let _ = held.recv_timeout(Duration::from_secs(20));
    })?;
    tokio::task::spawn_blocking(move || running.recv()).await??;
    let second = engine.commands().try_enqueue(|_| ())?;
    assert_eq!(
        engine.commands().try_enqueue(|_| ()).err(),
        Some(CommandError::Full)
    );
    let steps = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&steps);
    let save = engine.save_edit(move || {
        counted.fetch_add(1, Relaxed);
        Ok(())
    });
    let (saved, ()) = tokio::join!(save, async move {
        // The save was refused once before this runs: `join` polls in order.
        let _ = release.send(());
    });
    saved?;
    first.wait().await?;
    second.wait().await?;
    assert_eq!(steps.load(Relaxed), 1);
    engine.shutdown().await?;
    Ok(())
}

#[test]
fn a_display_of_the_game_is_translated_or_refused() {
    let compound = |fields: Vec<(&str, NbtTag)>| {
        let mut nbt = NbtCompound::new();
        for (name, tag) in fields {
            nbt.put(name, tag);
        }
        nbt
    };
    let text = |value: &str| NbtTag::String(value.into());
    let import = |fields| {
        let bytes = encode(&compound(fields)).expect("encodable data");
        import_display(&bytes).and_then(|bytes| decode(&bytes))
    };
    let stairs = |facing: &str| {
        let properties = [
            ("facing", facing),
            ("half", "bottom"),
            ("shape", "straight"),
            ("waterlogged", "false"),
        ];
        let properties = properties.map(|(key, value)| (key, text(value)));
        NbtTag::Compound(compound(vec![
            ("Name", text("minecraft:oak_stairs")),
            ("Properties", NbtTag::Compound(compound(properties.into()))),
        ]))
    };
    let expected =
        state("minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]");
    let read = import(vec![("block_state", stairs("east"))]).expect("a known block");
    assert_eq!(read.get_int("block_state"), Some(i32::from(expected)));
    // Its own form stays.
    let own = NbtTag::Int(i32::from(expected));
    let read = import(vec![("block_state", own)]).expect("a known state");
    assert_eq!(read.get_int("block_state"), Some(i32::from(expected)));
    let unknown = NbtTag::Compound(compound(vec![("Name", text("other:block"))]));
    for refused in [stairs("up"), unknown, text("stone"), NbtTag::Int(-1)] {
        assert!(import(vec![("block_state", refused)]).is_none());
    }

    let shown = |tag| {
        let read = import(vec![("text", tag)])?;
        serde_json::from_str::<TextComponent>(read.get_string("text")?).ok()
    };
    // A float keeps its short form.
    let width = NbtTag::Compound(compound(vec![
        ("text", text("hello")),
        ("width", NbtTag::Float(0.1)),
        ("whole", NbtTag::Float(2.0)),
    ]));
    let width = json(&width).expect("a JSON value");
    assert_eq!(width["width"].to_string(), "0.1");
    assert_eq!(width["whole"].as_f64(), Some(2.0));
    let hello = TextComponent::text("hello");
    let component = NbtTag::Compound(compound(vec![("text", text("hello"))]));
    // A component, the plain string of present versions, and JSON.
    for tag in [component, text("hello"), text(r#"{"text":"hello"}"#)] {
        assert_eq!(shown(tag).as_ref(), Some(&hello));
    }
    let bold = compound(vec![("text", text("hello")), ("bold", NbtTag::Byte(1))]);
    let bold = shown(NbtTag::Compound(bold)).expect("a component");
    assert_eq!(bold.0.style.bold, Some(true));
    // JSON that is no component is the text itself, as the game shows it.
    for plain in ["42", "{}", "[]", "[1, 2]", "null", ""] {
        assert_eq!(
            shown(text(plain)),
            Some(TextComponent::text(plain.to_owned()))
        );
    }
    // An empty text is one, data without any text is not.
    let empty = compound(vec![("text", text(""))]);
    let empty = shown(NbtTag::Compound(empty));
    assert_eq!(empty, Some(TextComponent::empty()));
    for refused in [NbtTag::Int(1), NbtTag::Compound(NbtCompound::new())] {
        assert!(shown(refused).is_none());
    }
}
