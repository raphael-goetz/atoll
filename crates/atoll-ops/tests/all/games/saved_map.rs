use atoll_world::{Cuboid, MapStore, Platform, manor};

use super::*;

fn house(key: &str) -> Value {
    json!({"template":"ghost-house", "name":"Lantern House", "key":key})
}

// Keep playable terrain and trim optional props on older template worlds.
pub(super) fn saved(f: &Fixture) -> Value {
    let maps = MapStore::new(f.store.clone());
    let mut platform = manor::generate(1);
    let allowed = |key: &str| {
        !key.rsplit_once('_').is_some_and(|(kind, index)| {
            matches!(kind, "candle" | "door") && index.parse::<usize>().is_ok_and(|n| n > 24)
        })
    };
    let meta = &mut platform.metadata;
    meta.objectives.retain(|key, _| allowed(key));
    meta.markers.retain(|key, _| allowed(key));
    meta.markers.get_mut("lock_1").unwrap().label = "In the study".into();
    meta.players.max = 8;
    let world = maps.stage_platform(&platform).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, &f.ctx.principal.scope, "Study", None, &world)?))
        .unwrap();
    json!({"map":map.id, "branch":"main", "revision":world.id()})
}

// A corridor well outside the generated manor. The only route to the
// vaults bends round a wall. Closing the gap cuts off all twelve.
fn corridor(closed: bool) -> Platform {
    use atoll_world::MapBounds;

    let mut map = manor::generate(1).metadata;
    map.dimensions
        .get_mut("minecraft:overworld")
        .unwrap()
        .bounds = Some(MapBounds {
        min: [200, 63, 0],
        max: [223, 68, 6],
    });
    map.paths.clear();
    map.regions.clear();
    map.players.max = 7;
    map.spawns.retain(|name, spawn| {
        let Some((group, n)) = name.split_once('_') else {
            return false;
        };
        let Ok(n) = n.parse::<u32>() else {
            return false;
        };
        let x = match group {
            "ghost" if n <= 3 => 220.5,
            "haunted" if n <= 4 => 201.5,
            _ => return false,
        };
        spawn.position.xyz = [x, 64., f64::from(n) + 0.5];
        true
    });
    map.objectives.retain(|name, objective| {
        if name == "lamp_1" {
            objective.position.xyz = [202.5, 66., 0.5];
            return true;
        }
        let Some(n) = name
            .strip_prefix("lock_")
            .and_then(|n| n.parse::<u32>().ok())
        else {
            return false;
        };
        objective.position.xyz = [206.5 + f64::from(n), 65., 0.5];
        n <= 12
    });
    map.markers.retain(|name, marker| {
        if let Some(lock) = map.objectives.get(name).filter(|o| o.kind == "lock") {
            marker.position.xyz = [lock.position.xyz[0], 64., 1.5];
            return true;
        }
        false
    });
    Platform {
        spawn: [201, 64, 1],
        metadata: map,
        blocks: vec![
            Cuboid {
                min: [200, 63, 0],
                max: [223, 63, 6],
                block: "minecraft:stone",
            },
            // The vaults have a brick walkway. It must pass both the
            // standing marker check and the planner's test for solid ground.
            Cuboid {
                min: [207, 63, 1],
                max: [218, 63, 1],
                block: "minecraft:deepslate_bricks",
            },
            Cuboid {
                min: [205, 64, 0],
                max: [205, 68, if closed { 6 } else { 5 }],
                block: "minecraft:stone",
            },
        ],
    }
}

fn gallery(f: &Fixture, house: &Platform) -> Value {
    let maps = MapStore::new(f.store.clone());
    let world = maps.stage_platform(house).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, &f.ctx.principal.scope, "Gallery", None, &world)?))
        .unwrap();
    json!({"map":map.id, "branch":"main", "revision":world.id()})
}

#[tokio::test]
async fn solo_draws_keep_a_doorway_open_even_when_two_vaults_can_seal_the_wall() {
    let f = Fixture::new().await;
    let mut map = corridor(false);
    // Two openings in the dividing wall. Even the doorway vaults have
    // their markers on the far side, reached through the other opening.
    map.blocks.retain(|wall| wall.min[0] != 205);
    for (lo, hi) in [(0, 0), (2, 4), (6, 6)] {
        map.blocks.push(Cuboid {
            min: [205, 64, lo],
            max: [205, 68, hi],
            block: "minecraft:stone",
        });
    }
    for (id, z) in [("lock_1", 1.5), ("lock_2", 5.5)] {
        let vault = map.metadata.objectives.get_mut(id).unwrap();
        vault.position.xyz = [205.5, 65., z];
        map.metadata.markers.get_mut(id).unwrap().position.xyz = [206.5, 64., z];
    }
    let revision = gallery(&f, &map);
    for (key, keys) in [("single", 1_usize), ("pair", 2)] {
        let mut setup = house(key);
        setup["map"] = revision.clone();
        setup["values"] = json!({"players":1,"numbers":{"keys":keys,"quota":100}});
        let built = f.change("game.scaffold", setup).await;
        assert_eq!(built["manifest"]["scenario"]["players"], 1);
        let rows = built["manifest"]["guest"]["settings"]["vault_draws"]
            .as_str()
            .unwrap();
        for row in rows.split(';') {
            let sites: Vec<_> = row.split(',').collect();
            assert_eq!(sites.len(), keys);
            assert!(!(sites.contains(&"0") && sites.contains(&"1")), "{row}");
        }
    }
}

#[tokio::test]
async fn a_vault_cannot_seal_off_another_even_when_the_preview_can_win() {
    let f = Fixture::new().await;
    let mut map = corridor(false);
    // The eleventh vault fills the only doorway to the twelfth. Even if
    // both appear in the preview, three of the four vaults still suffice.
    let vault = map.metadata.objectives.get_mut("lock_11").unwrap();
    vault.position.xyz = [217.5, 65., 2.5];
    map.metadata
        .markers
        .get_mut("lock_11")
        .unwrap()
        .position
        .xyz = [216.5, 64., 2.5];
    for (lo, hi) in [(0, 1), (3, 6)] {
        map.blocks.push(Cuboid {
            min: [217, 64, lo],
            max: [217, 68, hi],
            block: "minecraft:stone",
        });
    }
    let mut setup = house("gallery");
    setup["map"] = gallery(&f, &map);
    let choice = json!({"map":setup["map"]["map"], "branch":"main", "game":"ghost-house"});
    let shown = f.read("map.metadata", choice).await;
    let error = f.refused("game.scaffold", setup.clone()).await;
    assert!(error.message.contains("cannot reach lock_12"), "{error:?}");
    // The picker does not know how many vaults the game will draw.
    assert!(shown["game_problem"].is_null());
    assert_eq!(f.read("game.list", json!({})).await, json!([]));

    // A replacement script can skip the vaults. It cannot certify this map.
    let mut valid = house("gallery");
    valid["map"] = gallery(&f, &corridor(false));
    f.change("game.scaffold", valid).await;
    let bytes = b"component of an author";
    f.change("game.build.push", json!({
        "key":"gallery","upload":f.upload(bytes).await, "digest":BlobId::digest(bytes),
        "scenario":{"players":1,"steps":[{"act":{"do":"wait","ticks":5}}],"expect":{"end":"winner"}},
    })).await;
    let rejected = f.refused("game.scaffold", setup).await;
    assert_eq!(rejected.message, error.message);
}

#[tokio::test]
async fn a_second_haunted_start_cannot_strand_half_the_keys() {
    let f = Fixture::new().await;
    let mut map = corridor(false);
    // The second start has a floor and headroom, but no way out. With
    // three players the first haunted player has only three of five needed.
    let second = map.metadata.spawns.get_mut("haunted_2").unwrap();
    second.position.xyz = [210.5, 64., 4.5];
    for (x, z) in [(209, 4), (211, 4), (210, 3), (210, 5)] {
        map.blocks.push(Cuboid {
            min: [x, 64, z],
            max: [x, 68, z],
            block: "minecraft:stone",
        });
    }
    let mut setup = house("gallery");
    setup["map"] = gallery(&f, &map);
    setup["values"] = json!({"players":3});
    let error = f.refused("game.scaffold", setup.clone()).await;
    assert!(error.message.contains("haunted_2"), "{error:?}");
    assert_eq!(f.read("game.list", json!({})).await, json!([]));
    setup["values"] = json!({"players":2});
    f.change("game.scaffold", setup).await;
}

#[tokio::test]
async fn scaffold_trial_and_evidence_use_one_walk_on_the_saved_floor() {
    use atoll_ops::games::{Act, BuildManifest};

    let f = Fixture::new().await;
    let mut setup = house("gallery");
    setup["map"] = gallery(&f, &corridor(true));
    let error = f.refused("game.scaffold", setup.clone()).await;
    assert!(error.message.contains("cannot reach lock_"), "{error:?}");
    assert_eq!(f.read("game.list", json!({})).await, json!([]));

    setup["map"] = gallery(&f, &corridor(false));
    let written = f.change("game.scaffold", setup).await;
    let built: BuildManifest = serde_json::from_value(written["manifest"].clone()).unwrap();
    assert!(built.scenario.steps.iter().any(|s| matches!(&s.act,
        Act::Walk { to } if to.offset[2] >= 6.0
    )));
    let report = f.test("gallery").await;
    assert_eq!(report["passed"], true, "{report}");
    let trial = f.lab.trials.lock().unwrap().last().unwrap().clone();
    assert_eq!(trial.world, built.world);
    assert_eq!(trial.scenario, built.scenario);
    let evidence = serde_json::to_vec(&(
        SUITE_VERSION,
        built.template,
        trial.world,
        &trial.manifest.settings,
        trial.seed,
        &trial.scenario,
    ))
    .unwrap();
    assert_eq!(
        report["report"]["candidate"]["scenario"],
        json!(BlobId::digest(&evidence))
    );

    let bytes = b"component of an author";
    let script =
        json!({"players":1,"steps":[{"act":{"do":"wait","ticks":5}}],"expect":{"end":"winner"}});
    f.change("game.build.push", json!({
        "key":"gallery","upload":f.upload(bytes).await, "digest":BlobId::digest(bytes), "scenario":script,
    })).await;
    assert_eq!(f.test("gallery").await["report"]["suite"], "author");
    assert_eq!(
        f.lab
            .trials
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .scenario
            .steps
            .len(),
        1
    );
    let push =
        json!({"key":"gallery","upload":f.upload(bytes).await, "digest":BlobId::digest(bytes)});
    let preview = f
        .call("game.build.push", Mode::DryRun, &push)
        .await
        .unwrap();
    assert_eq!(
        preview["changes"]["after"]["scenario"],
        json!(trial.scenario)
    );
    f.change("game.build.push", push).await;
    assert_eq!(f.test("gallery").await["report"]["suite"], "template");
    assert_eq!(
        f.lab.trials.lock().unwrap().last().unwrap().scenario,
        trial.scenario
    );
}

async fn rename_marker(f: &Fixture, mut branch: Value, label: &str) -> Value {
    let reference = json!({"map":branch["map"], "branch":branch["branch"]});
    let current = f.read("map.metadata", reference).await;
    branch["metadata"] = current["metadata"].clone();
    branch["metadata"]["markers"]["lock_1"]["label"] = json!(label);
    let next = f.change("map.metadata.update", branch.clone()).await;
    json!({"map":branch["map"], "branch":branch["branch"], "revision":next["revision"]})
}

#[tokio::test]
async fn two_games_pin_a_branch_and_only_an_explicit_choice_follows_a_save() {
    let f = Fixture::new().await;
    let main = saved(&f);
    f.change(
        "map.branch",
        json!({"map":main["map"], "branch":"main", "name":"west"}),
    )
    .await;
    let mut branch = main.clone();
    branch["branch"] = json!("west");
    let first = rename_marker(&f, branch, "West wing").await;
    let mut chosen = house("night");
    chosen["map"] = json!({"map":main["map"], "branch":"west"});
    let one = f.change("game.scaffold", chosen.clone()).await;
    assert_eq!(one["manifest"]["world"], first["revision"]);
    assert_eq!(one["source_map"], first);
    let key = json!({"key":"night"});
    let game = f.read("game.get", key.clone()).await;
    assert_eq!(game["values"]["players"], 8);
    assert_eq!(game["source_map"]["newer"], false);
    assert_eq!(game["source_map"]["branch"], "west");
    assert_eq!(game["candidate"]["world"], first["revision"]);
    let before = f.test("night").await;
    assert_eq!(before["passed"], true, "{before}");
    let deploy = f.call("game.deploy", Mode::DryRun, &key).await.unwrap();
    assert_eq!(deploy["changes"]["world"], first["revision"]);
    f.change("game.publish", key.clone()).await;

    let mut second = house("day");
    second["map"] = first.clone();
    let two = f.change("game.scaffold", second).await;
    assert_eq!(two["manifest"]["world"], first["revision"]);
    let copies = f.read("map.list", json!({})).await;
    assert_eq!(copies.as_array().unwrap().len(), 3);
    let newer = rename_marker(&f, first.clone(), "Library").await;
    let game = f.read("game.get", key.clone()).await;
    assert_eq!(game["source_map"]["newer"], true);
    assert_eq!(game["candidate"], before["report"]["candidate"]);
    let repeated = f.change("game.scaffold", house("night")).await;
    assert_eq!(repeated["manifest"], one["manifest"]);
    assert_eq!(repeated["entries"], json!([]));
    let updated = f.change("game.scaffold", chosen).await;
    assert_eq!(updated["manifest"]["world"], newer["revision"]);
    let game = f.read("game.get", key).await;
    assert_eq!(game["source_map"]["newer"], false);
    assert_eq!(game["releasable"], false);
    // A label edit leaves all the bot movements unchanged, but their evidence
    // must name the actual revision, including this change to its description.
    assert_ne!(
        game["candidate"]["scenario"],
        before["report"]["candidate"]["scenario"]
    );
    let other = f.read("game.get", json!({"key":"day"})).await;
    assert_eq!(other["candidate"]["world"], first["revision"]);
    let mut reset = house("night");
    reset["map"] = json!("template");
    let built = f.change("game.scaffold", reset).await;
    assert_ne!(built["manifest"]["world"], newer["revision"]);
    assert!(f.read("game.get", json!({"key":"night"})).await["source_map"].is_null());
    let original = f
        .read("map.list", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|map| map["id"] == main["map"])
        .unwrap()
        .clone();
    assert_eq!(original["branches"]["main"], main["revision"]);
    assert_eq!(original["branches"]["west"], newer["revision"]);
    let index = f.read("map.release.list", json!({"map":main["map"]})).await;
    assert!(index["profile"].is_null(), "{index}");

    // The old report still refers to the first world after a template reset.
    let other = f.agent();
    f.change("map.access.set", json!({"map":main["map"], "version":0,
        "policy":{"world":{(f.ctx.principal.id.clone()):["read","edit","admin","release","review"]}}
    })).await;
    let hidden = other.read("game.get", json!({"key":"night"})).await;
    assert_eq!(hidden["reports"], json!([]));
    let denied = other
        .call(
            "game.report",
            Mode::default(),
            &json!({"key":"night","id":before["report"]["id"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    assert_eq!(f.read("game.report", json!({"key":"night"})).await, before);
}

#[tokio::test]
async fn the_saved_route_is_bound_to_the_rules_even_when_the_bot_walk_is_unchanged() {
    let f = Fixture::new().await;
    let mut setup = house("night");
    setup["map"] = saved(&f);
    let key = json!({"key":"night"});
    f.change("game.scaffold", setup.clone()).await;
    let original = f.read("game.get", key.clone()).await;
    setup["values"] = json!({"numbers":{"night_minutes":10}});
    f.change("game.scaffold", setup).await;
    let edited = f.read("game.get", key).await;
    assert_eq!(edited["candidate"]["world"], original["candidate"]["world"]);
    assert_ne!(
        edited["candidate"]["scenario"],
        original["candidate"]["scenario"]
    );
}

#[tokio::test]
async fn changing_the_branch_or_its_policy_invalidates_a_plan_and_hides_the_map() {
    let f = Fixture::new().await;
    let mut game = house("night");
    let first = saved(&f);
    game["map"] = json!({"map":first["map"],"branch":"main"});
    let apply = async |plan: Plan| {
        f.ops
            .dispatch(
                &f.ctx.fresh(),
                "game.scaffold",
                Call {
                    mode: Mode::Apply,
                    input: game.clone(),
                    plan_id: Some(plan.plan_id),
                },
            )
            .await
            .unwrap_err()
    };
    let plan = async || {
        serde_json::from_value::<Plan>(f.call("game.scaffold", Mode::Plan, &game).await.unwrap())
            .unwrap()
    };
    let stale = plan().await;
    let changes = &stale.impact.changes;
    assert!(changes["manifest"]["guest"].is_null());
    assert!(changes["manifest"]["scenario"].is_null());
    assert!(changes["entry"]["map"].is_null());
    assert_eq!(changes["manifest"]["world"], first["revision"]);
    rename_marker(&f, first.clone(), "The cellar").await;
    assert_eq!(apply(stale).await.code, ErrorCode::Conflict);
    let mut old = game.clone();
    old["map"] = first.clone();
    assert_eq!(
        f.refused("game.scaffold", old).await.code,
        ErrorCode::Conflict
    );
    assert_eq!(
        f.read("map.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    f.change("game.scaffold", game.clone()).await;
    let stale = plan().await;
    let other = f.agent();
    f.change("map.access.set", json!({"map":first["map"], "version":0,
        "policy":{"world":{(f.ctx.principal.id.clone()):["read","edit","admin","release","review"]}}
    })).await;
    assert_eq!(apply(stale).await.code, ErrorCode::Conflict);
    for (name, input) in [
        ("game.scaffold", game.clone()),
        ("game.scaffold", house("night")),
        ("game.get", json!({"key":"night"})),
        ("game.report", json!({"key":"night"})),
        ("game.test", json!({"key":"night"})),
    ] {
        let error = other.call(name, Mode::DryRun, &input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{name}: {error}");
        assert!(!error.message.contains("lock_"));
    }
    assert_eq!(other.read("game.list", json!({})).await, json!([]));
    let mut new_game = house("other");
    new_game["map"] = game["map"].clone();
    let denied = other
        .call("game.scaffold", Mode::DryRun, &new_game)
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn editing_the_game_copy_and_the_source_does_not_prevent_a_seed_change() {
    let f = Fixture::new().await;
    let source = saved(&f);
    let mut setup = house("night");
    setup["map"] = source.clone();
    f.change("game.scaffold", setup).await;
    let copy = game_copy(&f, &source).await;
    let edit = rename_marker(&f, copy.clone(), "A builder's edit").await;
    rename_marker(&f, source.clone(), "A different source edit").await;
    let mut change = house("night");
    change["seed"] = json!(2);
    let result = f.change("game.scaffold", change).await;
    assert_eq!(result["manifest"]["world"], source["revision"]);
    assert_eq!(result["source_map"], source);
    let read = f
        .read("map.metadata", json!({"map":copy["map"],"branch":"main"}))
        .await;
    assert_eq!(read["revision"], edit["revision"]);
    assert_eq!(
        f.read("map.list", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

async fn game_copy(f: &Fixture, source: &Value) -> Value {
    let maps = f.read("map.list", json!({})).await;
    let copy = maps
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] != source["map"])
        .unwrap();
    json!({"map":copy["id"],"branch":"main","revision":copy["branches"]["main"]})
}

#[tokio::test]
async fn a_seed_change_leaves_an_independent_review_publishable() {
    let f = Fixture::new().await;
    let source = saved(&f);
    let mut setup = house("night");
    setup["map"] = source.clone();
    f.change("game.scaffold", setup).await;
    let mut copy = game_copy(&f, &source).await;
    f.change(
        "map.branch",
        json!({"map":copy["map"],"branch":"main","name":"east"}),
    )
    .await;
    copy["branch"] = json!("east");
    let edited = rename_marker(&f, copy, "A review").await;
    let key = f.change("map.candidate.submit", edited).await["key"].clone();
    let report = f.change("map.candidate.validate", key.clone()).await;
    f.change(
        "map.candidate.review",
        json!({"key":key,"decision":"approve"}),
    )
    .await;
    let mut change = house("night");
    change["seed"] = json!(2);
    f.change("game.scaffold", change).await;
    let release = f
        .change(
            "map.release.publish",
            json!({"key":key,"evidence":report["digest"]}),
        )
        .await;
    assert_eq!(release["candidate"], key);
    assert_eq!(release["approvals"][0]["key"], key);
}

#[tokio::test]
async fn discarding_a_map_change_restores_the_published_selection_and_next_scaffold() {
    let f = Fixture::new().await;
    let key = json!({"key":"night"});
    let mut setup = house("night");
    let first = saved(&f);
    setup["map"] = first.clone();
    let written = f.change("game.scaffold", setup.clone()).await;
    let tested = f.test("night").await;
    f.change("game.publish", key.clone()).await;
    let second = rename_marker(&f, first.clone(), "Hall").await;
    setup["map"] = second;
    setup["seed"] = json!(2);
    let changed = f.change("game.scaffold", setup.clone()).await;
    let draft = &changed["draft_id"];
    setup["name"] = json!("Another edit");
    f.change("game.scaffold", setup).await;
    f.change(
        "kraken.draft.discard",
        json!({
            "draft_id":draft, "expected":f.version(draft).await
        }),
    )
    .await;
    let view = f.read("game.get", key).await;
    assert_eq!(view["source_map"]["revision"], first["revision"]);
    assert_eq!(view["source_map"]["newer"], true);
    assert_eq!(view["candidate"], tested["report"]["candidate"]);
    assert_eq!(view["releasable"], true);
    let repeated = f.change("game.scaffold", house("night")).await;
    assert_eq!(repeated["source_map"], first);
    assert_eq!(repeated["manifest"], written["manifest"]);
    assert_eq!(repeated["entries"], json!([]));
}

#[tokio::test]
async fn discarding_a_seed_change_reuses_the_original_release_on_the_same_copy() {
    let f = Fixture::new().await;
    let key = json!({"key":"night"});
    let mut setup = house("night");
    setup["map"] = saved(&f);
    f.change("game.scaffold", setup).await;
    let tested = f.test("night").await;
    f.change("game.publish", key.clone()).await;
    let mut changed = house("night");
    changed["seed"] = json!(2);
    let next = f.change("game.scaffold", changed.clone()).await;
    let draft = &next["draft_id"];
    f.change(
        "kraken.draft.discard",
        json!({
            "draft_id":draft, "expected":f.version(draft).await
        }),
    )
    .await;
    let preview = async |input| f.call("game.scaffold", Mode::DryRun, &input).await.unwrap();
    assert!(preview(house("night")).await["changes"]["map_release"].is_null());
    assert!(preview(changed).await["changes"]["map_release"].is_object());
    let restored = f.change("game.scaffold", house("night")).await;
    assert_eq!(restored["entries"], json!([]));
    let game = f.read("game.get", key).await;
    assert_eq!(game["candidate"], tested["report"]["candidate"]);
    assert_eq!(game["releasable"], true);
}

#[tokio::test]
async fn development_rooms_follow_the_saved_roster_and_seed_in_both_directions() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let network = json!({"network_id": f.network()});
    let key = json!({"key":"night"});
    let mut setup = house("night");
    let first = saved(&f);
    let mut edit = first.clone();
    edit["metadata"] = f
        .read("map.metadata", json!({"map":first["map"],"branch":"main"}))
        .await["metadata"]
        .clone();
    edit["metadata"]["players"]["max"] = json!(1);
    f.change("map.metadata.update", edit).await;
    setup["map"] = json!({"map":first["map"],"branch":"main"});
    f.change("game.scaffold", setup.clone()).await;
    f.test("night").await;
    f.change("game.deploy", key.clone()).await;
    let view = f.read("game.get", key.clone()).await;
    f.stop(node, &view["group_id"]).await;
    let room =
        async || f.read("queue.settings.get", network.clone()).await["policy"]["rooms"][0].clone();
    assert_eq!(room().await["capacity"], 1);
    setup["map"] = saved(&f);
    setup["seed"] = json!(7);
    f.change("game.scaffold", setup).await;
    f.test("night").await;
    f.change("game.deploy", key.clone()).await;
    let larger = room().await;
    assert_eq!(larger["capacity"], 8);
    assert_eq!(larger["shorten_at"], 8);
    assert_eq!(larger["matchmaking"]["team_size"], 8);
    assert_eq!(larger["matchmaking"]["seed"], 7);
    f.change("game.rollback", key).await;
    let restored = room().await;
    assert_eq!(restored["capacity"], 1);
    assert_eq!(restored["matchmaking"]["team_size"], 1);
    assert_eq!(restored["matchmaking"]["seed"], 1);
    assert_eq!(restored["matchmaking"]["revision"], 3);
}

#[tokio::test]
async fn rolling_back_a_development_build_restores_the_pinned_world_and_checks_its_access() {
    let f = Fixture::new().await;
    let node = f.servers(false).await;
    let key = json!({"key":"night"});
    let mut setup = house("night");
    let map = saved(&f);
    setup["map"] = map.clone();
    f.change("game.scaffold", setup.clone()).await;
    let tested = f.test("night").await;
    let first = f.change("game.deploy", key.clone()).await;
    assert_eq!(tested["report"]["candidate"]["world"], map["revision"]);
    assert_eq!(first["candidate"], tested["report"]["digest"]);
    let game = f.read("game.get", key.clone()).await;
    f.stop(node, &game["group_id"]).await;

    rename_marker(&f, map.clone(), "An edit after deployment").await;
    setup["map"] = json!("template");
    f.change("game.scaffold", setup).await;
    f.test("night").await;
    let second = f.change("game.deploy", key.clone()).await;
    assert_ne!(second["candidate"], first["candidate"]);
    f.change("map.access.set", json!({"map":map["map"], "version":0,
        "policy":{"world":{(f.ctx.principal.id.clone()):["read","edit","admin","release","review"]}}
    })).await;
    let denied = f.agent().refused("game.rollback", key.clone()).await;
    assert_eq!(denied.code, ErrorCode::Forbidden, "{denied}");
    let restored = f.change("game.rollback", key).await;
    assert_eq!(restored["revision"], first["revision"]);
    assert_eq!(restored["candidate"], first["candidate"]);
}

#[tokio::test]
async fn a_denied_release_rolls_back_the_copy_and_the_game_together() {
    let f = Fixture::new().await;
    let mut game = house("restricted");
    let branch = saved(&f);
    game["map"] = branch.clone();
    let policy = |version: u64, actions: &[&str]| {
        json!({"map":branch["map"], "version":version,
            "policy":{"world":{(f.ctx.principal.id.clone()):actions}}})
    };
    // The creator may copy the map. The copy inherits the same restrictions,
    // so the subsequent release must fail inside the writer.
    let restricted = f
        .change("map.access.set", policy(0, &["read", "admin"]))
        .await;
    let before = f.read("map.list", json!({})).await;
    let error = f.refused("game.scaffold", game.clone()).await;
    assert_eq!(error.code, ErrorCode::Forbidden, "{error}");
    assert_eq!(f.read("map.list", json!({})).await, before);
    assert_eq!(f.read("game.list", json!({})).await, json!([]));

    f.change(
        "map.access.set",
        policy(
            restricted["version"].as_u64().unwrap(),
            &["read", "edit", "admin", "release", "review"],
        ),
    )
    .await;
    let written = f.change("game.scaffold", game).await;
    assert_eq!(written["source_map"], branch);
    let maps = f.read("map.list", json!({})).await;
    assert_eq!(maps.as_array().unwrap().len(), 2);
    assert_eq!(f.agent().read("map.list", json!({})).await, json!([]));
}

#[tokio::test]
async fn a_builder_gets_one_message_for_all_missing_places() {
    let f = Fixture::new().await;
    let map = f
        .change("map.create", json!({"name":"Empty","generator":"void"}))
        .await;
    let mut game = house("night");
    game["map"] = json!({"map":map["id"], "branch":"main"});
    let error = f.refused("game.scaffold", game.clone()).await;
    assert_eq!(error.code, ErrorCode::InvalidInput);
    for text in [
        "4 haunted starts",
        "3 ghost starts",
        "12 key blocks",
        "1 lamp",
        "lock_",
        "lamp_",
    ] {
        assert!(error.message.contains(text), "{error}");
    }
    assert_eq!(error.details["path"], "/map");
    game["template"] = json!("parkour");
    let error = f.refused("game.scaffold", game).await;
    assert!(error.message.contains("only the map it builds"), "{error}");
    assert_eq!(f.read("game.list", json!({})).await, json!([]));
}

#[tokio::test]
async fn the_picker_and_scaffold_report_blocked_and_unsupported_standing_markers_together() {
    let f = Fixture::new().await;
    let maps = MapStore::new(f.store.clone());
    let mut platform = manor::generate(1);
    for (n, height, block) in [
        (1, 0, "minecraft:stone"),
        (2, 1, "minecraft:stone"),
        (3, -1, "minecraft:air"),
    ] {
        let marker = &platform.metadata.markers[&format!("lock_{n}")];
        let mut at = marker.position.xyz.map(|n| n.floor() as i32);
        at[1] += height;
        platform.blocks.push(atoll_world::Cuboid {
            min: at,
            max: at,
            block,
        });
    }
    let world = maps.stage_platform(&platform).unwrap();
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, &f.ctx.principal.scope, "Crypt", None, &world)?))
        .unwrap();
    let reference = json!({"map":map.id,"branch":"main"});
    let mut preview = reference.clone();
    preview["game"] = json!("ghost-house");
    let shown = f.read("map.metadata", preview).await;
    let mut game = house("crypt");
    game["map"] = reference.clone();
    let problem = f.refused("game.scaffold", game).await;
    assert_eq!(shown["game_problem"], problem.message);
    assert!(
        problem.message.contains("3 problems with lock_…")
            && problem.message.contains("two clear blocks"),
        "{problem}"
    );
    assert!(
        f.read("map.metadata", reference)
            .await
            .get("game_problem")
            .is_none()
    );
    assert_eq!(f.read("game.list", json!({})).await, json!([]));
}

/// Compare a full plan and apply on the largest lit footprint. Setup and
/// imports are outside the clock. Keep timings out of CI assertions.
#[tokio::test]
#[ignore = "manual scaffold timing on the shared runner"]
async fn time_a_large_saved_arena_with_history() {
    let f = Fixture::new().await;
    let maps = MapStore::new(f.store.clone());
    let mut platform = manor::generate(1);
    platform.blocks.push(atoll_world::Cuboid {
        min: [-128, 40, -128],
        max: [127, 40, 127],
        block: "minecraft:stone",
    });
    let world = maps.stage_platform(&platform).unwrap();
    let scope = &f.ctx.principal.scope;
    let map = f
        .store
        .write(|tx| Ok(maps.create(tx, scope, "Estate", None, &world)?))
        .unwrap();
    let mut revision = world.id();
    for edit in 1..=48 {
        platform.metadata.markers.get_mut("lock_1").unwrap().label = format!("Room {edit}");
        revision = maps
            .update_metadata(scope, map.id, "main", revision, &platform.metadata)
            .unwrap();
    }
    let chunks: usize = maps
        .manifest(revision)
        .unwrap()
        .regions
        .values()
        .map(|&id| maps.index(id).unwrap().slots.len())
        .sum();
    assert_eq!(chunks, 576);
    let bytes = maps.release_size(revision).unwrap();
    let mut setup = house("estate");
    setup["map"] = json!({"map":map.id,"branch":"main"});
    setup["values"] = json!({"dynamic_light":false});
    let start = std::time::Instant::now();
    let game = f.change("game.scaffold", setup).await;
    let elapsed = start.elapsed();
    assert_eq!(game["manifest"]["world"], json!(revision));
    eprintln!(
        "saved arena: {chunks} chunks, {bytes} bytes, 48 prior versions, plan + apply {elapsed:?}"
    );
}
