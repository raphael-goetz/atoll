use serde_json::{Value as Json, json};

use super::*;
use crate::builtin::{BindingCatalog, validation::Target};

fn example(n: usize) -> Json {
    let source = include_str!("../../../../../docs/development/kraken-games.md")
        .split("```json\n")
        .nth(n)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    serde_json::from_str(source).unwrap()
}

fn target(schema: &str, revision: u64, payload: Json) -> Target {
    Target {
        schema: schema.into(),
        schema_version: if schema == GAME { GAME_VERSION } else { 1 },
        revision,
        payload,
    }
}

#[test]
fn documented_definitions_match_editor_schemas_and_typed_settings() {
    let catalog = BindingCatalog::default().schemas();
    for (n, family) in [(1, GAME), (2, GAME), (3, MAP)] {
        let payload = example(n);
        let schema = catalog.iter().find(|s| s.id == family).unwrap();
        schema.validate_shape(&payload).unwrap();
        if family == MAP {
            decode::<Map>(&payload).unwrap().validate().unwrap();
        } else {
            let game = decode::<Game>(&payload).unwrap();
            game.validate().unwrap();
            let shape = game.settings_json_schema();
            let validator = jsonschema::validator_for(&shape).unwrap();
            assert!(validator.is_valid(&payload["settings"]));
            assert!(!validator.is_valid(&json!({"unexpected": true})));
        }
    }
    let duel: Game = decode(&example(2)).unwrap();
    let settings = duel.typed_settings().unwrap();
    assert_eq!(settings["rounds"], SettingValue::Integer(3));
    assert_eq!(settings["friendly_fire"], SettingValue::Boolean(false));
    assert!(matches!(
        &settings["kit"],
        SettingValue::Reference(dependency) if dependency.kind == crate::builtin::KIT
    ));
    assert_eq!(
        duel.settings_json_schema()["properties"]["kit"]["x-atoll-reference"],
        "atoll.kit"
    );
    assert_eq!(duel.settings_json_schema()["required"], json!(["kit"]));
}

#[test]
fn game_errors_identify_the_exact_field() {
    for (path, replacement, expected) in [
        ("/initial_phase", json!("missing"), "/initial_phase"),
        ("/phases/countdown", json!(["results"]), "/phases/fight"),
        ("/phases/fight", json!(["unknown"]), "/phases/fight/0"),
        ("/phases/results", json!(["fight"]), "/phases/countdown"),
        ("/players/min", json!(5), "/players/max"),
        ("/teams/red", json!({"min": 1, "max": 1}), "/teams"),
        (
            "/map/spawns/red_1/team",
            json!("gold"),
            "/map/spawns/red_1/team",
        ),
        (
            "/loot_tables/supply/0/weight",
            json!(0),
            "/loot_tables/supply/0/weight",
        ),
        (
            "/loot_tables/supply/1/weight",
            json!(u32::MAX),
            "/loot_tables/supply/1/weight",
        ),
        ("/settings", json!({}), "/settings/kit"),
        ("/settings/kit", json!(true), "/settings/kit"),
        ("/dependencies/0/kind", json!(""), "/dependencies/0/kind"),
        (
            "/settings_schema/kit/target",
            json!("two words"),
            "/settings_schema/kit/target",
        ),
        (
            "/settings_schema/rounds/default",
            json!(10),
            "/settings_schema/rounds/default",
        ),
    ] {
        let mut payload = example(2);
        *payload.pointer_mut(path).unwrap() = replacement;
        let error = decode::<Game>(&payload).unwrap().validate().unwrap_err();
        assert_eq!(error.path, expected, "{path}");
    }
}

#[test]
fn match_pins_accept_network_types_and_keep_secondary_maps_independent() {
    let game_id = ContentId::generate();
    let prize = ContentId::generate();
    let course = ContentId::generate();
    let second_map = ContentId::generate();
    let mut payload = example(1);
    payload["settings_schema"]["prize"] =
        json!({"kind":"reference","target":"league.prize","default":prize});
    payload["dependencies"] = json!([
        {"kind":"league.course","id":course},
        {"kind":MAP,"id":second_map}
    ]);
    let game: Game = decode(&payload).unwrap();
    let mut targets = Targets::from([
        (game_id, target(GAME, 1, payload.clone())),
        (game.map.id, target(MAP, 1, example(3))),
        (second_map, target(MAP, 9, example(3))),
        (course, target("league.course", 3, json!({}))),
        (prize, target("league.prize", 8, json!({}))),
    ]);
    targets.get_mut(&prize).unwrap().schema_version = 4;
    let schema = BindingCatalog::default()
        .schemas()
        .into_iter()
        .find(|schema| schema.id == GAME)
        .unwrap();
    let check = |targets: &Targets| {
        crate::builtin::validation::check(&schema, &payload, targets, &|_| false)
    };
    check(&targets).unwrap();
    let pins = MatchPins::resolve(game_id, &targets).unwrap();
    assert_eq!(pins.map.revision, 1);
    assert_eq!(
        pins.dependencies,
        BTreeMap::from([(prize, 8), (course, 3), (second_map, 9)])
    );
    targets.get_mut(&prize).unwrap().schema = "league.course".into();
    for problem in [
        check(&targets).unwrap_err(),
        MatchPins::resolve(game_id, &targets).unwrap_err(),
    ] {
        assert_eq!(problem.path, "/settings_schema/prize/default");
    }
}

#[test]
fn settings_evolution_preserves_the_guest_contract() {
    let old: Game = decode(&example(1)).unwrap();
    let mut next = example(1);
    next["settings_schema"]["time_limit"]["max"] = json!(600);
    next["settings_schema"]["random_start"] = json!({"kind": "boolean", "default": false});
    let compatible: Game = decode(&next).unwrap();
    old.compatible(&compatible).unwrap();
    assert_eq!(compatible.component, old.component);
    assert_eq!(
        compatible.typed_settings().unwrap()["random_start"],
        SettingValue::Boolean(false)
    );
    next["settings_schema"]["random_start"] = json!({"kind": "boolean"});
    assert_eq!(
        old.compatible(&decode(&next).unwrap()).unwrap_err().path,
        "/settings_schema/random_start"
    );
    for schema in [
        json!({}),
        json!({"time_limit": {"kind": "integer", "min": 31, "max": 300, "default": 120}}),
        json!({"time_limit": {"kind": "integer", "min": 30, "max": 300}}),
        json!({"time_limit": {"kind": "boolean", "default": true}}),
    ] {
        next["settings_schema"] = schema;
        assert_eq!(
            old.compatible(&decode(&next).unwrap()).unwrap_err().path,
            "/settings_schema/time_limit"
        );
    }
}

#[test]
fn roster_and_guest_event_changes_need_compatible_contracts() {
    let game: Game = decode(&example(1)).unwrap();
    let mut next = game.clone();
    next.events.clear();
    assert_eq!(game.compatible(&next).unwrap_err().path, "/events");

    let duel: Game = decode(&example(2)).unwrap();
    let mut expanded = duel.clone();
    expanded.players.max = 5;
    expanded.teams.get_mut("red").unwrap().max = 3;
    duel.compatible(&expanded).unwrap();
    let mut changed = expanded.clone();
    changed.teams.get_mut("red").unwrap().max = 2;
    assert_eq!(
        expanded.compatible(&changed).unwrap_err().path,
        "/teams/red/max"
    );
    changed.teams.remove("blue");
    assert_eq!(
        expanded.compatible(&changed).unwrap_err().path,
        "/teams/blue"
    );
    assert_eq!(
        changed.compatible(&expanded).unwrap_err().path,
        "/teams/blue"
    );
}

#[test]
fn map_checks_cover_safety_capacity_and_objective_bounds() {
    for (pointer, value, path) in [
        (
            "/spawns/start/clear_headroom",
            json!(false),
            "/spawns/start/clear_headroom",
        ),
        (
            "/spawns/start/safe_floor",
            json!(false),
            "/spawns/start/safe_floor",
        ),
        ("/players/max", json!(2), "/spawns"),
        (
            "/spawns/start/position/xyz",
            json!([-16.1, 0, 0]),
            "/spawns/start/position/xyz",
        ),
    ] {
        let mut payload = example(3);
        *payload.pointer_mut(pointer).unwrap() = value;
        let map: Map = decode(&payload).unwrap();
        assert_eq!(map.validate().unwrap_err().path, path);
    }
    let mut payload = example(3);
    payload["objectives"] =
        json!({"flag": {"dimension": "minecraft:overworld", "xyz": [0, 97, 0]}});
    let map: Map = decode(&payload).unwrap();
    assert_eq!(map.validate().unwrap_err().path, "/objectives/flag/xyz");
}

#[test]
fn frozen_duel_requires_exact_spawn_owners_purposes_and_revisions() {
    let game_id = ContentId::generate();
    let payload = example(2);
    let game: Game = decode(&payload).unwrap();
    let mut map = example(3);
    for key in ["players", "component", "pack", "models"] {
        map[key] = payload[key].clone();
    }
    map["teams"] = json!({"red": 2, "blue": 2});
    map["spawns"] = json!({});
    for (i, (id, rule)) in game.map.spawns.iter().enumerate() {
        let mut spawn = example(3)["spawns"]["start"].clone();
        spawn["purpose"] = json!(rule.purpose);
        spawn["team"] = json!(rule.team);
        spawn["position"]["xyz"] = json!([i, 65, 0]);
        map["spawns"][id] = spawn;
    }
    let mut targets = Targets::from([(game_id, target(GAME, 5, payload))]);
    for edge in game.validate().unwrap() {
        targets.insert(edge.id, target(&edge.schema, 2, json!({})));
    }
    targets.insert(game.map.id, target(MAP, 3, map.clone()));
    let pins = MatchPins::resolve(game_id, &targets).unwrap();
    assert_eq!(pins.game.revision, 5);
    assert_eq!(pins.map.revision, 3);
    assert_eq!(pins.kits.len(), 1);
    assert_eq!(pins.translations.len(), 1);
    assert_eq!(pins.models, game.models);
    assert_eq!(pins.pack, game.pack);
    targets.get_mut(&game.map.id).unwrap().revision = 4;
    assert_eq!(
        game.check_resolved(&targets).unwrap_err().path,
        "/map/revision"
    );
    assert_eq!(pins.map.revision, 3);
    for (field, expected) in [
        ("team", "/map/spawns/blue_1/team"),
        ("purpose", "/map/spawns/blue_1/purpose"),
        ("balcony", "/map/spawns/balcony"),
        ("models", "/models/0"),
    ] {
        let mut bad = map.clone();
        match field {
            "team" => {
                bad["spawns"]["red_1"]["team"] = json!("blue");
                bad["spawns"]["blue_1"]["team"] = json!("red");
            }
            "purpose" => bad["spawns"]["blue_1"]["purpose"] = json!("player"),
            "balcony" => {
                bad["spawns"].as_object_mut().unwrap().remove("balcony");
            }
            _ => bad["models"] = json!([]),
        }
        targets.insert(game.map.id, target(MAP, 3, bad));
        assert_eq!(game.check_resolved(&targets).unwrap_err().path, expected);
    }
}

mod terrain {
    include!("../../../../atoll-world/tests/support/arena.rs");
}

fn reviewed_world(cms: &crate::Kraken, first_spawn: &str) -> atoll_world::MapRelease {
    use atoll_store::Storage;
    use atoll_world::{Decision, MapStore};

    let store = &cms.store;
    let maps = MapStore::new(store.clone());
    let scope = format!("network:{}", cms.network);
    let (base, mut profile) = terrain::arena(store);
    let mut metadata = maps.metadata(base.id()).unwrap();
    let first = metadata.spawns.remove("s1").unwrap();
    metadata.spawns.insert(first_spawn.into(), first);
    let staged = maps.stage_metadata(base.id(), &metadata).unwrap();
    let component = store.blobs().put(b"guest").unwrap();
    profile.game = Some(component);
    store
        .write(|tx| {
            let map = maps.create(tx, &scope, first_spawn, None, &staged)?.id;
            maps.configure(tx, &scope, "admin", map, None, &profile)?
                .commit(tx)?;
            let key = maps
                .submit(tx, &scope, "builder", map, "main", staged.id())?
                .commit(tx)?
                .key();
            let evidence = maps
                .validate_candidate(tx, &scope, "builder", key)?
                .commit(tx)?;
            maps.review(tx, &scope, "reviewer", key, Decision::Approve)?
                .commit(tx)?;
            Ok(maps
                .publish(tx, &scope, "publisher", key, evidence.digest)?
                .commit(tx)?)
        })
        .unwrap()
}

#[test]
fn native_map_projection_requires_a_reviewed_world_in_this_network() {
    use atoll_store::{BlobId, Store};
    use atoll_types::NetworkId;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let cms = crate::Kraken::new(store.clone(), NetworkId::generate());
    let release = reviewed_world(&cms, "start");
    let map = release.candidate.map;
    let projection = cms.map_projection("reviewer", map, release.id).unwrap();
    projection.validate().unwrap();
    assert_eq!(
        projection.component.as_ref().unwrap().to_string(),
        BlobId::digest(b"guest").to_string()
    );
    assert_eq!(
        projection.manifest.to_string(),
        release.candidate.revision.to_string()
    );
    assert_eq!(
        projection.evidence.to_string(),
        release.evidence.digest.to_string()
    );
    assert_eq!(projection.spawns.len(), 4);
    let other = crate::Kraken::new(store, NetworkId::generate());
    assert!(other.map_projection("reviewer", map, release.id).is_err());
}

fn parkour(map: &crate::ContentRevision) -> Json {
    let mut game = example(1);
    game["map"]["id"] = json!(map.id);
    game["map"]["revision"] = json!(map.revision);
    game["map"]["regions"] = json!([]);
    game["component"] = map.payload["component"].clone();
    game
}

fn propose(cms: &crate::Kraken, pins: &[crate::RevisionRef]) -> crate::Result<crate::Draft> {
    let draft = cms.create_draft("dev", "Parkour", atoll_types::AccountId::generate())?;
    let edits = pins
        .iter()
        .copied()
        .map(crate::DraftEdit::Pin)
        .collect::<Vec<_>>();
    cms.save_draft(draft.id, draft.edit_version, &edits)
}

fn publish(cms: &crate::Kraken, pin: crate::RevisionRef) -> crate::Result<crate::ReleaseManifest> {
    let draft = propose(cms, &[pin])?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, draft.author)
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn reviewers_see_when_new_game_and_block_entries_take_effect() -> TestResult {
    use crate::{
        builtin::BLOCK,
        operations::{DiffKind, DiffTarget, DiffValue, SemanticDiff},
    };

    let dir = tempfile::tempdir()?;
    let cms = crate::Kraken::new(
        atoll_store::Store::open(dir.path())?,
        atoll_types::NetworkId::generate(),
    );
    cms.register_builtins(&BindingCatalog::default())?;
    let world = reviewed_world(&cms, "start");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let base = publish(&cms, map.reference())?;
    let game = cms.create("arena:course".parse()?, GAME, GAME_VERSION, parkour(&map))?;
    let block = cms.create(
        "arena:tile".parse()?,
        BLOCK,
        1,
        json!({
            "carrier":"slab", "collision":"slab", "hardness":1.5, "light":4,
            "model":{"path":"arena:tile.json","hash":"1".repeat(64)},
            "fallback":"minecraft:stone_slab",
            "tool":{"tag":"minecraft:pickaxes","required_for_drops":true}
        }),
    )?;
    let draft = propose(&cms, &[game.reference(), block.reference()])?;
    let mut query = SemanticDiff {
        from: base.release,
        to: DiffTarget::Draft(draft.id),
        limit: Some(32),
        cursor: None,
    };
    let mut activation = BTreeMap::new();
    loop {
        let page = cms.semantic_diff(&query)?;
        for row in page.items {
            if row.kind == DiffKind::Activation {
                assert_eq!(row.path, "/activation");
                assert_eq!(row.before, None);
                activation.insert(row.id.unwrap(), row.after.unwrap());
            }
        }
        query.cursor = page.next_cursor;
        if query.cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        activation,
        BTreeMap::from([
            (game.id, DiffValue::Value(json!("next_match"))),
            (block.id, DiffValue::Value(json!("pack_ready"))),
        ])
    );
    Ok(())
}

#[test]
fn removing_any_linked_game_resource_reports_the_referring_field() -> TestResult {
    use crate::{
        DraftEdit, Kraken,
        builtin::{BLOCK, ITEM, KIT, MESSAGE, REWARD},
    };
    use atoll_types::{AccountId, NetworkId};

    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(atoll_store::Store::open(dir.path())?, NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let world = reviewed_world(&cms, "start");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let model = json!({"path":"arena:tile.json","hash":"1".repeat(64)});
    let block = cms.create(
        "arena:tile".parse()?,
        BLOCK,
        1,
        json!({
            "carrier":"slab", "collision":"slab", "model":model, "hardness":1.5,
            "light":4, "fallback":"minecraft:stone_slab",
            "tool":{"tag":"minecraft:pickaxes","required_for_drops":true}
        }),
    )?;
    let item = cms.create(
        "arena:planks".parse()?,
        ITEM,
        1,
        json!({
            "model":model, "display_name":[{"text":"Bridge tile"}], "material":"minecraft:paper"
        }),
    )?;
    let kit = cms.create(
        "arena:bridge".parse()?,
        KIT,
        1,
        json!({
            "inventory_slots":9, "entries":[{
                "id":"kitentry_01J00000000000000000000001", "slot":1,
                "item":item.id, "quantity":3, "places":block.id
            }]
        }),
    )?;
    let reward = cms.create(
        "arena:win".parse()?,
        REWARD,
        1,
        json!({
            "grants":[{"kind":"currency","currency":"arena:tokens","amount":10}]
        }),
    )?;
    let message = cms.create(
        "arena:finish".parse()?,
        MESSAGE,
        1,
        json!({
            "locales":{"network_default":"en","required":["en"]}, "placeholders":{},
            "text":{"translations":{"en":"Course complete!"},"packaged":"Course complete!"}
        }),
    )?;
    let mut payload = parkour(&map);
    payload["settings_schema"]["starter"] = json!({"kind":"reference","target":KIT});
    payload["settings"]["starter"] = json!(kit.id);
    payload["dependencies"] = json!([
        {"kind":MESSAGE,"id":message.id}, {"kind":REWARD,"id":reward.id}
    ]);
    let game = cms.create("arena:course".parse()?, GAME, GAME_VERSION, payload)?;
    let live = publish(&cms, game.reference())?;
    assert_eq!(live.content.len(), 7);
    for (removed, referring, path) in [
        (map.id, game.id, "/map/id"),
        (kit.id, game.id, "/settings/starter"),
        (message.id, game.id, "/dependencies/0/id"),
        (reward.id, game.id, "/dependencies/1/id"),
        (item.id, kit.id, "/entries/0/item"),
        (block.id, kit.id, "/entries/0/places"),
    ] {
        let draft = cms.create_draft("dev", "Remove resource", AccountId::generate())?;
        let saved = cms.save_draft(draft.id, draft.edit_version, &[DraftEdit::Remove(removed)])?;
        let error = cms.submit_draft(saved.id, saved.edit_version).unwrap_err();
        assert_eq!(error.details["id"], json!(referring));
        assert_eq!(error.details["path"], path);
    }
    assert_eq!(cms.active_release("dev")?, Some(live));
    Ok(())
}

#[test]
fn both_validators_reject_a_missing_spawn_even_if_the_authoring_head_has_it() -> TestResult {
    use crate::{
        Kraken,
        builtin::validation,
        operations::{Query, Submission},
    };
    use atoll_store::{Storage, Store};

    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, atoll_types::NetworkId::generate());
    cms.register_builtins(&BindingCatalog::default())?;
    let world = reviewed_world(&cms, "alternate");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let game = cms.create("arena:course".parse()?, GAME, GAME_VERSION, parkour(&map))?;
    let world = reviewed_world(&cms, "start");
    let fixed = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::Update(map.reference()),
    )?;
    assert!(cms.update(map.id, 2, 1, map.payload.clone()).is_err());
    assert!(
        cms.create("arena:forged".parse()?, MAP, 1, fixed.payload.clone())
            .is_err()
    );

    let draft = propose(&cms, &[game.reference(), map.reference()])?;
    let query: Submission =
        serde_json::from_value(json!({"draft_id":draft.id,"expected":draft.edit_version}))?;
    let check = cms
        .store
        .read(|tx| Ok(query.query(tx, &cms, None).err().unwrap()))?;
    let schema = cms.schema(GAME, GAME_VERSION)?.unwrap();
    let targets = Targets::from([(map.id, Target::from(&map))]);
    let studio = validation::check(&schema, &game.payload, &targets, &|_| false).unwrap_err();
    let failed = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert_eq!(studio.path, "/map/spawns/start");
    for error in [check, failed] {
        assert_eq!(error.details["path"], studio.path);
        assert_eq!(error.details["id"], json!(game.id));
    }
    assert!(cms.draft(draft.id)?.candidate.is_none());
    assert!(cms.active_release("dev")?.is_none());
    let mismatch = publish(&cms, game.reference()).unwrap_err();
    assert_eq!(mismatch.details["path"], "/map/revision");
    let updated = cms.update(game.id, 1, GAME_VERSION, parkour(&fixed))?;
    let active = publish(&cms, updated.reference())?;
    assert_eq!(active.content[&map.id].reference(), fixed.reference());
    Ok(())
}

#[tokio::test]
async fn legacy_game_recovery_and_rollback_preserve_the_snapshot() -> TestResult {
    use crate::distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, Rollout, ServerMessage,
    };
    use crate::{RevisionMetadata, builtin::REWARD, storage};
    use atoll_store::Storage;

    let dir = tempfile::tempdir()?;
    let cms = crate::Kraken::new(
        atoll_store::Store::open(dir.path())?,
        atoll_types::NetworkId::generate(),
    );
    cms.register_schema(crate::Schema::new(GAME, 1, json!({"type":"object"})))?;
    cms.register_builtins(&BindingCatalog::default())?;
    let world = reviewed_world(&cms, "start");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let reward = cms.create(
        "arena:prize".parse()?,
        REWARD,
        1,
        json!({"grants":[{"kind":"currency","currency":"arena:tokens","amount":10}]}),
    )?;

    // Reproduce the old writer independently of the versioned decoder. Short
    // names in the blob, fully qualified families in the stored edges.
    let mut payload = parkour(&map);
    payload["settings_schema"]["prize"] = json!({"kind":"reference","target":"reward"});
    payload["settings"]["prize"] = json!(reward.id);
    payload["dependencies"] = json!([{"kind":"reward","id":reward.id}]);
    let bytes = crate::canonical_json(&payload)?;
    let mut expanded = payload.clone();
    expanded["settings_schema"]["prize"]["target"] = json!(REWARD);
    expanded["dependencies"][0]["kind"] = json!(REWARD);
    let game = RevisionMetadata {
        id: ContentId::generate(),
        key: "arena:course".parse()?,
        revision: 1,
        parent: None,
        schema: GAME.into(),
        schema_version: 1,
        tombstone: false,
        payload: (),
        dependencies: decode::<Game>(&expanded).unwrap().validate().unwrap(),
        digest: cms.store.blobs().put(&bytes)?,
    };
    cms.store
        .write(|tx| storage::append(tx, cms.network, &game, storage::Change::Created))?;
    let original = publish(&cms, game.reference())?;
    cms.verify(&original)?;
    assert_eq!(original.content[&game.id], game);
    assert_eq!(*game_payload(GAME_VERSION, &payload), payload);
    assert!(
        cms.create("arena:old".parse()?, GAME, 1, payload.clone())
            .is_err()
    );

    let changed = cms.update(
        reward.id,
        1,
        1,
        json!({"grants":[{"kind":"currency","currency":"arena:tokens","amount":20}]}),
    )?;
    let trial = propose(&cms, &[changed.reference()])?;
    let candidate = cms.submit_draft(trial.id, trial.edit_version)?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    let generation = original.generation + 1;
    hub.schedule_guarded(
        Rollout {
            generation,
            groups: ["trial".to_owned()].into(),
            start_at: None,
            reject_at: std::num::NonZeroU32::new(1).unwrap(),
        },
        candidate.digest,
        trial.author,
    )?;
    cms.publish(trial.id, candidate.digest, trial.author)?;
    let grant = Grant::new("arena", ConsumerKind::Server, "dev")
        .allow_graph(GAME)
        .group("trial");
    let hello = grant.hello();
    let mut session = hub.subscribe(grant, hello).await?;
    assert!(matches!(session.next().await?, ServerMessage::Snapshot(_)));
    session
        .receive(ClientMessage::Ack(Acknowledgement::new(
            "arena",
            generation,
            Phase::Rejected(atoll_types::ApiError::new(
                atoll_types::ErrorCode::InvalidInput,
                "Game activation failed",
            )),
        )))
        .await?;
    let recovered = cms.active_release("dev")?.unwrap();
    assert_eq!(recovered.generation, generation + 1);
    assert_eq!(recovered.digest, original.digest);
    assert_eq!(recovered.content, original.content);
    cms.verify(&recovered)?;
    hub.finish_rollout(generation)?;

    publish(&cms, changed.reference())?;
    let draft = cms.rollback(original.release, atoll_types::AccountId::generate())?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let rollback = cms.publish(draft.id, candidate.digest, draft.author)?;
    assert_eq!(rollback.digest, original.digest);
    assert_eq!(rollback.content, original.content);
    assert_eq!(cms.get(game.id, Some(1))?.unwrap().payload, payload);
    let next = cms.update(game.id, 1, GAME_VERSION, expanded)?;
    assert_eq!(next.dependencies, game.dependencies);
    cms.verify(&original)?;
    Ok(())
}

#[test]
fn compatible_settings_publish_with_the_same_guest_and_breaking_edits_need_a_migration()
-> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = crate::Kraken::new(
        atoll_store::Store::open(dir.path())?,
        atoll_types::NetworkId::generate(),
    );
    cms.register_builtins(&BindingCatalog::default())?;
    let world = reviewed_world(&cms, "start");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let first = cms.create("arena:course".parse()?, GAME, GAME_VERSION, parkour(&map))?;
    let original = publish(&cms, first.reference())?;
    let mut payload = first.payload.clone();
    payload["settings_schema"]["time_limit"]["max"] = json!(600);
    payload["settings_schema"]["checkpoint"] = json!({"kind":"boolean","default":false});
    payload["settings"]["time_limit"] = json!(450);
    payload["players"]["max"] = json!(2);
    let changed = cms.update(first.id, 1, GAME_VERSION, payload.clone())?;
    let second = publish(&cms, changed.reference())?;
    assert_eq!(second.content[&first.id].schema_version, GAME_VERSION);
    assert_eq!(first.payload["component"], changed.payload["component"]);
    assert_eq!(
        publish(&cms, first.reference()).unwrap_err().details["path"],
        "/settings_schema/checkpoint"
    );

    payload["settings_schema"]["checkpoint"] =
        json!({"kind":"integer","min":1,"max":10,"default":1});
    let error = cms
        .update(first.id, 2, GAME_VERSION, payload.clone())
        .unwrap_err();
    assert_eq!(error.details["path"], "/settings_schema/checkpoint");
    let mut schema = cms.schema(GAME, GAME_VERSION)?.unwrap();
    schema.version = 3;
    cms.register_schema(schema.clone())?;
    let error = cms.update(first.id, 2, 3, payload.clone()).unwrap_err();
    assert_eq!(error.details["path"], "/schema_version");
    schema.version = 4;
    schema
        .migrations
        .insert(GAME_VERSION, "checkpoint-count".into());
    cms.register_schema(schema)?;
    let mut broken = payload.clone();
    broken["phases"]["run"] = json!(["absent"]);
    assert_eq!(
        cms.update(first.id, 2, 4, broken).unwrap_err().details["path"],
        "/phases/run/0"
    );
    let migrated = cms.update(first.id, 2, 4, payload)?;
    let live = publish(&cms, migrated.reference())?;
    assert_eq!(live.content[&first.id].schema_version, 4);
    assert_eq!(cms.release(original.release)?, original);
    assert_eq!(cms.get(first.id, Some(1))?, Some(first.clone()));
    assert_eq!(
        publish(&cms, first.reference()).unwrap_err().details["path"],
        "/schema_version"
    );
    let deploy = |source| -> crate::Result<_> {
        let draft = cms.promote(source, "staging", atoll_types::AccountId::generate())?;
        cms.submit_draft(draft.id, draft.edit_version)
    };
    let promotion = deploy(live.release)?;
    cms.publish(
        promotion.draft,
        promotion.digest,
        atoll_types::AccountId::generate(),
    )?;
    assert_eq!(
        deploy(original.release).unwrap_err().details["path"],
        "/schema_version"
    );
    assert!(
        cms.update(first.id, 3, GAME_VERSION, first.payload)
            .is_err()
    );
    Ok(())
}

#[cfg(feature = "client")]
#[tokio::test]
async fn distributed_game_and_map_activate_together_and_recover_offline() -> TestResult {
    use crate::{
        client::{Boundary, Cache, Client, Compiler},
        distribution::{ConsumerKind, Grant, Hub},
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir()?;
    let network = atoll_types::NetworkId::generate();
    let cms = crate::Kraken::new(
        atoll_store::Store::open(dir.path().join("control"))?,
        network,
    );
    let catalog = BindingCatalog::default();
    cms.register_builtins(&catalog)?;
    let world = reviewed_world(&cms, "start");
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("arena:map".parse()?),
    )?;
    let game = cms.create("arena:course".parse()?, GAME, GAME_VERSION, parkour(&map))?;
    let first = publish(&cms, game.reference())?;
    let grant = Grant::new("arena", ConsumerKind::Server, "dev")
        .allow_schema(GAME)
        .allow_schema(MAP);
    let hello = grant.hello();
    let projection = grant.projection(network, &hello)?;
    let mut compiler = Compiler::default();
    compiler.register_builtins(&catalog)?;
    let compiler = Arc::new(compiler);
    let path = dir.path().join("offline");
    let mut client = Client::open(
        Cache::open(&path)?,
        hello.clone(),
        projection,
        compiler.clone(),
    )
    .await?;
    let mut sub = Hub::new(cms.clone(), "dev", 10)?
        .subscribe(grant, client.hello())
        .await?;
    for frame in client.receive(sub.next().await?).await? {
        sub.receive(frame).await?;
    }
    let caps = BTreeSet::new();
    let (activation, _) = client.activate(first.generation, 1, Boundary::Live, &caps)?;
    assert!(!activation.complete);
    assert!(client.view().unwrap().get::<Game>(game.id).is_none());
    let (_, ack) = client.activate(first.generation, 2, Boundary::NextMatch, &caps)?;
    sub.receive(ack.unwrap()).await?;
    let held = client.view().unwrap();
    let pins = held.match_pins(game.id)?;
    assert_eq!(pins.map, map.reference());
    assert_eq!(pins.game, game.reference());

    let mut next = game.payload;
    next["settings"]["time_limit"] = json!(60);
    let next = cms.update(game.id, 1, GAME_VERSION, next)?;
    let second = publish(&cms, next.reference())?;
    for frame in client.receive(sub.next().await?).await? {
        sub.receive(frame).await?;
    }
    let (_, ack) = client.activate(second.generation, 3, Boundary::NextMatch, &caps)?;
    sub.receive(ack.unwrap()).await?;
    assert_eq!(held.match_pins(game.id)?, pins);
    assert_eq!(
        client.view().unwrap().match_pins(game.id)?.game,
        next.reference()
    );
    drop(client);
    let offline = Client::open(Cache::open(path)?, hello, projection, compiler).await?;
    assert_eq!(
        offline.view().unwrap().match_pins(game.id)?.game,
        next.reference()
    );
    Ok(())
}
