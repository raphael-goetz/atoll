//! Records, cells and items over every point at which a server can stop
//! (CT-030, CT-031). A stop is a copy of the live world folder: it holds what
//! a dead process leaves behind, and nothing that only memory knew.

use std::{collections::BTreeMap, fs, path::Path, time::Duration};

use atoll_content::{ContentSet, ItemRegistry, Rotation};
use atoll_model::{
    RuntimeDisplay,
    rig::{Affine, Motion},
};
use pumpkin_core::entity::player::simulated_player::SimulatedPlayer;
use pumpkin_util::{
    math::{vector2::Vector2, vector3::Vector3},
    permission::PermissionLvl,
};
use serde_json::json;

use super::*;
use crate::{
    Distro, Engine, EngineConfig, SaveOutcome, WorldKind,
    actors::{ActorHit, HitboxId},
    items::containers::{keep_loaded, on_tick, until},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The floor's upper side. Pieces stand in the cells above it.
const FLOOR: i32 = 10;
const SPOT: Cell = [4, FLOOR + 1, 8];
const EAST: Cell = [5, FLOOR + 1, 8];
const NORTH: Cell = [4, FLOOR + 1, 7];
/// Where somebody clicks on the upper side of the piece at [`SPOT`].
const ABOVE: [f64; 3] = [4.5, 12.01, 8.5];

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn items() -> Result<Arc<ItemRegistry>> {
    let set: ContentSet = serde_json::from_value(json!({"entries": [
        {"id": id(1)?, "key": "port:bench", "schema_version": 1, "definition": {"kind": "item",
            "data": {"material": "minecraft:paper", "display_name": [{"text": "Bench"}]}}}
    ]}))?;
    let registry =
        ItemRegistry::compile(&set, &BTreeMap::new()).map_err(|error| format!("{error:?}"))?;
    Ok(Arc::new(registry))
}

/// A bench that is two blocks long to the east until it is turned.
fn content() -> Result<FurnitureContent> {
    let shape = serde_json::from_value(json!({
        "model": {"path": "port:bench.json", "hash": "b".repeat(64)}, "rotation": "cardinal",
        "seats": [{"position": [0, 0.5, 0], "yaw": 0}],
        "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [1.5, 1, 0.5]}]}))?;
    let rig = RuntimeRig {
        nodes: vec![RigNode {
            id: "model".into(),
            parent: None,
            pivot: [0., 8., 0.],
            rotation: [0.; 3],
            display: Some(RuntimeDisplay {
                item_model: "port:bench".parse()?,
                scale: 1.,
                compensation: 1.,
            }),
        }],
    };
    let kind = FurnitureDefinition {
        item: id(1)?,
        revision: 3,
        permission: None,
        shape,
        rig,
        java: true,
    };
    Ok(FurnitureContent {
        kinds: BTreeMap::from([(id(2)?, kind)]),
        ..FurnitureContent::default()
    })
}

fn config(dir: &Path) -> EngineConfig {
    EngineConfig {
        data_dir: dir.into(),
        online_mode: false,
        port: 0,
        view_distance: 3,
        simulation_distance: 2,
        world: WorldKind::Flat,
        ..Distro::Survival.settings()
    }
}

struct Fixture {
    engine: RunningEngine,
    owner: Arc<SimulatedPlayer>,
}

impl Fixture {
    async fn start(dir: &Path) -> Result<Self> {
        Self::with(dir, content()?, Some(items()?)).await
    }

    async fn with(
        dir: &Path,
        content: FurnitureContent,
        items: Option<Arc<ItemRegistry>>,
    ) -> Result<Self> {
        Self::run(config(dir), content, items).await
    }

    async fn run(
        config: EngineConfig,
        content: FurnitureContent,
        items: Option<Arc<ItemRegistry>>,
    ) -> Result<Self> {
        let engine = Engine::start(config).await?;
        if let Some(items) = items {
            engine.install_items(items, "en").await?;
        }
        engine.install_furniture(content, Arc::new(|_| {}))?;
        keep_loaded(&engine).await?;
        on_tick(&engine, |world| {
            for x in 1..=12 {
                for z in 1..=12 {
                    world.set_block_state(
                        &BlockPos::new(x, FLOOR, z),
                        Block::STONE.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        })
        .await?;
        let owner = join(&engine, "Owner").await?;
        // Everything here is within the protected spawn. Operators may build.
        owner.player().permission_lvl.store(PermissionLvl::Four);
        // Compared with the records, whatever the last run left.
        let runtime = runtime(&engine)?;
        until(&engine, "chunk compared", &[], move |_| {
            lock(&runtime.state).waiting.is_empty()
        })
        .await?;
        Ok(Self { engine, owner })
    }

    fn benches(&self) -> usize {
        count(&self.owner)
    }

    async fn solid(&self) -> Result<Vec<Cell>> {
        on_tick(&self.engine, |world| {
            let mut found = Vec::new();
            for x in 1..=12 {
                for z in 1..=12 {
                    let cell = [x, FLOOR + 1, z];
                    if world.get_block_state(&position(cell)).id == Block::BARRIER.default_state.id
                    {
                        found.push(cell);
                    }
                }
            }
            found
        })
        .await
    }

    async fn place(&self) -> Result<std::result::Result<Uuid, Refusal>> {
        place(
            &self.engine,
            self.owner.player(),
            BlockPos::new(4, FLOOR, 8),
        )
        .await
    }

    /// Run a change of the only piece as its owner.
    async fn change(&self, change: Change) -> Result<std::result::Result<(), Refusal>> {
        let runtime = runtime(&self.engine)?;
        let actor = *lock(&runtime.state)
            .actors
            .values()
            .next()
            .ok_or("no actor")?;
        let player = Arc::clone(self.owner.player());
        Ok(tokio::task::spawn_blocking(move || change(&runtime, &player, actor)).await?)
    }
}

type Change = fn(&FurnitureRuntime, &Arc<Player>, ActorId) -> std::result::Result<(), Refusal>;

fn runtime(engine: &RunningEngine) -> Result<Arc<FurnitureRuntime>> {
    Ok(engine.furniture.0.get().cloned().ok_or("no furniture")?)
}

fn count(player: &SimulatedPlayer) -> usize {
    let inventory = player.player().inventory();
    let slots = inventory
        .main_inventory
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    slots
        .iter()
        .filter(|slot| blocks::identity(slot).is_some())
        .map(|slot| usize::from(slot.item_count))
        .sum()
}

async fn join(engine: &RunningEngine, name: &str) -> Result<Arc<SimulatedPlayer>> {
    let world = Arc::clone(&engine.server.worlds.load()[0]);
    let at = Vector3::new(6.5, f64::from(FLOOR + 1), 10.5);
    Ok(engine
        .server
        .spawn_simulated_player_with_persistence(&world, name, at, GameMode::Survival, true)
        .await?)
}

fn give(engine: &RunningEngine, player: &SimulatedPlayer, benches: u8) -> Result {
    let stack = engine
        .items
        .current()
        .ok_or("no items")?
        .stack(id(1)?, benches)?;
    player
        .player()
        .inventory()
        .set_stack_in_hand(Hand::Right, stack);
    Ok(())
}

/// Use the held bench on the upper side of a block.
async fn place(
    engine: &RunningEngine,
    player: &Arc<Player>,
    clicked: BlockPos,
) -> Result<std::result::Result<Uuid, Refusal>> {
    let runtime = runtime(engine)?;
    let held = player.inventory().get_stack_in_hand(Hand::Right);
    let items = engine.items.current().ok_or("no items")?;
    let accepted = engine
        .items
        .placing(&items, player, Hand::Right, &held)
        .ok_or("use refused")?;
    let order = Order {
        player: Arc::clone(player),
        hand: Hand::Right,
        item: id(1)?,
        clicked,
        face: BlockDirection::Up,
        accepted,
    };
    Ok(tokio::task::spawn_blocking(move || runtime.place(order)).await?)
}

fn copy(from: &Path, to: &Path) -> Result {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
struct Outcome {
    pieces: usize,
    benches: usize,
    solid: Vec<Cell>,
}

/// Start twice from what a stop left. Both runs see the same outcome.
async fn restart(left: &Path) -> Result<Outcome> {
    let mut seen = Vec::new();
    let mut records = Vec::new();
    for _ in 0..2 {
        let world = Fixture::start(left).await?;
        let placed = world.engine.placed_furniture();
        assert!(placed.iter().all(|p| p.stage == FurnitureStage::Ready));
        assert_eq!(world.engine.actors().list().len(), placed.len());
        let solid = world.solid().await?;
        let expected: BTreeSet<Cell> = placed.iter().flat_map(|p| p.cells.clone()).collect();
        assert_eq!(solid.iter().copied().collect::<BTreeSet<_>>(), expected);
        seen.push(Outcome {
            pieces: placed.len(),
            benches: world.benches(),
            solid,
        });
        records.push(placed);
        world.engine.shutdown().await?;
    }
    assert_eq!(seen[0], seen[1], "the second start changed something");
    assert_eq!(records[0], records[1]);
    Ok(seen.remove(0))
}

fn outcome(pieces: usize, benches: usize, solid: &[Cell]) -> Outcome {
    let mut solid = solid.to_vec();
    solid.sort_unstable();
    Outcome {
        pieces,
        benches,
        solid,
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Place,
    Remove,
    Turn,
}

/// Interrupt one change at one step. `saved` lets a save of the whole world
/// run in between, so its terrain already has the cells of the change.
async fn interrupted(kind: Kind, step: Step, saved: bool) -> Result<Outcome> {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    give(&world.engine, &world.owner, 2)?;
    if !matches!(kind, Kind::Place) {
        world.place().await??;
    }
    world.engine.checkpoint().await?;
    *lock(&runtime(&world.engine)?.stop_at) = Some(step);
    let result = match kind {
        Kind::Place => world.place().await?.map(|_| ()),
        Kind::Remove => world.change(FurnitureRuntime::remove).await?,
        Kind::Turn => world.change(FurnitureRuntime::turn).await?,
    };
    assert_eq!(result, Err(Refusal::Gone), "{kind:?} ran past {step:?}");
    if saved {
        world.engine.checkpoint().await?;
    }
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    // The process died while it wrote the player once more.
    let file = player_file(left.path(), &world.owner);
    fs::write(file.with_extension("dat.new"), &fs::read(&file)?[..20])?;
    let outcome = restart(left.path()).await?;
    world.engine.shutdown().await?;
    Ok(outcome)
}

/// A checkpoint beside the running game, as the world folder of a server that
/// was restored from it.
async fn restored(engine: &RunningEngine, live: &Path) -> Result<tempfile::TempDir> {
    let SaveOutcome::Saved { digest, .. } = engine.background_checkpoint().await.outcome? else {
        return Err("nothing saved".into());
    };
    let left = tempfile::tempdir()?;
    let checkpoint = live.join("world/.atoll/checkpoints").join(digest);
    copy(&checkpoint, &left.path().join("world"))?;
    Ok(left)
}

fn player_file(dir: &Path, player: &SimulatedPlayer) -> PathBuf {
    let id = player.player().gameprofile.id;
    dir.join(format!("world/players/data/{id}.dat"))
}

async fn check(kind: Kind, expected: [(Step, Outcome); 3]) -> Result {
    for (step, expected) in expected {
        for saved in [false, true] {
            let found = interrupted(kind, step, saved).await?;
            assert_eq!(found, expected, "{kind:?} at {step:?}, saved: {saved}");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_interrupted_placement_is_paid_and_stands_or_never_happened() -> Result {
    check(
        Kind::Place,
        [
            (Step::Begun, outcome(0, 2, &[])),
            (Step::World, outcome(0, 2, &[])),
            (Step::Paid, outcome(1, 1, &[SPOT, EAST])),
        ],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_interrupted_removal_returns_the_piece_or_the_item() -> Result {
    check(
        Kind::Remove,
        [
            (Step::Begun, outcome(1, 1, &[SPOT, EAST])),
            (Step::World, outcome(1, 1, &[SPOT, EAST])),
            (Step::Paid, outcome(0, 2, &[])),
        ],
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_checkpoint_between_the_steps_of_a_change_holds_the_piece_or_the_item() -> Result {
    let stands = || outcome(1, 1, &[SPOT, EAST]);
    let gone = || outcome(0, 2, &[]);
    for (kind, step, expected) in [
        (Kind::Place, Step::World, gone()),
        (Kind::Place, Step::Paid, stands()),
        (Kind::Remove, Step::World, stands()),
        (Kind::Remove, Step::Paid, gone()),
    ] {
        let live = tempfile::tempdir()?;
        let world = Fixture::start(live.path()).await?;
        give(&world.engine, &world.owner, 2)?;
        let place = matches!(kind, Kind::Place);
        if !place {
            world.place().await??;
        }
        *lock(&runtime(&world.engine)?.stop_at) = Some(step);
        let result = if place {
            world.place().await?.map(|_| ())
        } else {
            world.change(FurnitureRuntime::remove).await?
        };
        assert_eq!(result, Err(Refusal::Gone), "{kind:?} ran past {step:?}");
        // A process that was killed earlier left half a player file.
        let half = player_file(live.path(), &world.owner).with_extension("dat.new");
        fs::write(&half, b"half a player")?;
        let left = restored(&world.engine, live.path()).await?;
        assert!(!half.exists());
        assert!(
            !player_file(left.path(), &world.owner)
                .with_extension("dat.new")
                .exists()
        );
        assert_eq!(
            restart(left.path()).await?,
            expected,
            "{kind:?} at {step:?}"
        );
        world.engine.shutdown().await?;
    }
    Ok(())
}

/// The records list freed cells until the terrain without their barriers is
/// saved. A checkpoint saves that terrain, so its records need no list.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_checkpoint_beside_the_game_saves_the_records_with_the_terrain() -> Result {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    give(&world.engine, &world.owner, 1)?;
    world.place().await??;
    world.change(FurnitureRuntime::remove).await??;
    let shared = runtime(&world.engine)?;
    assert!(lock(&shared.state).freed.contains_key(&SPOT));
    let left = restored(&world.engine, live.path()).await?;
    assert!(lock(&shared.state).freed.is_empty());
    let name = shared.path.file_name().ok_or("no name")?;
    assert_eq!(
        fs::read(left.path().join("world").join(name))?,
        fs::read(&shared.path)?
    );
    drop(shared);
    assert_eq!(restart(left.path()).await?, outcome(0, 1, &[]));
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_removal_requested_during_settling_waits_for_the_saved_piece() -> Result {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    give(&world.engine, &world.owner, 1)?;
    world.place().await??;
    let shared = runtime(&world.engine)?;
    let actor = *lock(&shared.state)
        .actors
        .values()
        .next()
        .ok_or("no actor")?;
    let player = Arc::clone(world.owner.player());
    let background = world
        .engine
        .storage
        .upgrade()
        .and_then(|storage| storage.background())
        .ok_or("no world writer")?;
    let mut draft = background.draft()?;
    let server = Arc::clone(&world.engine.server);
    let records = world.engine.records();
    let receipt = world.engine.commands().try_enqueue(move |_| {
        let removal = records.save(&server, || {
            // Start the competing change inside the real save barrier and
            // wait for its first attempt to acquire the furniture lock.
            let (send, attempted) = std::sync::mpsc::channel();
            let removal = server.runtime.spawn_blocking(move || {
                let blocked = matches!(
                    shared.changes.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                );
                let _ = send.send(blocked);
                shared.remove(&player, actor)
            });
            let budget = Duration::from_secs(60);
            if !attempted
                .recv_timeout(budget)
                .map_err(|error| error.to_string())?
            {
                return Err("a removal could change a checkpoint in progress".into());
            }
            background
                .settle(&mut draft, crate::checkpoint::SETTLE_LIMIT, budget)
                .map_err(|error| error.to_string())?;
            Ok(removal)
        });
        (removal, background, draft)
    })?;
    let (removal, background, draft) = receipt.wait().await?.1;
    removal?.await??;
    assert_eq!(world.benches(), 1);
    assert!(world.engine.placed_furniture().is_empty());
    let SaveOutcome::Saved { digest, .. } = background.seal(draft)? else {
        return Err("nothing saved".into());
    };
    let left = tempfile::tempdir()?;
    copy(
        &live.path().join("world/.atoll/checkpoints").join(digest),
        &left.path().join("world"),
    )?;
    assert_eq!(restart(left.path()).await?, outcome(1, 0, &[SPOT, EAST]));
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_interrupted_turn_is_completed() -> Result {
    for step in [Step::Begun, Step::World] {
        for saved in [false, true] {
            let found = interrupted(Kind::Turn, step, saved).await?;
            assert_eq!(
                found,
                outcome(1, 1, &[SPOT, NORTH]),
                "{step:?}, saved: {saved}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn completed_changes_survive_a_stop_before_the_terrain_is_saved() -> Result {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    give(&world.engine, &world.owner, 2)?;
    world.engine.checkpoint().await?;
    world.place().await??;
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    assert_eq!(
        restart(left.path()).await?,
        outcome(1, 1, &[SPOT, EAST]),
        "placed"
    );
    // Now the saved terrain has the barriers, and the removal does not.
    world.engine.checkpoint().await?;
    world.change(FurnitureRuntime::remove).await??;
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    assert_eq!(restart(left.path()).await?, outcome(0, 2, &[]), "removed");
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn pieces_stand_on_blocks_and_slabs_and_belong_to_their_owner() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let (engine, owner) = (&world.engine, &world.owner);
    let shared = runtime(engine)?;
    give(engine, owner, 3)?;

    // A player faces south at first, and the piece faces the player.
    let first = world.place().await??;
    assert_eq!(world.solid().await?, [SPOT, EAST]);
    assert_eq!(world.place().await?, Err(Refusal::Room), "stacked");
    assert_eq!(world.benches(), 2);
    // Nothing else writes into the cells of a piece.
    let refused = on_tick(engine, |world| {
        world.set_block_state(
            &position(SPOT),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.get_block_state(&position(SPOT)).id
    })
    .await?;
    assert_eq!(refused, Block::BARRIER.default_state.id);
    assert!(shared.blocks_step([3.5, 11., 8.5], [3.9, 11., 8.5]));
    assert!(!shared.blocks_step([3.5, 11., 8.5], [3.6, 11., 8.5]));

    // On a slab the same piece is half a block lower than its cell.
    on_tick(engine, |world| {
        let slab = Block::STONE_SLAB.default_state.id;
        world.set_block_state(
            &BlockPos::new(8, FLOOR + 1, 8),
            slab,
            BlockFlags::NOTIFY_ALL,
        );
    })
    .await?;
    let low = place(engine, owner.player(), BlockPos::new(8, FLOOR + 1, 8)).await??;
    let placed = engine.placed_furniture();
    let find = |id| placed.iter().find(|p| p.id == id).ok_or("missing piece");
    assert_eq!(find(first)?.origin(), [4.5, 11., 8.5]);
    assert_eq!(find(low)?.origin(), [8.5, 11.5, 8.5]);
    assert_eq!(find(low)?.cell, [8, FLOOR + 2, 8]);
    assert_eq!((find(low)?.revision, find(low)?.turn), (3, 0.));

    // Someone who may not break blocks cannot take or turn it.
    let guest = join(engine, "Guest").await?;
    guest.set_gamemode(GameMode::Adventure)?;
    owner.set_gamemode(GameMode::Adventure)?;
    let actor = |piece| {
        lock(&shared.state)
            .actors
            .get(&piece)
            .copied()
            .ok_or("no actor")
    };
    let run = |player: &SimulatedPlayer, actor, change: Change| {
        let (shared, player) = (Arc::clone(&shared), Arc::clone(player.player()));
        tokio::task::spawn_blocking(move || change(&shared, &player, actor))
    };
    let changes: [Change; 2] = [FurnitureRuntime::remove, FurnitureRuntime::turn];
    for change in changes {
        let result = run(&guest, actor(first)?, change).await?;
        assert_eq!(result, Err(Refusal::Owner));
    }
    // A turn needs free cells in the new direction.
    on_tick(engine, |world| {
        world.set_block_state(
            &position(NORTH),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
    })
    .await?;
    // Nor may the owner fill more blocks with it than they may place.
    let result = run(owner, actor(first)?, FurnitureRuntime::turn).await?;
    assert_eq!(result, Err(Refusal::Build));
    owner.set_gamemode(GameMode::Survival)?;
    let result = run(owner, actor(first)?, FurnitureRuntime::turn).await?;
    assert_eq!(result, Err(Refusal::Room));
    on_tick(engine, |world| {
        world.set_block_state(&position(NORTH), BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
    })
    .await?;
    run(owner, actor(first)?, FurnitureRuntime::turn).await??;
    assert_eq!(world.solid().await?, [NORTH, SPOT]);

    // A full inventory keeps the piece.
    let filler = ItemStack::new(64, &pumpkin_data::item::Item::DIRT);
    let kept = {
        let inventory = owner.player().inventory();
        let mut slots = inventory.main_inventory.write().map_err(|_| "inventory")?;
        std::mem::replace(&mut *slots, std::array::from_fn(|_| filler.clone()))
    };
    let result = run(owner, actor(first)?, FurnitureRuntime::remove).await?;
    assert_eq!(result, Err(Refusal::Inventory));
    *owner
        .player()
        .inventory()
        .main_inventory
        .write()
        .map_err(|_| "inventory")? = kept;

    // Two clicks at once give one item.
    let target = actor(first)?;
    let (one, two) = tokio::join!(
        run(owner, target, FurnitureRuntime::remove),
        run(owner, target, FurnitureRuntime::remove)
    );
    let results = [one?, two?];
    assert!(results.contains(&Ok(())) && results.contains(&Err(Refusal::Gone)));
    assert_eq!(world.benches(), 2);
    assert!(world.solid().await?.is_empty());
    run(owner, actor(low)?, FurnitureRuntime::turn).await??;
    let turned = engine.placed_furniture();
    assert_eq!(turned.len(), 1);
    assert_eq!((turned[0].id, turned[0].turn), (low, 90.));

    // The records of a clean stop have no cells left to free.
    world.engine.shutdown().await?;
    let mut files = vec![dir.path().to_path_buf()];
    let mut found = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(fs::read_dir(path)?.flatten().map(|entry| entry.path()));
        } else if path.ends_with(RECORDS) {
            let records: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
            assert_eq!(records["freed"], json!([]));
            assert_eq!(records["pieces"].as_array().map(Vec::len), Some(1));
            found += 1;
        }
    }
    assert!(found > 0, "no record file");

    // The piece on the slab comes back as it was, and to its owner.
    let world = Fixture::start(dir.path()).await?;
    assert_eq!(world.engine.placed_furniture(), turned);
    let barrier = Some(Block::BARRIER.default_state.id.as_u16());
    for cell in &turned[0].cells {
        assert_eq!(world.engine.loaded_block_state(*cell), barrier);
    }
    world.change(FurnitureRuntime::remove).await??;
    assert_eq!(world.benches(), 3);
    world.engine.shutdown().await?;
    Ok(())
}

/// Every cell that is solid without a block can be clicked and given back,
/// whatever the release and the engine have left for the piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_piece_without_a_model_an_item_or_an_actor_can_still_be_removed() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 2)?;

    // No actor is left for a new piece: nobody pays for it.
    let actors = engine.actors();
    let filler = || -> Result<ActorSpec> {
        let node = RigNode {
            id: "filler".into(),
            parent: None,
            pivot: [0.; 3],
            rotation: [0.; 3],
            display: None,
        };
        let rig = Rig::new(RuntimeRig { nodes: vec![node] })?;
        Ok(ActorSpec::new(Arc::new(rig), Vec::new(), [900., 80., 900.]))
    };
    let mut fillers = Vec::new();
    let full = loop {
        match actors.spawn(filler()?) {
            Ok(id) => fillers.push(id),
            Err(error) => break error,
        }
    };
    assert!(matches!(full, ActorError::Full));
    assert_eq!(world.place().await?, Err(Refusal::Full));
    assert!(engine.placed_furniture().is_empty() && world.solid().await?.is_empty());
    assert_eq!(world.benches(), 2);
    // A piece that has lost its actor gets one as soon as there is room. An
    // actor gives up its place at the next tick.
    let freed = async || -> Result {
        for _ in 0..2 {
            on_tick(engine, |_| ()).await?;
        }
        Ok(())
    };
    actors.remove(fillers.pop().ok_or("no filler")?);
    freed().await?;
    let id = world.place().await??;
    let shared = runtime(engine)?;
    let piece = engine.placed_furniture().remove(0);
    shared.hide(id);
    freed().await?;
    fillers.push(actors.spawn(filler()?)?);
    assert!(shared.show(&piece).is_err());
    for actor in fillers {
        actors.remove(actor);
    }
    let state = Arc::clone(&shared);
    until(engine, "the piece shown again", &[], move |_| {
        lock(&state.state).actors.contains_key(&id)
    })
    .await?;
    world.engine.shutdown().await?;

    // The next release has neither the kind nor its item.
    let world = Fixture::with(dir.path(), FurnitureContent::default(), None).await?;
    world
        .owner
        .player()
        .permission_lvl
        .store(PermissionLvl::Zero);
    assert_eq!(
        world.change(FurnitureRuntime::remove).await?,
        Err(Refusal::Item)
    );
    assert_eq!(world.solid().await?, [SPOT, EAST]);
    world
        .owner
        .player()
        .permission_lvl
        .store(PermissionLvl::Four);
    world.change(FurnitureRuntime::remove).await??;
    assert!(world.engine.placed_furniture().is_empty());
    assert!(world.solid().await?.is_empty());
    assert_eq!(world.benches(), 1, "the old item stays in the inventory");
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn death_screen_refuses_rewards_and_keeps_the_piece() -> Result {
    use crate::items::{GivenStack, ItemError};
    let dir = tempfile::tempdir()?;
    let f = Fixture::start(dir.path()).await?;
    give(&f.engine, &f.owner, 1)?;
    let piece = f.place().await??;
    let player = f.owner.player();
    let who = player.gameprofile.id;
    player.kill();
    assert!(player.living_entity.is_dead_or_dying());
    let item = id(1)?;
    let kit = [GivenStack {
        item,
        count: 1,
        slot: None,
        worn: None,
    }];
    assert!(matches!(
        f.engine.give_item(who, item, 1).await,
        Err(ItemError::Unavailable)
    ));
    assert_eq!(
        f.engine.item_giver().give_all(who, &kit).await,
        Err(ItemError::Unavailable)
    );
    let removal = f
        .engine
        .remove_furniture(FurnitureTarget::Piece(piece))
        .ok_or("no furniture")?
        .await?;
    assert_eq!((removal.kept, removal.returned, f.benches()), (1, 0, 0));
    assert_eq!(f.solid().await?, [SPOT, EAST]);
    f.owner.disconnect().await?;
    f.engine.shutdown().await?;
    Ok(())
}

/// Staff remove by ID or by kind. The owner has the item back if they are here.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn staff_remove_pieces_without_a_click() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 2)?;
    let mut before = engine.furniture_changes().ok_or("no furniture")?;
    let one = world.place().await??;
    place(engine, world.owner.player(), BlockPos::new(8, FLOOR, 8)).await??;
    let clear = async |target| -> Result<FurnitureRemoval> {
        Ok(engine
            .remove_furniture(target)
            .ok_or("no furniture")?
            .await?)
    };
    let removal = |removed, returned| FurnitureRemoval {
        removed,
        returned,
        kept: 0,
    };
    let mut changed = |engine: &RunningEngine| {
        let last = std::mem::replace(&mut before, engine.furniture_changes().unwrap_or(0));
        before > last
    };
    assert!(changed(engine));
    let nobody = FurnitureTarget::Piece(Uuid::new_v4());
    assert_eq!(clear(nobody).await?, removal(0, 0));
    assert!(!changed(engine));
    assert_eq!(clear(FurnitureTarget::Piece(one)).await?, removal(1, 1));
    assert!(changed(engine));
    assert_eq!((world.benches(), world.solid().await?.len()), (1, 2));

    world.owner.disconnect().await?;
    let kind = id(2)?;
    assert!(engine.has_furniture_kind(kind) && !engine.has_furniture_kind(id(1)?));
    assert_eq!(clear(FurnitureTarget::Kind(kind)).await?, removal(1, 0));
    assert!(engine.placed_furniture().is_empty());
    assert!(world.solid().await?.is_empty());
    let owner = join(engine, "Owner").await?;
    assert_eq!(count(&owner), 1, "nobody was here to take the item");
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn failed_discard_keeps_records_and_collision() -> Result {
    let dir = tempfile::tempdir()?;
    let f = Fixture::start(dir.path()).await?;
    give(&f.engine, &f.owner, 1)?;
    let piece = f.place().await??;
    f.owner.disconnect().await?;
    let path = runtime(&f.engine)?.path.clone();
    let backup = path.with_extension("bak");
    fs::rename(&path, &backup)?;
    fs::create_dir(&path)?;
    let result = f
        .engine
        .remove_furniture(FurnitureTarget::Piece(piece))
        .ok_or("no furniture")?
        .await?;
    fs::remove_dir(&path)?;
    fs::rename(backup, &path)?;
    assert_eq!((result.kept, result.removed), (1, 0));
    assert_eq!(f.engine.placed_furniture().len(), 1);
    assert_eq!(f.engine.actors().list().len(), 1);
    assert_eq!(f.solid().await?, [SPOT, EAST]);
    f.engine.shutdown().await?;
    assert!(store::load(&path)?.pieces.contains_key(&piece));
    Ok(())
}

/// The protected spawn ends beside the piece. Its owner is no operator, so the
/// turn would fill a cell in which they may not place a block.
/// Whatever the owner cannot carry stays a piece. On the ground it would belong
/// to anybody, and a stop would lose it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_piece_stays_while_its_owner_has_no_room_for_the_item() -> Result {
    let dir = tempfile::tempdir()?;
    let nether = EngineConfig {
        nether: true,
        ..config(dir.path())
    };
    let world = Fixture::run(nether, content()?, Some(items()?)).await?;
    let engine = &world.engine;
    let shared = runtime(engine)?;
    give(engine, &world.owner, 1)?;
    let piece = world.place().await??;
    let fill = |player: &SimulatedPlayer, stack: ItemStack| -> Result {
        let inventory = player.player().inventory();
        let mut slots = inventory.main_inventory.write().map_err(|_| "inventory")?;
        slots.fill(stack);
        Ok(())
    };
    let clear = async || -> Result<FurnitureRemoval> {
        Ok(engine
            .remove_furniture(FurnitureTarget::Kind(id(2)?))
            .ok_or("no furniture")?
            .await?)
    };
    let kept = FurnitureRemoval {
        kept: 1,
        ..FurnitureRemoval::default()
    };
    let stands = async |player: &SimulatedPlayer| -> Result {
        let pieces = engine.placed_furniture();
        assert_eq!(
            (pieces[0].id, &pieces[0].stage),
            (piece, &FurnitureStage::Ready)
        );
        assert_eq!(engine.actors().list().len(), 1);
        assert_eq!(world.solid().await?, [SPOT, EAST]);
        assert_eq!(count(player), 0);
        Ok(())
    };
    let dirt = ItemStack::new(64, &pumpkin_data::item::Item::DIRT);
    fill(&world.owner, dirt.clone())?;
    assert_eq!(clear().await?, kept);
    stands(&world.owner).await?;

    // The last slot is filled while the removal is under way.
    let record = engine.placed_furniture().remove(0);
    let (late, player) = (Arc::clone(&shared), Arc::clone(world.owner.player()));
    let removal = tokio::task::spawn_blocking(move || {
        let _changes = late.begin()?;
        let (world, server) = late.place_of_change()?;
        let stack = late.stack(&record);
        late.give_back(&world, &server, &player, record, stack)
    });
    assert_eq!(removal.await?, Err(Refusal::Inventory));
    stands(&world.owner).await?;

    // An owner in another dimension gets the item there.
    world.owner.disconnect().await?;
    let worlds = engine.server.worlds.load_full();
    let away = worlds
        .iter()
        .find(|world| world.dimension == pumpkin_data::dimension::Dimension::THE_NETHER)
        .ok_or("no nether")?;
    let at = Vector3::new(6.5, f64::from(FLOOR + 1), 10.5);
    let owner = engine
        .server
        .spawn_simulated_player_with_persistence(away, "Owner", at, GameMode::Survival, true)
        .await?;
    fill(&owner, dirt)?;
    assert_eq!(clear().await?, kept);
    stands(&owner).await?;
    // The same coordinates there are not in reach of a piece here.
    fill(&owner, ItemStack::EMPTY.clone())?;
    give(engine, &owner, 1)?;
    let record = engine.placed_furniture().remove(0);
    let spot = BlockPos::new(8, FLOOR, 8);
    assert_eq!(
        place(engine, owner.player(), spot).await?,
        Err(Refusal::Reach)
    );
    let player = Arc::clone(owner.player());
    let sat = tokio::task::spawn_blocking(move || shared.sit(&player, &record, ABOVE));
    assert_eq!(sat.await?, Err(Refusal::Reach));
    fill(&owner, ItemStack::EMPTY.clone())?;
    let returned = clear().await?;
    assert_eq!(
        (returned.removed, returned.returned, returned.kept),
        (1, 1, 0)
    );
    assert_eq!(count(&owner), 1);
    assert!(engine.placed_furniture().is_empty() && world.solid().await?.is_empty());
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_turn_into_the_protected_spawn_is_refused_to_the_owner() -> Result {
    refused_turn(Rotation::Cardinal).await?;
    // The first step to the side changes no cell, but the model reaches over.
    refused_turn(Rotation::SixteenWay).await
}

async fn refused_turn(rotation: Rotation) -> Result {
    let dir = tempfile::tempdir()?;
    let mut content = content()?;
    for kind in content.kinds.values_mut() {
        kind.shape.rotation = rotation;
    }
    let world = Fixture::with(dir.path(), content, Some(items()?)).await?;
    let engine = &world.engine;
    let level = Arc::clone(&engine.server.worlds.load()[0]);
    give(engine, &world.owner, 1)?;
    let player = world.owner.player();
    let protected = |level: &World, cell| level.is_in_spawn_protection(player, &position(cell));
    let operator = player.permission_lvl.swap(PermissionLvl::Zero);
    // Walk south from the spawn to the first row outside of it.
    let row = (0..64)
        .find(|z| !protected(&level, [4, FLOOR + 1, *z]))
        .ok_or("no border of the protected spawn")?;
    let spot = [4, FLOOR + 1, row];
    assert!(row > 0 && protected(&level, [4, FLOOR + 1, row - 1]));
    player.permission_lvl.store(operator);
    // Owned by the player, whoever let them place it there.
    let shared = runtime(engine)?;
    let active = shared.content();
    let (&definition, kind) = active.kinds.iter().next().ok_or("no kind")?;
    let piece = FurnitureRecord {
        id: Uuid::new_v4(),
        definition,
        revision: kind.revision,
        model: kind.shape.model.hash.clone(),
        item: kind.item,
        owner: player.gameprofile.id,
        cell: spot,
        height: f64::from(spot[1]),
        turn: 0.,
        cells: absolute(kind.shape.cells(0.), spot),
        stage: FurnitureStage::Ready,
    };
    shared.put(&piece);
    shared.claim(piece.id, &piece.cells);
    shared.show(&piece)?;
    player.permission_lvl.store(PermissionLvl::Zero);
    let turned = world.change(FurnitureRuntime::turn).await?;
    assert_eq!(turned, Err(Refusal::Build));
    assert_eq!(engine.placed_furniture(), [piece]);
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn distant_furniture_does_not_delay_or_expand_the_loaded_chunk_pass() -> Result {
    let dir = tempfile::tempdir()?;
    let f = Fixture::start(dir.path()).await?;
    let runtime = runtime(&f.engine)?;
    {
        let _changes = runtime.begin()?;
        let (world, _) = runtime.place_of_change()?;
        let mut state = lock(&runtime.state);
        state.waiting.extend((10_000..12_000).map(|x| (x, 0)));
        state.waiting.insert((0, 0));
        drop(state);
        assert_eq!(runtime.comparison_candidates(&world), [(0, 0)]);
    }
    let active = Arc::clone(&runtime);
    until(&f.engine, "loaded chunk compared", &[], move |_| {
        !lock(&active.state).waiting.contains(&(0, 0))
    })
    .await?;
    assert_eq!(lock(&runtime.state).waiting.len(), 2_000);
    f.engine.shutdown().await?;
    Ok(())
}

/// Removed pieces leave cells behind that the records name until the terrain
/// is saved. That list stays short, and what left it is free in saved terrain.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_list_of_freed_cells_stays_short_while_the_server_runs() -> Result {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    let engine = &world.engine;
    let shared = runtime(engine)?;
    give(engine, &world.owner, 1)?;
    let waiting = |shared: &FurnitureRuntime| lock(&shared.state).unsaved_terrain().count();
    let around = async |x, z| -> Result {
        place(engine, world.owner.player(), BlockPos::new(x, FLOOR, z)).await??;
        world.change(FurnitureRuntime::remove).await??;
        Ok(())
    };
    // The saved terrain has the barriers of the first piece.
    world.place().await??;
    engine.checkpoint().await?;
    world.change(FurnitureRuntime::remove).await??;
    assert!(lock(&shared.state).freed.contains_key(&SPOT));
    for x in [2, 7, 9] {
        for z in 7..=12 {
            around(x, z).await?;
        }
    }
    let short = Arc::clone(&shared);
    until(engine, "terrain saved", &[], move |_| {
        waiting(&short) < SAVE_FREED && !lock(&short.state).freed.contains_key(&SPOT)
    })
    .await?;
    // Hold back further saves. How many ran until here depends on the machine.
    let held = Arc::clone(&shared);
    until(engine, "no save running", &[], move |_| {
        !held.settling.swap(true, Ordering::AcqRel)
    })
    .await?;
    // The next change writes the shorter list and frees two new cells.
    let earlier = lock(&shared.state).freed.len();
    assert!(earlier < SAVE_FREED);
    around(4, 9).await?;
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    let listed = store::load(&shared.path)?.freed;
    assert!(!listed.contains(&SPOT));
    assert!(listed.contains(&[4, FLOOR + 1, 9]), "{listed:?}");
    assert!(listed.contains(&[5, FLOOR + 1, 9]), "{listed:?}");
    assert_eq!(listed.len(), earlier + 2, "{listed:?}");
    assert_eq!(restart(left.path()).await?, outcome(0, 1, &[]));

    // While the terrain cannot be saved, no change makes the list longer.
    for x in 0..MAX_FREED as i32 {
        lock(&shared.state).settle([1000 + x, FLOOR, 0]);
    }
    assert_eq!(world.place().await?, Err(Refusal::Storage));
    shared.settling.store(false, Ordering::Release);
    let short = Arc::clone(&shared);
    until(engine, "list shorter", &[], move |_| {
        waiting(&short) < SAVE_FREED
    })
    .await?;
    world.place().await??;
    world.engine.shutdown().await?;
    Ok(())
}

/// A quick reconnect: the player leaves while the removal waits for the lock on
/// player saves. Their file must not be written again after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_player_who_left_during_a_removal_leaves_the_piece_standing() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 2)?;
    world.place().await??;

    let writes = engine.server.player_data_storage.writes.lock().await;
    let removal = world.change(FurnitureRuntime::remove);
    let leave = async {
        let stage = |engine: &RunningEngine| engine.placed_furniture().remove(0).stage;
        while !matches!(stage(engine), FurnitureStage::Removing { .. }) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        world.owner.disconnect().await?;
        drop(writes);
        Result::Ok(())
    };
    let (removed, left) = tokio::join!(removal, leave);
    left?;
    assert_eq!(removed?, Err(Refusal::Gone));
    assert_eq!(engine.placed_furniture()[0].stage, FurnitureStage::Ready);
    assert_eq!(world.solid().await?, [SPOT, EAST]);

    // The next connection has what the last one left with, and can remove.
    let owner = join(engine, "Owner").await?;
    assert_eq!(count(&owner), 1);
    let world = Fixture {
        owner,
        engine: world.engine,
    };
    world.change(FurnitureRuntime::remove).await??;
    assert_eq!(world.benches(), 2);
    assert!(world.solid().await?.is_empty());
    world.engine.shutdown().await?;
    Ok(())
}

/// The player cannot be saved for a while. Until it is certain who has the item,
/// the piece keeps its cells, so that no block is built into it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_change_whose_player_cannot_be_saved_keeps_the_cells_until_it_is_certain() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 2)?;
    world.place().await??;
    let file = player_file(dir.path(), &world.owner);
    let aside = file.with_extension("aside");
    let breaks = || -> Result {
        fs::rename(&file, &aside)?;
        // A folder in its place cannot be opened as a file.
        Ok(fs::create_dir(&file)?)
    };
    let repair = || -> Result {
        fs::remove_dir(&file)?;
        Ok(fs::rename(&aside, &file)?)
    };
    let shared = runtime(engine)?;
    let settled = async || {
        let shared = Arc::clone(&shared);
        until(engine, "change settled", &[], move |_| {
            let state = lock(&shared.state);
            let mut pieces = state.pieces.values();
            state.unsaved.is_empty() && pieces.all(|piece| piece.stage == FurnitureStage::Ready)
        })
        .await
    };

    breaks()?;
    world.change(FurnitureRuntime::remove).await??;
    for _ in 0..3 * RETRY {
        on_tick(engine, |_| ()).await?;
    }
    let stage = |engine: &RunningEngine| engine.placed_furniture().remove(0).stage;
    assert!(matches!(stage(engine), FurnitureStage::Removing { .. }));
    assert_eq!(world.solid().await?, [SPOT, EAST]);
    assert_eq!(world.benches(), 2);
    // One saved player names one change, so the next one waits.
    assert_eq!(world.place().await?, Err(Refusal::Storage));
    repair()?;
    settled().await?;
    assert!(engine.placed_furniture().is_empty() && world.solid().await?.is_empty());
    assert_eq!(world.benches(), 2);

    world.place().await??;
    world.change(FurnitureRuntime::remove).await??;
    breaks()?;
    world.place().await??;
    assert!(matches!(stage(engine), FurnitureStage::Placing { .. }));
    assert_eq!(world.solid().await?, [SPOT, EAST]);
    repair()?;
    settled().await?;
    assert_eq!(stage(engine), FurnitureStage::Ready);
    assert_eq!(world.solid().await?, [SPOT, EAST]);
    assert_eq!(world.benches(), 1);
    world.engine.shutdown().await?;
    Ok(())
}

/// A damaged player file says neither that the item was taken nor that it was
/// not. The change waits until somebody repairs the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_unreadable_player_decides_nothing() -> Result {
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    give(&world.engine, &world.owner, 2)?;
    world.place().await??;
    world.engine.checkpoint().await?;
    *lock(&runtime(&world.engine)?.stop_at) = Some(Step::Paid);
    let removed = world.change(FurnitureRuntime::remove).await?;
    assert_eq!(removed, Err(Refusal::Gone));
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    let file = player_file(left.path(), &world.owner);
    world.engine.shutdown().await?;

    let intact = fs::read(&file)?;
    fs::write(&file, &intact[..intact.len() / 2])?;
    // Nobody joins, and the second start finds the change as the first did.
    for _ in 0..2 {
        let engine = Engine::start(config(left.path())).await?;
        engine.install_furniture(content()?, Arc::new(|_| {}))?;
        let stage = engine.placed_furniture().remove(0).stage;
        assert!(matches!(stage, FurnitureStage::Removing { .. }));
        assert_eq!(engine.actors().list().len(), 1);
        engine.shutdown().await?;
    }
    fs::write(&file, intact)?;
    assert_eq!(restart(left.path()).await?, outcome(0, 2, &[]));
    Ok(())
}

/// The player drops the item while the placement waits for the lock on player
/// saves. The piece stands by then and goes away again.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_item_that_left_the_hand_after_the_click_places_nothing() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 1)?;
    let writes = engine.server.player_data_storage.writes.lock().await;
    let drop_item = async {
        while world.solid().await? != [SPOT, EAST] {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let inventory = world.owner.player().inventory();
        let held = usize::from(inventory.get_selected_slot());
        let mut slots = inventory.main_inventory.write().map_err(|_| "inventory")?;
        let dropped = std::mem::replace(&mut slots[held], ItemStack::EMPTY.clone());
        drop((slots, writes));
        Result::Ok(dropped)
    };
    let (placed, dropped) = tokio::join!(world.place(), drop_item);
    assert_eq!(dropped?.item_count, 1);
    assert_eq!(placed?, Err(Refusal::Hand));
    assert!(engine.placed_furniture().is_empty() && world.solid().await?.is_empty());
    assert!(engine.actors().list().is_empty());
    world.engine.shutdown().await?;
    Ok(())
}

/// Vehicles in the world. The actors of pieces are not entities of the world.
/// The client reports one press of the use key more than once, and the reports
/// can fall on both sides of a tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_press_turns_a_piece_once() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    let shared = runtime(engine)?;
    give(engine, &world.owner, 1)?;
    let id = world.place().await??;
    let player = world.owner.player();
    player.get_entity().set_sneaking(true);
    let press = |tick| -> Result {
        let actor = *lock(&shared.state).actors.get(&id).ok_or("no actor")?;
        shared.clicked(&HitboxEvent::Hit(ActorHit {
            tick,
            player: PlayerId(player.gameprofile.id),
            hitbox: HitboxId { actor, index: 0 },
            action: Interaction::Use,
            distance: 3.,
            ray: [[4.5, 12.6, 11.5], [4.5, 11.5, 9.]],
        }));
        Ok(())
    };
    let turned = async |turn: f64| -> Result {
        let shared = Arc::clone(&shared);
        until(engine, "piece turned", &[], move |_| {
            let idle = lock(&shared.turns).idle();
            let piece = lock(&shared.state).pieces.get(&id).cloned();
            idle && piece.is_some_and(|p| p.turn == turn && p.stage == FurnitureStage::Ready)
        })
        .await
    };
    press(100)?;
    press(101)?;
    turned(90.).await?;
    // Late reports of the same press find the turned piece.
    press(104)?;
    turned(90.).await?;
    press(105)?;
    turned(180.).await?;
    world.engine.shutdown().await?;
    Ok(())
}

fn vehicles(world: &Arc<World>) -> usize {
    let entities = world.entities.load();
    entities
        .iter()
        .filter(|entity| {
            entity.get_entity().entity_type.id == pumpkin_data::entity::EntityType::ITEM_DISPLAY.id
        })
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_seat_takes_one_player_after_the_other_and_nobody_is_left_behind() -> Result {
    const SNEAK: i8 = 0x20;
    let live = tempfile::tempdir()?;
    let world = Fixture::start(live.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 1)?;
    world.place().await??;
    let shared = runtime(engine)?;
    let guest = join(engine, "Guest").await?;
    let piece = engine.placed_furniture().remove(0);
    let sit = |player: &SimulatedPlayer| {
        let (shared, player) = (Arc::clone(&shared), Arc::clone(player.player()));
        let piece = piece.clone();
        tokio::task::spawn_blocking(move || shared.sit(&player, &piece, ABOVE))
    };
    let rides = |player: &SimulatedPlayer| player.player().get_entity().has_vehicle();
    let ground = world.owner.player().position();

    sit(&world.owner).await??;
    assert!(rides(&world.owner));
    let seated = world.owner.player().position();
    assert!((seated.x - 4.5).abs() < 0.01 && (seated.z - 8.5).abs() < 0.01);
    assert_eq!(sit(&guest).await?, Err(Refusal::Taken));
    let seat = Arc::clone(&lock(&shared.state).seats[&piece.id][0]);
    assert!(!rides(&guest));

    // A seat edit neither rewrites a placement nor moves its current rider.
    let actor = lock(&shared.state).actors[&piece.id];
    let mut next = content()?;
    next.kinds.get_mut(&id(2)?).ok_or("no kind")?.shape.seats[0].position[1] = 0.75;
    let mut switch = engine.switch_furniture(next);
    {
        let _changing = shared.begin()?;
        assert!(switch.try_enter().is_none());
    }
    let update = Arc::new(Mutex::new(switch));
    until(engine, "seat update", &[], move |_| {
        let mut switch = lock(&update);
        let Some(apply) = switch.try_enter() else {
            return false;
        };
        apply();
        true
    })
    .await?;
    assert_eq!(lock(&shared.state).actors[&piece.id], actor);
    assert_eq!(engine.placed_furniture(), std::slice::from_ref(&piece));
    assert_eq!(world.owner.player().position(), seated);
    assert_eq!(sit(&guest).await?, Err(Refusal::Taken));

    // A stop while somebody sits leaves no vehicle in the saved world.
    engine.checkpoint().await?;
    let left = tempfile::tempdir()?;
    copy(live.path(), left.path())?;
    let level = Arc::clone(&engine.server.worlds.load()[0].level);
    let saved = level.get_entity_chunk(Vector2::new(0, 0)).await;
    let saved: Vec<String> = saved
        .data
        .lock()
        .map_err(|_| "entities")?
        .iter()
        .filter_map(|entity| entity.get_string("id").map(ToString::to_string))
        .collect();
    assert!(
        !saved.iter().any(|id| id.contains("item_display")),
        "{saved:?}"
    );

    world
        .owner
        .player()
        .apply_client_input(&engine.server, SNEAK);
    assert!(!rides(&world.owner));
    assert_eq!(world.owner.player().position(), ground);
    // Any other entity, here the seat, may not sit on it.
    assert!(seat.can_add_passenger(guest.player().as_ref()));
    assert!(!seat.can_add_passenger(seat.as_ref()));
    sit(&guest).await??;
    assert!(rides(&guest));
    assert!((guest.player().position().y - seated.y - 0.25).abs() < 0.01);
    until(engine, "one seat", &[], |world| vehicles(world) == 1).await?;

    // Removal puts the player who still sits there back on the ground.
    world.change(FurnitureRuntime::remove).await??;
    assert!(!rides(&guest));
    assert_eq!(guest.player().position(), ground);
    assert_eq!(vehicles(&engine.server.worlds.load()[0]), 0);
    world.engine.shutdown().await?;

    let world = Fixture::start(left.path()).await?;
    assert_eq!(world.engine.placed_furniture().len(), 1);
    assert_eq!(vehicles(&world.engine.server.worlds.load()[0]), 0);
    world.engine.shutdown().await?;
    Ok(())
}

/// Each limit names itself, and none of them takes the item.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_world_an_owner_and_a_chunk_hold_only_so_much() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    let shared = runtime(engine)?;
    give(engine, &world.owner, 2)?;
    let first = world.place().await??;
    let stand = engine.placed_furniture().remove(0);
    let me = world.owner.player().gameprofile.id;
    // The bench has two boxes. Records alone are enough to count.
    let fill = |count: usize, owner: Uuid, chunk: i32| {
        let mut state = lock(&shared.state);
        state.pieces.retain(|id, _| *id == first);
        for n in 0..count {
            let piece = FurnitureRecord {
                id: Uuid::new_v4(),
                owner,
                cell: [chunk * 16, 100, n as i32 * 16 * i32::from(chunk != 0)],
                ..stand.clone()
            };
            state.pieces.insert(piece.id, piece);
        }
    };
    let next = async || place(engine, world.owner.player(), BlockPos::new(8, FLOOR, 10)).await;
    let boxes = MAX_CHUNK_BOXES / 2;
    for (count, owner, chunk, refusal) in [
        (MAX_FURNITURE - 1, Uuid::nil(), 9, Refusal::Full),
        (MAX_OWNED - 1, me, 9, Refusal::Owned),
        (boxes - 1, Uuid::nil(), 0, Refusal::Chunk),
    ] {
        fill(count, owner, chunk);
        assert_eq!(next().await?, Err(refusal), "{count}");
        assert_eq!(world.benches(), 1);
    }
    // One piece less and there is room again.
    fill(boxes - 2, Uuid::nil(), 0);
    next().await??;
    assert_eq!(world.benches(), 0);
    fill(0, me, 0);
    world.engine.shutdown().await?;
    Ok(())
}

/// A click in creative reach may pass a wall, and a seat must not carry anybody
/// past one.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_wall_hides_a_piece_and_a_rider_who_leaves_stays_outside() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    give(engine, &world.owner, 1)?;
    let id = world.place().await??;
    let shared = runtime(engine)?;
    let actor = *lock(&shared.state).actors.get(&id).ok_or("no actor")?;
    let eye = [4.5, 12.6, 11.5];
    let ray = [eye, [4.5, 11.5, 9.]];
    let set = async |state: BlockStateId| {
        on_tick(engine, move |world| {
            for y in [FLOOR + 1, FLOOR + 2] {
                world.set_block_state(&BlockPos::new(4, y, 10), state, BlockFlags::NOTIFY_ALL);
            }
        })
        .await
    };
    // The barriers of the piece itself hide nothing.
    let through = [eye, [4.5, 11.5, 8.1]];
    assert!(shared.seen(actor, ray).is_ok() && shared.seen(actor, through).is_ok());
    set(Block::STONE.default_state.id).await?;
    assert_eq!(shared.seen(actor, ray), Err(Refusal::Blocked));
    set(BlockStateId::AIR).await?;

    // A box that reaches through a wall gives nobody the seat behind it.
    let piece = engine.placed_furniture().remove(0);
    let behind = [4.5, 11.5, 11.5];
    let through = async |piece: &FurnitureRecord| {
        let (shared, player) = (Arc::clone(&shared), Arc::clone(world.owner.player()));
        let piece = piece.clone();
        tokio::task::spawn_blocking(move || shared.sit(&player, &piece, behind)).await
    };
    set(Block::STONE.default_state.id).await?;
    assert_eq!(through(&piece).await?, Err(Refusal::Blocked));
    set(BlockStateId::AIR).await?;
    through(&piece).await??;
    let level = Arc::clone(&engine.server.worlds.load()[0]);
    shared.stand_up(&level, piece.id);

    // The rider leaves the server while they sit.
    let ground = world.owner.player().position();
    let piece = engine.placed_furniture().remove(0);
    let player = Arc::clone(world.owner.player());
    let sitting = Arc::clone(&shared);
    let sat = Arc::clone(&player);
    tokio::task::spawn_blocking(move || sitting.sit(&sat, &piece, ABOVE)).await??;
    assert_ne!(player.position(), ground);
    world.owner.disconnect().await?;
    let saved = engine
        .server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no saved player")?;
    let at: Vec<f64> = saved
        .get_list("Pos")
        .ok_or("no position")?
        .iter()
        .filter_map(|tag| tag.extract_double())
        .collect();
    assert_eq!(at, [ground.x, ground.y, ground.z]);
    world.engine.shutdown().await?;
    Ok(())
}

/// A piece comes back from a map as it was placed (MP-026).
#[test]
fn a_map_gives_back_every_direction_and_height() -> Result {
    let content = content()?;
    let (definition, mut kind) = content.kinds.into_iter().next().ok_or("no kind")?;
    kind.shape.display.translation = [0.25, 0.5, 0.];
    kind.shape.display.rotation = [0., 30., 10.];
    kind.shape.rotation = Rotation::Free;
    // At 45 degrees and the like the two quarter turns are equally near.
    for turn in [
        0., 15., 45., 90., 135., 180., 225., 270., 315., 337.5, 12.346,
    ] {
        let placed = FurnitureRecord {
            id: Uuid::new_v4(),
            definition,
            revision: kind.revision,
            model: kind.shape.model.hash.clone(),
            item: kind.item,
            owner: Uuid::nil(),
            cell: [-4, 64, 7],
            height: 63.5,
            turn,
            cells: absolute(kind.shape.cells(turn), [-4, 64, 7]),
            stage: FurnitureStage::Ready,
        };
        let transform = kind.transform(turn);
        // The map draws the model where the engine shows the placed piece.
        let rig = Rig::new(stand(&kind.rig, &kind.shape, turn))?;
        let still = Affine::trs([0.; 3], [0.; 3], [1.; 3]);
        let pose = rig.pose(still, Motion::Rest)?;
        let shown = pose.worlds().last().ok_or("no model")?;
        for (row, expected) in transform.iter().enumerate() {
            let [x, y, z] = shown.linear[row];
            for (value, expected) in [x, y, z, shown.translation[row]].iter().zip(expected) {
                assert!((value - f64::from(*expected)).abs() < 1e-5, "{turn}");
            }
        }
        let back = kind.from_map(placed.id, definition, placed.origin(), transform);
        assert_eq!(back, Some(placed));
    }
    // The model stands half a block above its floor and is turned around it.
    kind.shape.display = Default::default();
    let quarter = kind.transform(90.);
    let expected = [[0., 0., 1., 0.], [0., 1., 0., 0.5], [-1., 0., 0., 0.]];
    for (row, expected) in quarter.iter().flatten().zip(expected.iter().flatten()) {
        assert!((row - expected).abs() < 1e-6, "{quarter:?}");
    }
    // Neither a tilted model nor one between two blocks can be a piece.
    let mut tilted = quarter;
    tilted[1][1] = 0.5;
    let at = [0.5, 64., 0.5];
    assert_eq!(kind.from_map(Uuid::nil(), definition, at, tilted), None);
    assert_eq!(
        kind.from_map(Uuid::nil(), definition, [0.7, 64., 0.5], quarter),
        None
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_new_world_gets_the_pieces_of_its_map_once() -> Result {
    let dir = tempfile::tempdir()?;
    let start = async |content: FurnitureContent| -> Result<RunningEngine> {
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().into(),
            online_mode: false,
            port: 0,
            world: WorldKind::Flat,
            ..Distro::Survival.settings()
        })
        .await?;
        engine.install_furniture(content, Arc::new(|_| {}))?;
        Ok(engine)
    };
    let mut from_map = content()?;
    let (&definition, kind) = from_map.kinds.iter().next().ok_or("no kind")?;
    let piece = kind
        .from_map(
            Uuid::new_v4(),
            definition,
            [4.5, 11., 8.5],
            kind.transform(90.),
        )
        .ok_or("no piece")?;
    from_map.map = vec![piece.clone()];
    let engine = start(from_map.clone()).await?;
    assert_eq!(engine.placed_furniture(), std::slice::from_ref(&piece));
    assert_eq!(engine.actors().list().len(), 1);
    engine.checkpoint().await?;
    engine.shutdown().await?;
    // From now on the world's own records count. Every start reads the pieces
    // of the map again and names them anew.
    from_map.map[0].id = Uuid::new_v4();
    let engine = start(from_map.clone()).await?;
    assert_eq!(engine.placed_furniture(), std::slice::from_ref(&piece));
    let clear = engine.remove_furniture(FurnitureTarget::Piece(piece.id));
    assert_eq!(clear.ok_or("no furniture")?.await?.removed, 1);
    engine.shutdown().await?;
    let engine = start(from_map).await?;
    assert!(engine.placed_furniture().is_empty(), "came back");
    engine.shutdown().await?;
    Ok(())
}

/// Every match on a map shows the map's pieces, and a closed one leaves none.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn each_match_shows_the_pieces_of_its_map() -> Result {
    let dir = tempfile::tempdir()?;
    let engine = Engine::start(EngineConfig {
        data_dir: dir.path().into(),
        online_mode: false,
        port: 0,
        ..Distro::Arena.settings()
    })
    .await?;
    let mut from_map = content()?;
    let (&definition, kind) = from_map.kinds.iter().next().ok_or("no kind")?;
    let piece = kind.from_map(
        Uuid::new_v4(),
        definition,
        [4.5, 11., 8.5],
        kind.transform(0.),
    );
    from_map.map = vec![piece.ok_or("no piece")?];
    // A piece without a model and a second one with the same ID are left out.
    let mut missing = from_map.map[0].clone();
    missing.id = Uuid::new_v4();
    missing.definition = ContentId::generate();
    from_map.map.push(missing);
    from_map.map.push(from_map.map[0].clone());
    engine.show_map_furniture(from_map);
    let template = crate::MatchTemplate {
        map: "duel".into(),
        map_id: None,
        revision: 1,
        snapshot: None,
    };
    // One piece in every match, and none in the world where players wait.
    let shown = async |count: usize| -> Result {
        let actors = engine.actors();
        let server = Arc::clone(&engine.server);
        until(&engine, "a piece in every match", &[], move |_| {
            let mut places = actors.places();
            places.sort_by_key(|(world, _)| *world);
            let worlds = server.worlds.load();
            let mut matches: Vec<_> = worlds.iter().skip(1).map(|world| world.uuid).collect();
            matches.sort();
            matches.len() == count
                && places.iter().map(|(world, _)| *world).eq(matches)
                && places.iter().all(|(_, at)| *at == [4.5, 11., 8.5])
        })
        .await
    };
    let first = engine.create_match(template.clone()).await?.id;
    shown(1).await?;
    engine.create_match(template).await?;
    shown(2).await?;
    engine.reset_match(first).await?;
    shown(2).await?;
    engine.close_match(first).await?;
    shown(1).await?;
    engine.shutdown().await?;
    Ok(())
}

/// Players read the refusals of the furniture itself. None of those texts is
/// empty, no two are the same, and four are triggered here.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn refusals_name_their_reason_in_a_text_of_their_own() -> Result {
    let dir = tempfile::tempdir()?;
    let world = Fixture::start(dir.path()).await?;
    let engine = &world.engine;
    let shared = runtime(engine)?;
    give(engine, &world.owner, 2)?;
    let player = world.owner.player();
    let far = place(engine, player, BlockPos::new(12, FLOOR, 40)).await?;
    assert_eq!(far, Err(Refusal::Reach));
    let id = world.place().await??;
    let piece = engine.placed_furniture().remove(0);
    let sit = || {
        let (shared, player, piece) = (Arc::clone(&shared), Arc::clone(player), piece.clone());
        tokio::task::spawn_blocking(move || shared.sit(&player, &piece, ABOVE))
    };
    sit().await??;
    assert_eq!(sit().await?, Err(Refusal::Riding));
    // Somebody else changes the same piece at this moment.
    let turning = FurnitureRecord {
        stage: FurnitureStage::Turning {
            before: BTreeSet::new(),
        },
        ..piece.clone()
    };
    shared.put(&turning);
    let busy = world.change(FurnitureRuntime::remove).await?;
    assert_eq!(busy, Err(Refusal::Busy));
    shared.put(&piece);
    // The last one of a stack is dropped after the click.
    let player = Arc::clone(player);
    let taken = tokio::task::spawn_blocking(move || {
        let server = player.world().server.upgrade().ok_or(Refusal::Stopping)?;
        FurnitureRuntime::pay(&server, &player, placed(id), || Err(Refusal::Hand))
    });
    assert_eq!(taken.await?, Err(Refusal::Hand));

    let mut texts = BTreeSet::new();
    for refusal in [
        Refusal::Build,
        Refusal::Permission,
        Refusal::Room,
        Refusal::Reach,
        Refusal::Blocked,
        Refusal::Full,
        Refusal::Chunk,
        Refusal::Owned,
        Refusal::Owner,
        Refusal::Inventory,
        Refusal::Unavailable,
        Refusal::Item,
        Refusal::Hand,
        Refusal::Kind,
        Refusal::Fixed,
        Refusal::Taken,
        Refusal::Riding,
        Refusal::Seat,
        Refusal::Storage,
        Refusal::Busy,
        Refusal::Quick,
        Refusal::Crowded,
        Refusal::Stopping,
        Refusal::Gone,
    ] {
        let text = refusal.to_string();
        assert!(text.ends_with('.') && text.len() > 10, "{refusal:?}");
        assert!(texts.insert(text), "{refusal:?}");
    }
    world.engine.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn overlapping_pieces_are_refused_before_rewriting() -> Result {
    let dir = tempfile::tempdir()?;
    let f = Fixture::start(dir.path()).await?;
    give(&f.engine, &f.owner, 1)?;
    let piece = f.place().await??;
    let path = runtime(&f.engine)?.path.clone();
    f.owner.disconnect().await?;
    f.engine.shutdown().await?;

    let mut saved = store::load(&path)?;
    let mut duplicate = saved.pieces[&piece].clone();
    duplicate.id = Uuid::new_v4();
    saved.pieces.insert(duplicate.id, duplicate);
    store::save(&path, &saved.pieces, saved.freed)?;
    let before = fs::read(&path)?;
    let engine = Engine::start(config(dir.path())).await?;
    assert!(matches!(
        engine.install_furniture(content()?, Arc::new(|_| {})),
        Err(EngineError::InvalidConfig(
            "two pieces of furniture occupy the same block"
        ))
    ));
    assert!(engine.placed_furniture().is_empty());
    engine.shutdown().await?;
    assert_eq!(fs::read(path)?, before);
    Ok(())
}

#[test]
fn an_unreadable_record_file_is_never_replaced() -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(RECORDS);
    assert!(store::load(&path)?.pieces.is_empty());
    store::save(&path, &BTreeMap::new(), Vec::new())?;
    assert!(!path.exists(), "an empty world needs no file");
    fs::write(&path, b"{\"format\":\"atoll:furniture-world/v9\"}")?;
    let error = store::load(&path).err().ok_or("read a newer file")?;
    let text = error.to_string();
    assert!(text.contains(RECORDS) && text.contains("/v9"), "{text}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn skipping_the_camera_leaves_the_viewer_in_the_same_seat() -> Result {
    let dir = tempfile::tempdir()?;
    let fixture = Fixture::start(dir.path()).await?;
    let engine = &fixture.engine;
    give(engine, &fixture.owner, 1)?;
    fixture.place().await??;
    let piece = engine.placed_furniture().remove(0);
    let shared = runtime(engine)?;
    let (viewer, _peer) = crate::scenes::tests::viewer(&engine.server)?;
    viewer.get_entity().set_pos(Vector3::new(6.5, 11., 10.5));
    let rider = Arc::clone(&viewer);
    tokio::task::spawn_blocking(move || shared.sit(&rider, &piece, ABOVE)).await??;
    let seat = viewer.position();
    assert!(viewer.get_entity().has_vehicle());
    let scene = ContentId::generate();
    let data = serde_json::from_value(json!({
        "duration_ticks": 1200, "cancellation": "skippable",
        "tracks": [{"kind":"camera","cues":[
            {"tick":0,"value":{"position":[0,3,0],"yaw":90,"pitch":10}}
        ]}]
    }))?;
    engine.install_scenes(crate::SceneContent {
        scenes: [(scene, ("port:seat".parse()?, data))].into(),
        ..Default::default()
    })?;
    let chunk = Vector2::new(0, 0);
    viewer
        .chunk_sender
        .lock()
        .map_err(|_| "chunk sender")?
        .mark_sent_out_of_band(chunk);
    engine.play_scene(viewer.gameprofile.id, scene)?;
    let camera = Arc::clone(&viewer);
    until(engine, "seated camera", &[], move |_| {
        camera.camera_target_id.load().is_some()
    })
    .await?;
    viewer.apply_client_input(&engine.server, 0x20);
    assert_eq!(engine.active_scenes(), 0);
    assert!(viewer.camera_target_id.load().is_none());
    assert!(viewer.get_entity().has_vehicle());
    assert_eq!(viewer.position(), seat);
    viewer.apply_client_input(&engine.server, 0);
    // An unskippable title has no claim on the dismount key.
    let text = serde_json::from_value(json!({
        "duration_ticks":1200, "cancellation":"runtime_only",
        "tracks":[{"kind":"text","cues":[{"tick":0,"value":[{"text":"Welcome"}]}]}]
    }))?;
    engine.install_scenes(crate::SceneContent {
        scenes: [(scene, ("port:seat".parse()?, text))].into(),
        ..Default::default()
    })?;
    engine.play_scene(viewer.gameprofile.id, scene)?;
    viewer.apply_client_input(&engine.server, 0x20);
    assert!(!viewer.get_entity().has_vehicle());
    assert_eq!(engine.active_scenes(), 1);
    assert!(engine.stop_scene(viewer.gameprofile.id));
    viewer.client.clear_player();
    fixture.engine.shutdown().await?;
    Ok(())
}
