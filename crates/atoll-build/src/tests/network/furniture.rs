//! Furniture that a builder places belongs to the map (MP-017, MP-026).

use atoll_content::{ContentId, ContentSet};
use atoll_pack::compiler::{CompileOptions, Target, compile};
use atoll_pumpkin::furniture::FurnitureRecord;
use atoll_testkit::InteractionChange;
use atoll_world::{Dependencies, MapMetadata, Placement, Position};
use serde_json::json;

use super::*;
use crate::RunningEngine;

const MODEL: &[u8] = br#"{"parent":"minecraft:block/stone"}"#;

fn content(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

/// A flat map that pins a registry with a stool and the item that places it.
/// It holds one model that is no piece, because it is tilted.
pub(super) fn map(fixture: &Fixture) -> Result<(MapId, Placement)> {
    furnished_map(fixture, 0.5)
}

fn furnished_map(fixture: &Fixture, east: f32) -> Result<(MapId, Placement)> {
    packed_map(fixture, east, Some(None))
}

fn packed_map(
    fixture: &Fixture,
    east: f32,
    permission: Option<Option<&str>>,
) -> Result<(MapId, Placement)> {
    let blobs = fixture.store.blobs();
    let model = blobs.put(MODEL)?;
    let mut registry = json!({
        "assets": {"demo:stool.json": model},
        "entries": [
            {"id": content(1)?, "key": "demo:stool_item", "schema_version": 1, "definition": {
                "kind": "item", "data": {"material": "minecraft:paper",
                    "display_name": [{"text": "Stool"}]}}},
            {"id": content(2)?, "key": "demo:stool", "schema_version": 1, "definition": {
                "kind": "furniture", "data": {"item": content(1)?, "rotation": "cardinal",
                    "model": {"path": "demo:stool.json", "hash": model},
                    "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [east, 1, 0.5]}]}}}
        ]
    });
    if let Some(rule) = permission {
        registry["entries"][1]["definition"]["data"]["permission"] = json!(rule);
    }
    let set: ContentSet = serde_json::from_value(registry)?;
    let pack = compile(&set, blobs, CompileOptions::new(Target::Java26_4_1))
        .map_err(|error| format!("{error:?}"))?;
    let registry = Some(blobs.put(&pack.registry)?);

    let maps = MapStore::new(fixture.store.clone());
    let tilted = Placement {
        position: Position {
            dimension: "minecraft:overworld".into(),
            xyz: [100.2, 70., 100.],
        },
        asset: content(2)?,
        revision: model,
        item: content(1)?,
        transform: [[1., 0., 0., 0.], [0., 0., -1., 0.], [0., 1., 0., 0.]],
    };
    let mut metadata = MapMetadata::default();
    metadata.placements.insert("sign".into(), tilted.clone());
    // Placed when the stool still had another model.
    let old = Placement {
        revision: blobs.put(br#"{"parent":"minecraft:block/dirt"}"#)?,
        ..tilted.clone()
    };
    metadata.placements.insert("old stool".into(), old);
    let initial = maps.stage_new(Generator::Flat)?;
    let initial = maps.stage_dependencies(
        initial.id(),
        Dependencies {
            registry,
            ..Dependencies::default()
        },
    )?;
    let initial = maps.stage_metadata(initial.id(), &metadata)?;
    let map = fixture
        .store
        .write(|tx| Ok(maps.create(tx, "local", "Harbor", None, &initial)?.id))?;
    Ok((map, tilted))
}

#[test]
fn metadata_needs_edit_rights_at_both_ends_of_a_bench() -> Result {
    use atoll_world::{MetadataEdit, WorldError};

    let fixture = Fixture::new()?;
    let (map, mut bench) = furnished_map(&fixture, 1.5)?;
    let maps = MapStore::new(fixture.store.clone());
    let (head, mut metadata) = maps.read_metadata("local", "admin", map, "main")?;
    metadata.regions.insert(
        "east".into(),
        ProtectedRegion {
            dimension: bench.position.dimension.clone(),
            priority: 0,
            rules: Default::default(),
            shape: RegionShape::Cuboid {
                bounds: MapBounds {
                    min: [1, 70, 0],
                    max: [1, 70, 0],
                },
            },
        },
    );
    let revision = maps.update_metadata("local", map, "main", head, &metadata)?;
    let policy: MapPolicy = serde_json::from_value(json!({
        "map": map, "version": 0, "policy": {
            "world": {"admin":["admin","edit"], "builder":["edit"]},
            "regions": {"east":{"admin":["admin","edit"]}}
        }
    }))?;
    fixture
        .store
        .write(|tx| Ok(policy.commit(tx, "local", "admin")?))?;
    bench.position.xyz = [0.5, 69.5, 0.5];
    bench.transform = [[1., 0., 0., 0.], [0., 1., 0., 0.5], [0., 0., 1., 0.]];
    let mut edit = MetadataEdit {
        map,
        branch: "main".into(),
        revision,
        metadata,
    };
    edit.metadata
        .placements
        .insert("bench".into(), bench.clone());
    assert!(matches!(
        edit.prepare(&maps, "local", "builder"),
        Err(WorldError::Forbidden)
    ));
    let approved = edit.prepare(&maps, "local", "admin")?;
    // A quarter turn puts the second cell north of the anchor.
    bench.transform = [[0., 0., 1., 0.], [0., 1., 0., 0.5], [-1., 0., 0., 0.]];
    edit.metadata.placements.insert("bench".into(), bench);
    edit.prepare(&maps, "local", "builder")?;
    edit.revision = fixture.store.write(|tx| Ok(approved.commit(tx)?))?;
    // Turning it away from the border or removing it clears a protected cell.
    assert!(matches!(
        edit.prepare(&maps, "local", "builder"),
        Err(WorldError::Forbidden)
    ));
    edit.metadata.placements.remove("bench");
    assert!(matches!(
        edit.prepare(&maps, "local", "builder"),
        Err(WorldError::Forbidden)
    ));
    Ok(())
}

#[test]
fn release_accepts_a_pinned_piece_but_rejects_a_pose_the_match_cannot_show() -> Result {
    let fixture = Fixture::new()?;
    let (map, mut piece) = map(&fixture)?;
    let maps = MapStore::new(fixture.store.clone());
    let head = maps.get("local", map)?.branches["main"];
    let mut metadata = maps.metadata(head)?;
    metadata.placements.clear();
    piece.position.xyz = [0.5, 65., 0.5];
    piece.transform = [[1., 0., 0., 0.], [0., 1., 0., 0.5], [0., 0., 1., 0.]];
    metadata.placements.insert("seat".into(), piece.clone());
    let target = atoll_world::Target {
        game_version: atoll_world::GAME_VERSION.into(),
        data_version: atoll_world::DATA_VERSION,
        dependencies: maps.manifest(head)?.dependencies,
        placements: [(piece.asset, (piece.revision, piece.item))].into(),
        required: Default::default(),
    };
    let check = |metadata: &MapMetadata| {
        maps.validate_target(maps.stage_metadata(head, metadata)?.id(), &target)
    };
    check(&metadata)?;
    piece.transform[0][3] = 0.25;
    metadata.placements.insert("seat".into(), piece);
    assert!(matches!(
        check(&metadata),
        Err(atoll_world::WorldError::Invalid { path, .. }) if path == "placements/seat"
    ));
    Ok(())
}

fn placements(
    fixture: &Fixture,
    map: MapId,
) -> Result<std::collections::BTreeMap<String, Placement>> {
    let maps = MapStore::new(fixture.store.clone());
    let head = maps.get("local", map)?.branches["main"];
    Ok(maps.metadata(head)?.placements)
}

async fn pieces(engine: &RunningEngine, count: usize) -> Result<Vec<FurnitureRecord>> {
    let done = timeout(WAIT, async {
        loop {
            let pieces = engine.placed_furniture();
            if pieces.len() == count {
                return pieces;
            }
            sleep(Duration::from_millis(20)).await;
        }
    });
    Ok(done.await?)
}

/// Try to place the stool as somebody who may edit the whole map.
async fn place_stool(permission: Option<Option<&str>>, refusal: Option<&str>) -> Result {
    let fixture = Fixture::new()?;
    let (map, _) = packed_map(&fixture, 0.5, permission)?;
    let stage = Stage::on(fixture).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Harbor", "You are in Harbor.")
        .await?;
    stage
        .say(builder, "item demo:stool_item", "Use it on a block")
        .await?;
    let mut bot = stage.crowd.bot(builder);
    let [x, y, z] = bot.position().map(|n| n.floor() as i32);
    bot.use_item_on([x + 2, y - 1, z], 1).await?;
    if let Some(refusal) = refusal {
        bot.wait_for(
            |e| matches!(e, BotEvent::SystemMessage(text) if text.contains(refusal)),
            WAIT,
        )
        .await?;
    }
    let edit = stage.project(map)?.edit(writer()).await?;
    let placed = pieces(&edit.engine, usize::from(refusal.is_none())).await?;
    if refusal.is_some() {
        assert_eq!(edit.engine.loaded_block_state([x + 2, y, z]), Some(0));
    } else {
        assert_eq!(placed[0].cell, [x + 2, y, z]);
    }
    drop(edit);
    stage.close().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn who_may_edit_the_whole_map_places_furniture_with_a_permission() -> Result {
    place_stool(Some(Some("demo:furniture.stool")), None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_older_pack_places_no_more_furniture() -> Result {
    place_stool(None, Some("Update this map's pack")).await
}

#[test]
fn metadata_asks_the_same_as_build_for_new_furniture() -> Result {
    use atoll_world::{MetadataEdit, WorldError};

    for permission in [Some(Some("demo:furniture.stool")), Some(None), None] {
        let fixture = Fixture::new()?;
        let (map, mut stool) = packed_map(&fixture, 0.5, permission)?;
        let maps = MapStore::new(fixture.store.clone());
        let (head, mut metadata) = maps.read_metadata("local", "admin", map, "main")?;
        metadata.regions.insert(
            "vault".into(),
            ProtectedRegion {
                dimension: stool.position.dimension.clone(),
                priority: 0,
                rules: Default::default(),
                shape: RegionShape::Cuboid {
                    bounds: MapBounds {
                        min: [50, 70, 50],
                        max: [60, 80, 60],
                    },
                },
            },
        );
        let revision = maps.update_metadata("local", map, "main", head, &metadata)?;
        let policy: MapPolicy = serde_json::from_value(json!({
            "map": map, "version": 0, "policy": {
                "world": {"admin":["admin","edit"], "builder":["edit"]},
                "regions": {"vault":{"admin":["admin","edit"]}}
            }
        }))?;
        fixture
            .store
            .write(|tx| Ok(policy.commit(tx, "local", "admin")?))?;
        // Far from the region that names other builders.
        stool.position.xyz = [0.5, 69.5, 0.5];
        stool.transform = [[1., 0., 0., 0.], [0., 1., 0., 0.5], [0., 0., 1., 0.]];
        metadata.placements.insert("seat".into(), stool);
        let edit = MetadataEdit {
            map,
            branch: "main".into(),
            revision,
            metadata,
        };
        let [whole, part] = ["admin", "builder"].map(|who| edit.prepare(&maps, "local", who).err());
        match permission {
            Some(Some(_)) => {
                assert!(whole.is_none(), "{whole:?}");
                assert!(matches!(part, Some(WorldError::Forbidden)), "{part:?}");
            }
            Some(None) => assert!(whole.is_none() && part.is_none(), "{whole:?} {part:?}"),
            None => {
                for refused in [whole, part] {
                    assert!(
                        matches!(&refused, Some(WorldError::Invalid { path, .. }) if path == "placements/seat"),
                        "{refused:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn furniture_is_saved_into_the_map_and_comes_back_with_it() -> Result {
    let fixture = Fixture::new()?;
    let (map, tilted) = map(&fixture)?;
    let stage = Stage::on(fixture).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(
            builder,
            "open Harbor",
            "because the model changed after it was placed: old stool.",
        )
        .await?;
    stage
        .say(builder, "item demo:chair", "no item with that key")
        .await?;
    stage
        .say(builder, "item demo:stool_item", "Use it on a block")
        .await?;
    let bot = stage.crowd.bot(builder);
    let [x, y, z] = bot.position().map(|n| n.floor() as i32);
    let cell = [x + 2, y, z];
    bot.use_item_on([x + 2, y - 1, z], 1).await?;
    let edit = stage.project(map)?.edit(writer()).await?;
    let placed = pieces(&edit.engine, 1).await?.remove(0);
    assert_eq!((placed.cell, placed.owner), (cell, builder));
    // A copy has the ground below the piece, but nothing solid in its place.
    let area = Selection::new([x + 2, y - 1, z], cell);
    let copied = edit
        .copy(area, Mask::Any, area.min(), Arc::default())
        .await?;
    let state = |y| copied.get([0, y, 0]).map(|cell| cell.state);
    assert!(state(0).is_some_and(|ground| ground != 0));
    assert_eq!(state(1), Some(0));
    drop(edit);
    // A save waits for a placement that is in progress.
    stage.say(builder, "save", "Saved.").await?;

    let saved = placements(&stage.fixture, map)?;
    assert_eq!(saved.len(), 3);
    assert!(saved.contains_key("old stool"));
    assert_eq!(saved["sign"], tilted, "a model that is no piece stays");
    let piece = &saved[&placed.id.to_string()];
    assert_eq!((piece.asset, piece.item), (content(2)?, content(1)?));
    assert_eq!(piece.position.xyz, placed.origin());
    assert_eq!(piece.revision, tilted.revision);

    // Another host makes the world from the map alone.
    let stage = Stage::on(stage.kill().await).await?;
    let builder = stage.crowd.join("Creator", writer());
    stage
        .say(builder, "open Harbor", "You are in Harbor.")
        .await?;
    let mut bot = stage.crowd.bot(builder);
    let edit = stage.project(map)?.edit(writer()).await?;
    let back = pieces(&edit.engine, 1).await?.remove(0);
    assert_eq!(
        (back.id, back.cell, back.turn, &back.model),
        (placed.id, placed.cell, placed.turn, &placed.model)
    );
    let barrier = state_from_name("minecraft:barrier").ok_or("unknown state")?;
    assert_eq!(edit.engine.loaded_block_state(cell), Some(barrier));

    // Whoever may build here removes it, and the next save has none.
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Interaction(InteractionChange::Sized(..))),
            WAIT,
        )
        .await?;
    let BotEvent::Interaction(InteractionChange::Sized(shown, ..)) = event else {
        unreachable!()
    };
    let eye = bot.position();
    let to = |axis: usize| f64::from(cell[axis]) + 0.5 - eye[axis];
    let (dx, dy, dz) = (to(0), to(1) - 1.62, to(2));
    let yaw = (-dx).atan2(dz).to_degrees();
    let pitch = -dy.atan2(dx.hypot(dz)).to_degrees();
    bot.look(yaw as f32, pitch as f32).await?;
    bot.attack(shown).await?;
    pieces(&edit.engine, 0).await?;
    assert_eq!(edit.engine.loaded_block_state(cell), Some(0));
    drop(edit);
    stage.say(builder, "save", "Saved.").await?;
    let left = placements(&stage.fixture, map)?;
    assert_eq!(left.keys().collect::<Vec<_>>(), ["old stool", "sign"]);
    stage.close().await
}
