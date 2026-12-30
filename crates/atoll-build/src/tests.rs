use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_ops::Principal;
use atoll_store::{Storage, Store};
use atoll_testkit::{Bot, BotEvent, BotOptions, Terrain};
use atoll_world::{
    Generator, MapAccess, MapAction, MapBounds, MapId, MapPolicy, MapStore, ProtectedRegion,
    RegionShape,
};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{
    Error, Physics, Project, Visit,
    apply::Progress,
    edit::{
        Cell, Clipboard, Conflict, Display, Limits, Mask, Operation, Pattern, PhysicsPolicy, Plan,
        Selection, Transform,
    },
    state_from_name,
};

mod network;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const GRACE: Duration = Duration::from_secs(10);
const WAIT: Duration = Duration::from_secs(25);
const STONE: u16 = 1;

struct Fixture {
    store: Store,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().join("catalog"))?;
        Ok(Self { store, root })
    }

    fn create(&self, name: &str, terrain: Generator) -> Result<MapId> {
        let maps = MapStore::new(self.store.clone());
        let initial = maps.stage_new(terrain)?;
        Ok(self
            .store
            .write(|tx| Ok(maps.create(tx, "local", name, None, &initial)?.id))?)
    }

    fn host(&self, map: MapId, physics: Physics) -> Project {
        Project::new(
            self.store.clone(),
            self.root.path().join("instances"),
            "local".into(),
            map,
            "main".into(),
            physics,
            GRACE,
        )
    }
}

fn id(name: &str) -> Uuid {
    uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{name}")).0).into_uuid()
}

fn writer() -> Principal {
    Principal::new("builder", ["maps.read", "maps.write"])
}

async fn connect(visit: &Visit, name: &str) -> Result<Bot> {
    let mut bot = Bot::connect(
        visit.address(),
        BotOptions {
            name: name.into(),
            ..Default::default()
        },
    )
    .await?;
    bot.wait_for(|event| matches!(event, BotEvent::ChunkBatchFinished), WAIT)
        .await?;
    Ok(bot)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn creative_edits_lease_pending_work_and_restore_one_branch() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Castle", Generator::Flat)?;
    let host = fixture.host(map, Physics::default());
    let reader = Principal::new("viewer", ["maps.read"]);
    let (writer_visit, viewer) = tokio::try_join!(
        host.visit(writer(), id("Creator")),
        host.visit(reader, id("Reader")),
    )?;
    assert!(Arc::ptr_eq(&writer_visit.engine, &viewer.engine));
    assert!(matches!(viewer.begin_edit(), Err(Error::Forbidden)));
    let mut editor = connect(&writer_visit, "Creator").await?;
    let mut observer = connect(&viewer, "Reader").await?;
    assert_eq!(
        viewer.engine.build_role(observer.uuid()),
        Some(crate::BuildRole::Visitor)
    );
    assert_eq!(
        writer_visit.engine.build_role(editor.uuid()),
        Some(crate::BuildRole::Builder {
            flight: true,
            damage: false,
        })
    );
    let [x, y, z] = editor.position().map(|n| n.floor() as i32);
    let pos = [x + 1, y + 1, z];
    let task = writer_visit.begin_edit()?;
    task.set_block(pos, STONE)
        .await
        .expect("committing a project edit");
    editor.dig(pos, 1).await?;
    editor
        .wait_for(|event| matches!(event, BotEvent::BlockAck(_)), WAIT)
        .await?;
    assert_eq!(
        writer_visit
            .block(pos)
            .expect("reading the creative dig result"),
        0,
        "creative dig"
    );

    let [x, y, z] = observer.position();
    let target = [x.floor() as i32 + 1, y.floor() as i32 + 1, z.floor() as i32];
    task.set_block(target, STONE)
        .await
        .expect("preparing a visitor edit probe");
    observer.dig(target, 1).await?;
    observer.use_item_on(target, 3).await?;
    // Observe the next movement packet as a barrier after both attempts.
    observer.step([x, y + 0.1, z], 0.0, 0.0, false).await?;
    timeout(WAIT, async {
        while !viewer
            .engine
            .online_players()
            .iter()
            .any(|p| p.uuid == observer.uuid() && p.y > y + 0.05)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(
        viewer
            .block(target)
            .expect("checking the visitor edit result"),
        STONE
    );
    editor.disconnect().await?;
    observer.disconnect().await?;
    timeout(WAIT, async {
        while !viewer.engine.online_players().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    drop((writer_visit, viewer));
    let now = Instant::now();
    assert!(host.evict_idle(now).await?.is_none());
    assert!(
        host.evict_idle(now + GRACE).await?.is_none(),
        "pending edit"
    );
    task.set_block(pos, STONE)
        .await
        .expect("committing a project edit");
    drop(task);
    assert!(host.evict_idle(now + GRACE).await?.is_none());
    let saved = host.evict_idle(now + 2 * GRACE).await?.unwrap();
    let maps = MapStore::new(fixture.store.clone());
    assert_eq!(maps.writer_generation("local", map, "main")?, None);
    assert_eq!(
        maps.read_metadata("local", "builder", map, "main")?.0,
        saved
    );
    let next = host.visit(writer(), id("Creator")).await?;
    let hold = next.engine.hold_build_chunk(pos).await?;
    assert_eq!(next.block(pos).expect("reading the reopened chunk"), STONE);
    drop(hold);
    drop(next);
    assert!(host.evict_idle(now + 3 * GRACE).await?.is_none());
    assert!(host.evict_idle(now + 4 * GRACE).await?.is_some());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branch_grants_and_physics_are_local_and_revocable() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Castle", Generator::Void)?;
    let maps = MapStore::new(fixture.store.clone());
    let (head, mut metadata) = maps.read_metadata("local", "admin", map, "main")?;
    metadata.regions.insert(
        "keep".into(),
        ProtectedRegion {
            dimension: "minecraft:overworld".into(),
            shape: RegionShape::Cuboid {
                bounds: MapBounds {
                    min: [0; 3],
                    max: [5; 3],
                },
            },
            priority: 1,
            rules: Default::default(),
        },
    );
    maps.update_metadata("local", map, "main", head, &metadata)?;
    let host = fixture.host(map, Physics::default());
    let other = fixture.host(
        fixture.create("Sky", Generator::Flat)?,
        Physics {
            flight: false,
            damage: true,
            environment: true,
            spawning: true,
            block_ticks: true,
            redstone: true,
            fluids: true,
        },
    );
    let mut outsider = writer();
    outsider.scope = "other".into();
    assert!(matches!(
        host.visit(outsider, id("X")).await,
        Err(Error::Forbidden)
    ));
    assert_eq!(maps.writer_generation("local", map, "main")?, None);
    let first = host.visit(writer(), id("Creator")).await?;
    let second = other.visit(writer(), id("Another")).await?;
    let pending = first.begin_edit()?;
    let a = first.capabilities();
    let b = second.capabilities();
    assert!(
        !a.daylight_cycle
            && !a.weather_cycle
            && !a.block_ticks
            && !a.redstone
            && !a.fluids
            && !a.natural_spawning
    );
    assert!(
        b.daylight_cycle
            && b.weather_cycle
            && b.block_ticks
            && b.redstone
            && b.fluids
            && b.natural_spawning
    );
    let player = connect(&second, "Another").await?;
    assert!(matches!(
        second.engine.build_role(player.uuid()),
        Some(crate::BuildRole::Builder {
            flight: false,
            damage: true
        })
    ));
    player.disconnect().await?;
    timeout(WAIT, async {
        while !second.engine.online_players().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    use MapAction::{Admin, Edit, Read};
    let policy = MapPolicy {
        map,
        version: 0,
        policy: Some(MapAccess {
            world: [
                ("admin".into(), [Admin].into()),
                ("builder".into(), [Read, Edit].into()),
            ]
            .into(),
            regions: [(
                "keep".into(),
                [
                    ("admin".into(), [Admin].into()),
                    ("builder".into(), [Read].into()),
                ]
                .into(),
            )]
            .into(),
        }),
    };
    fixture
        .store
        .write(|tx| Ok(policy.commit(tx, "local", "admin")?))?;
    assert!(matches!(
        pending.set_block([0; 3], STONE).await,
        Err(Error::Forbidden)
    ));
    assert!(matches!(
        host.visit(Principal::new("unknown", ["maps.read"]), id("Nobody"))
            .await,
        Err(Error::Forbidden)
    ));
    // Barred from one region: a visitor with tools in hand, whose neighbor
    // updates could cross the border, but a builder with bulk edits elsewhere.
    let barred = host.visit(writer(), id("Visitor")).await?;
    assert_eq!(barred.access.role(), Some(crate::BuildRole::Visitor));
    let edit = barred.begin_edit()?;
    for beside in [[5, 0, 0], [6, 0, 0]] {
        assert!(matches!(
            edit.set_block(beside, STONE).await,
            Err(Error::Forbidden)
        ));
    }
    edit.set_block([20, 0, 0], STONE).await?;
    let crossing = Selection::new([5, 0, 0], [9, 0, 0]);
    let wish = plan(&edit, crossing, fill("minecraft:stone")).await?;
    assert!(matches!(
        edit.prepare(wish, Arc::default()).await,
        Err(Error::Edit(crate::edit::EditError::Forbidden))
    ));
    let seen = edit
        .copy(crossing, Mask::Any, crossing.min(), Arc::default())
        .await?;
    assert!((0..5).all(|x| seen.get([x, 0, 0]).is_some_and(|cell| cell.state == 0)));
    let outside = Selection::new([8, 0, 0], [12, 0, 0]);
    let wish = plan(&edit, outside, fill("minecraft:stone")).await?;
    let allowed = edit.prepare(wish, Arc::default()).await?;
    let done = edit.apply(allowed, Arc::default()).await?;
    assert_eq!(done.changed, outside.volume());
    let number = done.number.ok_or("no number")?;
    assert_eq!(edit.undo(number, Arc::default()).await?.changed, 5);
    drop((edit, barred));
    assert!(second.begin_edit().is_ok());
    drop((pending, first, second));
    for host in [host, other] {
        let now = Instant::now();
        assert!(host.evict_idle(now).await?.is_none());
        assert!(host.evict_idle(now + GRACE).await?.is_some());
    }
    Ok(())
}

#[tokio::test]
async fn a_sole_host_shares_a_failed_load_with_waiting_visitors() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let project = Project::hosted(
        fixture.store.clone(),
        fixture.root.path().join("instances"),
        "local".into(),
        map,
        "main".into(),
        Physics {
            redstone: true,
            ..Physics::default()
        },
        GRACE,
        crate::Hosting {
            sole: true,
            ..Default::default()
        },
    );
    let (a, b, edit) = tokio::join!(
        project.visit(writer(), id("A")),
        project.visit(writer(), id("B")),
        project.edit(writer())
    );
    let errors = [a.err(), b.err(), edit.err()];
    assert_eq!(
        errors
            .iter()
            .filter(|e| matches!(e, Some(Error::Engine(_))))
            .count(),
        1
    );
    assert_eq!(
        errors
            .iter()
            .filter(|e| matches!(e, Some(Error::Unavailable)))
            .count(),
        2
    );
    // A later request gets a fresh attempt.
    assert!(matches!(
        project.visit(writer(), id("C")).await,
        Err(Error::Engine(_))
    ));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_waited_for_a_failed_load_gets_into_a_world_that_opened_since() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let project = fixture.host(map, Physics::default());
    // A count from before the last failure.
    let seen = project.failed_loads().wrapping_sub(1);
    assert!(matches!(
        project.edit_after(writer(), seen).await,
        Err(Error::Unavailable)
    ));
    let visit = project.visit(writer(), id("A")).await?;
    drop(project.edit_after(writer(), seen).await?);
    drop(visit);
    let now = Instant::now();
    assert!(project.evict_idle(now).await?.is_none());
    assert!(project.evict_idle(now + GRACE).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn failed_load_is_shared_and_releases_writer() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let project = fixture.host(
        map,
        Physics {
            redstone: true,
            ..Physics::default()
        },
    );
    let (a, b) = tokio::join!(
        project.visit(writer(), id("A")),
        project.visit(writer(), id("B"))
    );
    assert!(matches!(
        (a, b),
        (Err(Error::Engine(_)), Err(Error::Unavailable))
            | (Err(Error::Unavailable), Err(Error::Engine(_)))
    ));
    assert_eq!(
        MapStore::new(fixture.store).writer_generation("local", map, "main")?,
        None
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_flush_preserves_the_branch_and_writer_for_recovery() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Fenced", Generator::Flat)?;
    let maps = MapStore::new(fixture.store.clone());
    let head = maps.read_metadata("local", "builder", map, "main")?.0;
    let host = fixture.host(map, Physics::default());
    let visitor = host.visit(writer(), id("Creator")).await?;
    let generation = maps.writer_generation("local", map, "main")?.unwrap();
    let root = std::fs::read_dir(fixture.root.path().join("instances"))?
        .next()
        .unwrap()?
        .path();
    let control = root.join("instance/world/.atoll");
    std::fs::write(control.join("generation"), (generation + 1).to_string())?;
    drop(visitor);
    let now = Instant::now();
    assert!(host.evict_idle(now).await?.is_none());
    assert!(host.evict_idle(now + GRACE).await.is_err());
    assert_eq!(maps.read_metadata("local", "builder", map, "main")?.0, head);
    assert_eq!(
        maps.writer_generation("local", map, "main")?,
        Some(generation)
    );
    assert!(!control.join("CURRENT").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_host_has_no_implicit_builder_and_read_only_projects_fail_early() -> Result {
    use atoll_pumpkin::{Distro, Engine, EngineConfig, EngineError};
    let root = tempfile::tempdir()?;
    let config = EngineConfig {
        data_dir: root.path().join("fresh"),
        online_mode: false,
        port: 0,
        ..Distro::Build.settings()
    };
    let mut invalid = config.clone();
    invalid.capabilities.chunk_saving = false;
    assert!(matches!(
        Engine::start_build(invalid, Arc::new(|_| None)).await,
        Err(EngineError::InvalidConfig(_))
    ));
    assert!(!config.data_dir.exists());
    let engine = Engine::start_build(config, Arc::new(|_| None)).await?;
    assert!(
        Bot::connect(engine.local_addr(), BotOptions::default())
            .await
            .is_err()
    );
    assert!(engine.online_players().is_empty());
    engine.shutdown().await?;
    Ok(())
}

/// A plan for the present state of a world.
async fn plan(edit: &crate::Edit, selection: Selection, operation: Operation) -> Result<Plan> {
    Ok(Plan {
        base: edit.revision().await?,
        selection,
        mask: Mask::Any,
        operation,
        seed: 7,
        physics: PhysicsPolicy::Quiet,
        limits: Limits::default(),
    })
}

fn fill(name: &str) -> Operation {
    let state = state_from_name(name).unwrap_or_else(|| panic!("unknown state {name}"));
    Operation::Fill(Pattern::One(Cell::plain(state)))
}

/// Wait until a client was told that every block of the area has this state.
async fn sees(bot: &mut Bot, area: Selection, state: u16) -> Result {
    let mut left: std::collections::HashSet<_> = area.positions().collect();
    bot.wait_for(
        |event| {
            if let BotEvent::BlocksChanged { states, .. } = event {
                for (pos, sent) in states {
                    if *sent == state {
                        left.remove(pos);
                    }
                }
            }
            left.is_empty()
        },
        WAIT,
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_bulk_edit_reaches_two_clients_and_is_undone_after_a_restart() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Castle", Generator::Flat)?;
    let host = fixture.host(map, Physics::default());
    let (first, second) = tokio::try_join!(
        host.visit(writer(), id("Creator")),
        host.visit(writer(), id("Observer")),
    )?;
    let mut clients = Vec::new();
    for (visit, name) in [(&first, "Creator"), (&second, "Observer")] {
        let mut bot = Bot::connect(
            visit.address(),
            BotOptions {
                name: name.into(),
                observe_chunks: true,
                ..Default::default()
            },
        )
        .await?;
        let mut terrain = Terrain::default();
        bot.wait_for(
            |event| {
                terrain.observe(event);
                matches!(event, BotEvent::ChunkBatchFinished)
            },
            WAIT,
        )
        .await?;
        clients.push((bot, terrain));
    }
    let [x, y, z] = clients[0].0.position().map(|n| n.floor() as i32);
    // Four blocks on each side of a chunk border, in the air.
    let border = (x >> 4) << 4;
    let area = Selection::new([border - 4, y + 3, z], [border + 3, y + 5, z + 1]);
    let edit = first.begin_edit()?;
    let wool = plan(&edit, area, fill("minecraft:white_wool")).await?;
    let prepared = edit.prepare(wool.clone(), Arc::default()).await?;
    assert_eq!(prepared.preview().blocks, area.volume());
    assert_eq!(prepared.preview().chunks.len() as u64, area.chunk_count());
    let progress = Arc::new(Progress::default());
    let (outcome, ()) = tokio::try_join!(
        async {
            let outcome = edit.apply(prepared, progress.clone()).await?;
            Ok::<_, Box<dyn std::error::Error>>(outcome)
        },
        async {
            let state = state_from_name("minecraft:white_wool").ok_or("unknown state")?;
            // The new blocks come as changes to a chunk the client has, and
            // inside a chunk that was still on its way.
            for (bot, terrain) in &mut clients {
                bot.wait_for(
                    |event| {
                        terrain.observe(event);
                        area.positions()
                            .all(|pos| terrain.block(pos) == Some(state))
                    },
                    WAIT,
                )
                .await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        },
    )?;
    assert_eq!(progress.get(), (area.volume(), area.volume()));
    assert_eq!(outcome.chunks.len() as u64, area.chunk_count());
    let number = outcome.number.ok_or("no number")?;
    assert!(matches!(
        edit.prepare(wool, Arc::default()).await,
        Err(Error::Edit(crate::edit::EditError::Stale))
    ));

    // Somebody else changes one block, then everybody leaves.
    let kept = area.min();
    second.begin_edit()?.set_block(kept, STONE).await?;
    for (bot, _) in clients {
        bot.disconnect().await?;
    }
    timeout(WAIT, async {
        while !first.engine.online_players().is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    drop((edit, first, second));
    let now = Instant::now();
    assert!(host.evict_idle(now).await?.is_none());
    assert!(host.evict_idle(now + GRACE).await?.is_some());

    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    assert_eq!(edit.history().await?.len(), 1);
    let back = edit.undo(number, Arc::default()).await?;
    assert_eq!(back.conflicts, [Conflict::Block(kept)]);
    assert_eq!(back.changed, area.volume() - 1);
    let _hold = visit.engine.hold_build_chunk(kept).await?;
    assert_eq!(visit.block(kept)?, STONE);
    assert_eq!(visit.block([kept[0] + 1, kept[1], kept[2]])?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_cancelled_bulk_edit_restores_containers_and_copies_turn() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let area = Selection::new([-40, 60, -40], [40, 75, 40]);
    let chest = Selection::new([-1, 60, 0], [-1, 60, 0]);
    let north = "minecraft:chest[facing=north,type=single,waterlogged=false]";
    let placed = edit
        .prepare(plan(&edit, chest, fill(north)).await?, Arc::default())
        .await?;
    edit.apply(placed, Arc::default()).await?;
    let copied = edit
        .copy(chest, Mask::Any, [-1, 60, 0], Arc::default())
        .await?;

    let stone = edit
        .prepare(
            plan(&edit, area, fill("minecraft:stone")).await?,
            Arc::default(),
        )
        .await?;
    let progress = Arc::new(Progress::default());
    let watched = progress.clone();
    let (result, ()) = tokio::join!(edit.apply(stone, progress), async move {
        // More than 100,000 blocks take many ticks, so this is midway.
        while watched.get().0 == 0 {
            sleep(Duration::from_millis(1)).await;
        }
        watched.cancel();
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    let left = edit.copy(
        area,
        Mask::Not(Box::new(Mask::Air)),
        area.min(),
        Arc::default(),
    );
    let left = left.await?;
    let blocks: Vec<_> = area
        .positions()
        .filter(|pos| {
            let at = std::array::from_fn(|i| pos[i].abs_diff(area.min()[i]));
            left.get(at).is_some()
        })
        .collect();
    assert_eq!(blocks, [[-1, 60, 0]]);
    assert_eq!(
        edit.copy(chest, Mask::Any, [-1, 60, 0], Arc::default())
            .await?,
        copied
    );
    assert_eq!(edit.history().await?.len(), 1);

    let paste = Operation::Paste {
        clipboard: Arc::new(copied),
        origin: [20, 60, -20],
        transform: Transform::IDENTITY.turned(1),
        air: true,
    };
    let paste = edit
        .prepare(plan(&edit, chest, paste).await?, Arc::default())
        .await?;
    edit.apply(paste, Arc::default()).await?;
    let _hold = visit.engine.hold_build_chunk([20, 60, -20]).await?;
    assert_eq!(
        Some(visit.block([20, 60, -20])?),
        state_from_name("minecraft:chest[facing=east,type=single,waterlogged=false]")
    );
    Ok(())
}

/// Nobody ever joins this world, so no player's view loads a display.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn displays_far_from_any_player_are_cut_undone_and_rolled_back() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Gallery", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let area = Selection::new([200, 60, -200], [201, 60, -200]);
    let mut now = Instant::now();
    let mut reopen = async || -> Result {
        assert!(host.evict_idle(now).await?.is_none());
        assert!(host.evict_idle(now + GRACE).await?.is_some());
        now += 2 * GRACE;
        Ok(())
    };
    let find = async |edit: &crate::Edit| -> Result<Vec<Display>> {
        let copied = edit
            .copy(area, Mask::Any, area.min(), Arc::default())
            .await?;
        Ok(copied.displays().to_vec())
    };

    // `id` in name order, as the engine adapter sorts it.
    let nbt = b"\x0a\x08\0\x02id\0\x17minecraft:block_display\0";
    let display = Display {
        id: Uuid::from_u128(1),
        position: [0.5, 0.25, 0.5],
        yaw: 90.0,
        pitch: 0.0,
        data: Arc::from(&nbt[..]),
        mirrors: true,
        stacked: false,
    };
    let clipboard = Clipboard::new([2, 1, 1], [0; 3], vec![None, None], vec![display])?;
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let paste = Operation::Paste {
        clipboard: Arc::new(clipboard),
        origin: area.min(),
        transform: Transform::IDENTITY,
        air: true,
    };
    let first = plan(&edit, area, paste.clone()).await?;
    let first = edit.prepare(first, Arc::default()).await?;
    let pasted = edit.apply(first, Arc::default()).await?;
    assert_eq!((pasted.changed, pasted.conflicts.len()), (1, 0));
    let shown = find(&edit).await?;
    assert_eq!(shown.len(), 1);
    drop((edit, visit));
    reopen().await?;

    // The display now lies only in the saved records of its chunk.
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let clear = plan(&edit, area, Operation::Clear).await?;
    let clear = edit.prepare(clear, Arc::default()).await?;
    assert_eq!(clear.preview().displays, 1);
    let cut = edit.apply(clear, Arc::default()).await?;
    assert!(cut.conflicts.is_empty());
    assert!(find(&edit).await?.is_empty());
    drop((edit, visit));
    reopen().await?;

    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    assert!(find(&edit).await?.is_empty(), "it came back from the disk");
    let cut = cut.number.ok_or("no number")?;
    let back = edit.undo(cut, Arc::default()).await?;
    assert_eq!((back.changed, back.conflicts.len()), (1, 0));
    assert_eq!(find(&edit).await?, shown);
    drop((edit, visit));
    reopen().await?;

    // An unfinished paste, as a failed rollback leaves it. The next step has
    // to take the second display back, even if it left the live world.
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let second = plan(&edit, area, paste).await?;
    let second = edit.prepare(second, Arc::default()).await?;
    edit.bulk
        .leave_unfinished(edit.engine.clone(), second)
        .await?;
    timeout(WAIT, async {
        while !edit.engine.edit_displays(area.min(), area.max()).is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(find(&edit).await?, shown);
    let pasted = pasted.number.ok_or("no number")?;
    let gone = edit.undo(pasted, Arc::default()).await?;
    assert_eq!((gone.changed, gone.conflicts.len()), (1, 0));
    assert!(find(&edit).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_cancelled_step_stops_before_and_between_chunks() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    // 32 by 32 chunks, far from the spawn.
    let area = Selection::new([3200, 60, 3200], [3711, 60, 3711]);
    let fill = plan(&edit, area, fill("minecraft:stone")).await?;
    let loaded = |pos| edit.engine.edit_block(pos).is_some();

    let progress = Arc::new(Progress::default());
    progress.cancel();
    let prepared = edit.prepare(fill.clone(), progress.clone()).await;
    assert!(matches!(prepared, Err(Error::Cancelled)));
    let copied = edit.copy(area, Mask::Any, area.min(), progress).await;
    assert!(matches!(copied, Err(Error::Cancelled)));
    assert!(!loaded(area.min()));

    // Cancelled after the first chunk, it does not go on to the last.
    let progress = Arc::new(Progress::default());
    let (prepared, first) = tokio::join!(
        edit.prepare(fill, progress.clone()),
        timeout(WAIT, async {
            while !loaded(area.min()) {
                sleep(Duration::from_millis(1)).await;
            }
            progress.cancel();
        }),
    );
    first?;
    assert!(matches!(prepared, Err(Error::Cancelled)));
    assert!(!loaded(area.max()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_failed_recovery_is_made_up_for_before_the_next_edit() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let area = Selection::new([0, 60, 0], [3, 60, 0]);
    let _held = visit.engine.hold_build_chunk(area.min()).await?;
    let blocks = || -> Vec<_> { area.positions().map(|pos| visit.block(pos).ok()).collect() };

    // Four blocks stay from an edit whose rollback failed, and somebody
    // builds over one of them.
    let failed = plan(&edit, area, fill("minecraft:stone")).await?;
    let failed = edit.prepare(failed, Arc::default()).await?;
    edit.bulk
        .leave_unfinished(edit.engine.clone(), failed)
        .await?;
    assert_eq!(blocks(), [Some(STONE); 4]);
    let taken = area.max();
    let wool = state_from_name("minecraft:white_wool").ok_or("no wool")?;
    edit.set_block(taken, wool).await?;

    // The next step takes the others back before it looks at the world. A
    // preview has no outcome, so the edit after it names the place.
    let one = Selection::new(area.min(), area.min());
    let next = plan(&edit, one, fill("minecraft:dirt")).await?;
    let next = edit.prepare(next, Arc::default()).await?;
    assert_eq!(blocks(), [Some(0), Some(0), Some(0), Some(wool)]);
    let next = edit.apply(next, Arc::default()).await?;
    assert_eq!(next.repaired, [Conflict::Block(taken)]);
    assert!(next.conflicts.is_empty());
    let next = next.number.ok_or("no number")?;
    let back = edit.undo(next, Arc::default()).await?;
    assert!(back.repaired.is_empty(), "named once");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_unfinished_edit_is_taken_back_before_the_last_save() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Sky", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let area = Selection::new([0, 60, 0], [3, 60, 0]);
    let failed = plan(&edit, area, fill("minecraft:stone")).await?;
    let failed = edit.prepare(failed, Arc::default()).await?;
    edit.bulk
        .leave_unfinished(edit.engine.clone(), failed)
        .await?;
    drop((edit, visit));
    let now = Instant::now();
    assert!(host.evict_idle(now).await?.is_none());
    assert!(host.evict_idle(now + GRACE).await?.is_some());

    let visit = host.visit(writer(), id("Creator")).await?;
    let _held = visit.engine.hold_build_chunk(area.min()).await?;
    for pos in area.positions() {
        assert_eq!(visit.block(pos)?, 0);
    }
    assert!(visit.begin_edit()?.history().await?.is_empty());
    Ok(())
}

/// Prints how long a save stops the game. Run it alone, with
/// `--ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "a measurement, not a check"]
async fn measure_a_save() -> Result {
    let fixture = Fixture::new()?;
    let map = fixture.create("Plain", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    let edit = host.edit(writer()).await?;
    let instances = fixture.root.path().join("instances");
    let session = std::fs::read_dir(instances)?.next().ok_or("no session")??;
    let regions = session.path().join("instance/world/filler");
    std::fs::create_dir_all(&regions)?;
    // Files of the size of a full region. A save copies and hashes bytes and
    // reads nothing else in them, so noise stands for chunks.
    const REGION: usize = 8 << 20;
    let mut noise = 0x9e37_79b9_7f4a_7c15_u64;
    let mut written = 0;
    for size in [8_usize, 64, 256, 512] {
        while written < size << 20 {
            let bytes: Vec<u8> = (0..REGION / 8)
                .flat_map(|_| {
                    noise ^= noise << 13;
                    noise ^= noise >> 7;
                    noise ^= noise << 17;
                    noise.to_le_bytes()
                })
                .collect();
            std::fs::write(regions.join(written.to_string()), bytes)?;
            written += REGION;
        }
        for _ in 0..2 {
            // The longest time that a command waited for its tick.
            let engine = edit.engine.clone();
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = done.clone();
            let clock = tokio::spawn(async move {
                let mut longest = Duration::ZERO;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let start = Instant::now();
                    if let Ok(receipt) = engine.commands().try_enqueue(|_| ()) {
                        let _ = receipt.wait().await;
                    }
                    longest = longest.max(start.elapsed());
                }
                longest
            });
            let start = Instant::now();
            host.save().await?;
            let whole = start.elapsed();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            println!(
                "measured: {size} MiB, whole save {whole:?}, the game stood still for {:?}",
                clock.await?
            );
        }
    }
    drop(edit);
    Ok(())
}

/// Prints how long a large edit makes the game wait. Run it alone, with
/// `--ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "a measurement, not a check"]
async fn measure_a_large_edit() -> Result {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();
    let fixture = Fixture::new()?;
    let map = fixture.create("Plain", Generator::Void)?;
    let host = fixture.host(map, Physics::default());
    // The largest selection: 1,024 chunks, here with a display in each and
    // about a million blocks.
    let size = [512_u32, 4, 512];
    let area = Selection::new([3200, 60, 3200], [3711, 63, 3711]);
    let nbt = b"\x0a\x08\0\x02id\0\x17minecraft:block_display\0";
    let displays = (0..1024_u32).map(|n| Display {
        id: Uuid::from_u128(u128::from(n)),
        position: [
            f64::from(n % 32 * 16) + 8.5,
            1.5,
            f64::from(n / 32 * 16) + 8.5,
        ],
        yaw: 0.0,
        pitch: 0.0,
        data: Arc::from(&nbt[..]),
        mirrors: true,
        stacked: false,
    });
    let stone = Some(Cell::plain(STONE));
    let clipboard = Clipboard::new(
        size,
        [0; 3],
        vec![stone; size.into_iter().product::<u32>() as usize],
        displays.collect(),
    )?;
    let paste = Operation::Paste {
        clipboard: Arc::new(clipboard),
        origin: area.min(),
        transform: Transform::IDENTITY,
        air: true,
    };
    let visit = host.visit(writer(), id("Creator")).await?;
    let edit = visit.begin_edit()?;
    let start = Instant::now();
    let paste = plan(&edit, area, paste).await?;
    let paste = edit.prepare(paste, Arc::default()).await?;
    println!("measured: prepare the paste {:?}", start.elapsed());
    let start = Instant::now();
    let pasted = edit.apply(paste, Arc::default()).await?;
    println!(
        "measured: apply {} changes {:?}",
        pasted.changed,
        start.elapsed()
    );
    assert_eq!(pasted.changed, area.volume() + 1024);
    drop((edit, visit));
    let now = Instant::now();
    assert!(host.evict_idle(now).await?.is_none());
    assert!(host.evict_idle(now + GRACE).await?.is_some());

    let visit = host.visit(writer(), id("Creator")).await?;
    let (mut blocks, mut entities, mut longest) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut held = Vec::new();
    for [x, z] in area.chunks() {
        let start = Instant::now();
        held.push(visit.engine.hold_build_chunk([x << 4, 0, z << 4]).await?);
        blocks += start.elapsed();
        let start = Instant::now();
        visit.engine.load_edit_displays([x, z]).await?;
        entities += start.elapsed();
        longest = longest.max(start.elapsed());
    }
    println!(
        "measured: load {} chunks: blocks {blocks:?}, entities {entities:?}, longest {longest:?}",
        held.len()
    );
    let shown = visit.engine.edit_displays(area.min(), area.max());
    assert_eq!(shown.len(), 1024);
    drop(held);

    // One block, with the whole world loaded before and saved in one tick.
    let edit = visit.begin_edit()?;
    let one = Selection::new(area.min(), area.min());
    let clear = plan(&edit, one, Operation::Clear).await?;
    let clear = edit.prepare(clear, Arc::default()).await?;
    let start = Instant::now();
    edit.apply(clear, Arc::default()).await?;
    println!("measured: apply one change {:?}", start.elapsed());
    Ok(())
}
