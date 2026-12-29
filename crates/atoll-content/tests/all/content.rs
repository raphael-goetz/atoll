//! End-to-end authoring, validation and dependency checks across document kinds.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::*;
use serde_json::{Value, json};

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn entry(n: usize, kind: &str, data: Value) -> Entry {
    serde_json::from_value(json!({
        "id": id(n), "key": format!("lobby:{kind}/{n}"), "schema_version": 1,
        "definition": {"kind":kind, "data":data}
    }))
    .unwrap()
}

fn asset(path: &str, digit: &str) -> AssetRef {
    AssetRef {
        path: path.parse().unwrap(),
        hash: digit.repeat(64).parse().unwrap(),
    }
}

fn release() -> ContentSet {
    let model = asset("lobby:models/item.json", "a");
    let rig = asset("lobby:actors/guide.bbmodel", "b");
    let bitmap = asset("lobby:ui/guide.png", "c");
    let audio = asset("lobby:sounds/chime.ogg", "d");
    let glyph = json!({"font":id(7), "glyph":"guide"});
    let bounds = json!({"min":[-0.5, 0, -0.5], "max":[0.5, 1, 0.5]});
    let drop = json!({"item":id(1), "min":1, "max":2, "chance":0.5});
    let title = json!([{"translate":"lobby.guide", "color":"#12aB34", "bold":true, "font":id(7)}]);
    ContentSet {
        entries: vec![
            entry(
                1,
                "item",
                json!({
                    "display_name":title, "lore":[[{"text":"Welcome","italic":true}]],
                    "material":"minecraft:paper", "model":model,
                    "components":{"equippable":{"slot":"head","sound":id(6)}}
                }),
            ),
            entry(
                2,
                "block",
                json!({
                    "model":model, "textures":{"all":bitmap}, "carrier":"mushroom",
                    "hardness":1.5, "light":8, "drops":[drop], "sounds":{"place":id(6)}
                }),
            ),
            entry(
                3,
                "furniture",
                json!({
                    "model":model, "rotation":"cardinal", "seats":[{"position":[0,1,0],"yaw":90}],
                    "collision_boxes":[bounds], "interaction_boxes":[bounds]
                }),
            ),
            entry(4, "rig", json!({"model":rig, "textures":{"body":bitmap}})),
            entry(
                5,
                "mob",
                json!({
                    "model":id(4), "stats":{"max_health":20,"movement_speed":0.1,"attack_damage":2},
                    "hitboxes":[bounds], "goals":[{"kind":"melee","reach":2,"cooldown_ticks":8},
                        {"kind":"wander","radius":10}, {"kind":"look_at_player","range":5}],
                    "drops":[drop], "spawn_rules":[
                        {"biome":"minecraft:plains","min_light":7,"max_light":15,"weight":1}]
                }),
            ),
            entry(
                6,
                "sound",
                json!({"subtitle":"subtitles.chime","variants":[
                {"source":{"kind":"file","asset":audio,"stream":true,"attenuation_distance":16}}]}),
            ),
            entry(
                7,
                "font",
                json!({"glyphs":{
                    "guide":{"kind":"bitmap", "source":bitmap, "ascent":8,"height":10,"advance":9},
                    "back":{"kind":"space", "advance":-9}
                }}),
            ),
            entry(8, "hud", json!({"layers":[{"glyph":glyph,"x":1,"y":-8}]})),
            entry(
                9,
                "menu",
                json!({"title":title,"columns":9,"rows":3,"background":glyph,
                "slots":[{"item":id(1),"index":0,"action":"lobby.visit.v1"}]}),
            ),
            entry(10, "npc", json!({"skin":model, "slim":true})),
            entry(
                11,
                "scene",
                json!({"duration_ticks":40, "cancellation":"skippable","tracks":[
                    {"kind":"camera","cues":[{"tick":0,"value":{"position":[0,1,2],"yaw":0,"pitch":0}}]},
                    {"kind":"actor","actor":{"kind":"npc","id":id(10)},"cues":[{"tick":2,"value":"wave"}]},
                    {"kind":"sound","cues":[{"tick":2,"value":id(6)}]},
                    {"kind":"particle","cues":[{"tick":4,"value":{
                        "position":[0,1,2],"count":3,"particle":"minecraft:flame"}}]},
                    {"kind":"text","cues":[{"tick":40,"value":title}]},
                    {"kind":"fade","cues":[{"tick":30,"value":{
                        "fade_in_ticks":3,"stay_ticks":4,"fade_out_ticks":3}}]},
                    {"kind":"event","cues":[{"tick":40,"value":"intro_done"}]}
                ]}),
            ),
        ],
        assets: [model, rig, bitmap, audio]
            .into_iter()
            .map(|a| (a.path, a.hash))
            .collect(),
        retired: BTreeSet::from([id(12)]),
    }
}

#[test]
fn scene_clips_resolve_on_the_actors_rig_and_point_to_the_authored_cue() {
    let mut set = release();
    let clips = BTreeMap::from([(id(4), vec!["wave".into()])]);
    let npc = set.check_scene_clips(&clips);
    assert_eq!(npc.len(), 1);
    assert_eq!(npc[0].code, DiagnosticCode::UnsupportedCombination);
    assert_eq!(
        npc[0].path,
        "/entries/10/definition/data/tracks/1/actor/kind"
    );

    for actor in [SceneActor::Rig(id(4)), SceneActor::Mob(id(5))] {
        let Definition::Scene(scene) = &mut set.entries[10].definition else {
            unreachable!()
        };
        scene.tracks[1] = Track::Actor {
            actor,
            cues: vec![Cue {
                tick: 2,
                value: "wave".into(),
            }],
        };
        let (dependencies, diagnostics) = scene.analyze();
        assert!(diagnostics.is_empty());
        assert_eq!(dependencies.references[0].path, "/tracks/1/actor/id");
        assert!(set.validate().is_empty());
        assert!(set.check_scene_clips(&clips).is_empty());
        let missing = set.check_scene_clips(&BTreeMap::new());
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].code, DiagnosticCode::UnresolvedReference);
        assert_eq!(
            missing[0].path,
            "/entries/10/definition/data/tracks/1/cues/0/value"
        );
    }
}

#[test]
fn keys_and_hashes_are_canonical_on_input() {
    let key: Key = "lobby:items/hero_sword".parse().unwrap();
    assert_eq!(key.namespace(), "lobby");
    assert_eq!(key.path(), "items/hero_sword");
    assert_eq!(serde_json::to_value(&key).unwrap(), key.as_str());
    for name in [
        "",
        "lobby",
        "x:",
        ":y",
        "x:y:z",
        "Lobby:sword",
        "a:items/ s",
        "a:/s",
        "a:s/",
        "a:x//y",
        "a:x/../s",
        "a:./s",
        "..:s",
        "a:x\\s",
        "a:y\n",
        "a:é",
    ] {
        assert!(name.parse::<Key>().is_err(), "{name:?}");
        assert!(serde_json::from_value::<Key>(json!(name)).is_err());
    }
    for hash in [
        "a".repeat(63),
        "1".repeat(65),
        "A".repeat(64),
        "z".repeat(64),
    ] {
        assert!(hash.parse::<AssetHash>().is_err());
        assert!(serde_json::from_value::<AssetHash>(json!(hash)).is_err());
    }
}

#[test]
fn all_kinds_round_trip_with_typed_forward_and_reverse_edges() {
    let set = release();
    let bytes = serde_json::to_vec(&set).unwrap();
    let decoded: ContentSet = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, set);
    let (graph, diagnostics) = decoded.analyze();
    assert_eq!(diagnostics, []);
    assert_eq!(graph.nodes.len(), 11);
    assert_eq!(
        graph.dependents(id(1)).collect::<Vec<_>>(),
        [id(2), id(5), id(9)]
    );
    assert_eq!(graph.dependents(id(4)).collect::<Vec<_>>(), [id(5)]);
    assert_eq!(
        graph.dependents(id(7)).collect::<Vec<_>>(),
        [id(1), id(8), id(9), id(11)]
    );
    assert_eq!(graph.nodes[&id(2)].assets.len(), 2);
    assert_eq!(graph.nodes[&id(11)].references[0].expected, Kind::Npc);
    assert_eq!(graph.nodes[&id(11)].references[0].target, id(10));
    let json = serde_json::to_value(&set).unwrap();
    for deps in graph.nodes.values() {
        for edge in &deps.references {
            assert_eq!(json.pointer(&edge.path), Some(&json!(edge.target)));
        }
    }
    let restored: DependencyGraph =
        serde_json::from_slice(&serde_json::to_vec(&graph).unwrap()).unwrap();
    assert_eq!(restored, graph);
}

#[test]
fn names_and_appearance_can_change_without_retargeting_references_or_carriers() {
    let mut set = release();
    let (graph, _) = set.analyze();
    let pools = CarrierPools {
        slots: BTreeMap::from([(CarrierFamily::Mushroom, BTreeSet::from([3]))]),
    };
    let before = set
        .plan_carriers(&pools, &AllocationManifest::default())
        .unwrap();
    let old_name = set.entries[0].key.clone();
    let new_name: Key = "lobby:items/hero_sword".parse().unwrap();
    set.entries[0].key = new_name.clone();
    set.entries[1].key = "lobby:blocks/plinth".parse().unwrap();
    let Definition::Item(item) = &mut set.entries[0].definition else {
        unreachable!()
    };
    item.material = "minecraft:iron_sword".parse().unwrap();
    let saved: ContentSet = serde_json::from_slice(&serde_json::to_vec(&set).unwrap()).unwrap();
    assert_eq!(saved.id_for(&old_name), None);
    assert_eq!(saved.id_for(&new_name), Some(id(1)));
    assert_eq!(saved.entry(id(1)).unwrap().key, new_name);
    assert_eq!(saved.analyze(), (graph, vec![]));
    assert_eq!(saved.plan_carriers(&pools, &before).unwrap(), before);
}

fn assert_diagnostic(set: &ContentSet, code: DiagnosticCode, path: &str) {
    let json = serde_json::to_value(set).unwrap();
    assert!(json.pointer(path).is_some(), "unreachable pointer {path}");
    let errors = set.validate();
    assert!(
        errors.iter().any(|d| d.code == code
            && d.path == path
            && d.severity == Severity::Error
            && !d.message.is_empty()),
        "{code:?} at {path} missing from {errors:?}"
    );
}

#[test]
fn identity_collisions_and_unknown_versions_are_not_silently_overwritten() {
    let mut set = release();
    let mut duplicate = set.entries[0].clone();
    duplicate.schema_version += 1;
    set.entries.push(duplicate);
    assert_diagnostic(&set, DiagnosticCode::DuplicateId, "/entries/11/id");
    assert_diagnostic(&set, DiagnosticCode::DuplicateKey, "/entries/11/key");
    assert_diagnostic(
        &set,
        DiagnosticCode::UnsupportedSchema,
        "/entries/11/schema_version",
    );
    set.retired.insert(id(1));
    assert_diagnostic(&set, DiagnosticCode::RetiredId, "/entries/0/id");
}

#[test]
fn removed_targets_remain_unresolved_and_restore_under_the_original_id() {
    let mut set = release();
    let original = set.entries.remove(0);
    set.retired.insert(original.id);
    let bytes = serde_json::to_vec(&set).unwrap();
    let mut saved: ContentSet = serde_json::from_slice(&bytes).unwrap();
    assert!(saved.entry(original.id).is_none());
    assert_diagnostic(
        &saved,
        DiagnosticCode::UnresolvedReference,
        "/entries/0/definition/data/drops/0/item",
    );
    let (graph, _) = saved.analyze();
    assert_eq!(graph.nodes[&id(2)].references[0].target, original.id);
    saved.retired.remove(&original.id);
    saved.entries.push(original);
    assert!(saved.validate().is_empty());
}

#[test]
fn references_and_assets_check_type_glyph_path_and_digest() {
    let mut set = release();
    let Definition::Menu(menu) = &mut set.entries[8].definition else {
        unreachable!()
    };
    menu.slots[0].item = id(2);
    menu.background.as_mut().unwrap().glyph = "missing".into();
    assert_diagnostic(
        &set,
        DiagnosticCode::WrongReferenceKind,
        "/entries/8/definition/data/slots/0/item",
    );
    assert_diagnostic(
        &set,
        DiagnosticCode::UnresolvedReference,
        "/entries/8/definition/data/background/glyph",
    );

    let new_model = asset("other:models/item.json", "a");
    set.assets.insert(new_model.path, new_model.hash);
    set.assets
        .remove(&"lobby:models/item.json".parse().unwrap());
    assert_diagnostic(
        &set,
        DiagnosticCode::MissingAsset,
        "/entries/0/definition/data/model/path",
    );
    let mismatched = asset("lobby:models/item.json", "f");
    set.assets.insert(mismatched.path, mismatched.hash);
    assert_diagnostic(
        &set,
        DiagnosticCode::AssetMismatch,
        "/entries/0/definition/data/model/hash",
    );
}

#[test]
fn spacing_can_move_a_hud_cursor_but_cannot_supply_a_menu_texture() {
    let mut set = release();
    let Definition::Hud(hud) = &mut set.entries[7].definition else {
        unreachable!()
    };
    hud.layers[0].glyph.glyph = "back".into();
    assert!(set.validate().is_empty());
    let Definition::Menu(menu) = &mut set.entries[8].definition else {
        unreachable!()
    };
    menu.background.as_mut().unwrap().glyph = "back".into();
    assert_diagnostic(
        &set,
        DiagnosticCode::UnsupportedCombination,
        "/entries/8/definition/data/background/glyph",
    );
}

#[test]
fn actor_geometry_stats_spawn_rules_and_text_point_to_bad_fields() {
    let mut json = serde_json::to_value(release()).unwrap();
    let changes = [
        (
            "/entries/0/definition/data/display_name/0/color",
            json!("#zzzzzz"),
        ),
        (
            "/entries/2/definition/data/interaction_boxes/0/max/1",
            json!(0),
        ),
        ("/entries/4/definition/data/stats/max_health", json!(0)),
        ("/entries/4/definition/data/hitboxes/0/max/1", json!(-1)),
        ("/entries/4/definition/data/goals/0/reach", json!(-1)),
        (
            "/entries/4/definition/data/spawn_rules/0/max_light",
            json!(6),
        ),
        ("/entries/8/definition/data/title/0/text", json!("hello")),
    ];
    for (path, value) in &changes {
        *json.pointer_mut(path).unwrap() = value.clone();
    }
    let set: ContentSet = serde_json::from_value(json).unwrap();
    for (path, _) in &changes[..6] {
        assert_diagnostic(&set, DiagnosticCode::InvalidRange, path);
    }
    assert_diagnostic(
        &set,
        DiagnosticCode::InvalidRange,
        "/entries/8/definition/data/title/0",
    );
}

fn event(n: usize, next: usize) -> Entry {
    entry(
        n,
        "sound",
        json!({"variants":[{"source":{"kind":"event","sound":id(next)}}]}),
    )
}

#[test]
fn detects_disjoint_cycles_and_self_loops_at_the_closing_edge() {
    let set = ContentSet {
        entries: vec![event(1, 2), event(2, 1), event(3, 3), event(4, 2)],
        ..Default::default()
    };
    let (graph, errors) = set.analyze();
    assert_eq!(errors, graph.cycles());
    assert_eq!(errors.len(), 2);
    for index in [1, 2] {
        assert_diagnostic(
            &set,
            DiagnosticCode::DependencyCycle,
            &format!("/entries/{index}/definition/data/variants/0/source/sound"),
        );
    }
}

#[test]
fn long_dependency_chains_do_not_recurse_on_the_call_stack() {
    let set = ContentSet {
        entries: (1..=10_000).map(|i| event(i, i + 1)).collect(),
        ..Default::default()
    };
    let errors = set.validate();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, DiagnosticCode::UnresolvedReference);
}

#[test]
fn a_hitbox_follows_exactly_one_known_bone() {
    // Older documents without a bone keep their exact form.
    let plain = release();
    let mut json = serde_json::to_value(&plain).unwrap();
    let boxes = "/entries/4/definition/data/hitboxes";
    assert!(json.pointer(boxes).unwrap()[0].get("bone").is_none());
    assert!(plain.check_hitbox_bones(&BTreeMap::new()).is_empty());

    json.pointer_mut(boxes).unwrap()[0]["bone"] = json!("head");
    let set: ContentSet = serde_json::from_value(json.clone()).unwrap();
    assert!(set.validate().is_empty());
    let rig = |names: &[&str]| {
        BTreeMap::from([(
            id(4),
            names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
        )])
    };
    assert!(set.check_hitbox_bones(&rig(&["body", "head"])).is_empty());
    for bones in [rig(&["body"]), rig(&["head", "head"]), BTreeMap::new()] {
        let errors = set.check_hitbox_bones(&bones);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, DiagnosticCode::UnresolvedReference);
        assert_eq!(errors[0].path, format!("{boxes}/0/bone"));
        assert!(errors[0].message.contains("lobby:mob/5"));
    }

    json.pointer_mut(boxes).unwrap()[0]["bone"] = json!(" ");
    let set: ContentSet = serde_json::from_value(json).unwrap();
    assert_diagnostic(
        &set,
        DiagnosticCode::InvalidRange,
        "/entries/4/definition/data/hitboxes/0/bone",
    );
}

#[test]
fn draft_drop_counts_allow_large_stacks_until_items_are_known() {
    let mut set = release();
    let Definition::Mob(mob) = &mut set.entries[4].definition else {
        unreachable!()
    };
    mob.drops[0].max = 64 * 99 + 1;
    assert!(mob.analyze().1.iter().any(|d| d.path == "/drops"));
    mob.drops[0].max = 64 * 99;
    assert!(mob.analyze().1.is_empty());
    assert_diagnostic(
        &set,
        DiagnosticCode::InvalidRange,
        "/entries/4/definition/data/drops",
    );
    let Definition::Item(item) = &mut set.entries[0].definition else {
        unreachable!()
    };
    item.components.max_stack_size = Some(99);
    assert!(set.validate().is_empty());
}

#[test]
fn a_mob_has_limits_and_each_names_its_field() {
    let mob = "/entries/4/definition/data";
    let with = |field: &str, value: Value| -> ContentSet {
        let mut json = serde_json::to_value(release()).unwrap();
        let mob = json.pointer_mut(mob).unwrap().as_object_mut().unwrap();
        match field.split_once('/') {
            Some((outer, inner)) => mob[outer][inner] = value,
            None => mob[field] = value,
        }
        serde_json::from_value(json).unwrap()
    };
    let drop = |max: u32| json!({"item": id(1), "min": 1, "max": max, "chance": 1});
    let hitbox = |side: f32| json!([{"min": [0, 0, 0], "max": [1, side, 1]}]);
    let wander = json!({"kind": "wander", "radius": 64});
    let rule = json!({"biome": "minecraft:plains", "min_light": 0, "max_light": 7, "weight": 1});
    for (field, most, over, path) in [
        (
            "drops",
            json!(vec![drop(1); 16]),
            json!(vec![drop(1); 17]),
            "",
        ),
        (
            "goals",
            json!(vec![wander.clone(); 8]),
            json!(vec![wander; 9]),
            "",
        ),
        (
            "spawn_rules",
            json!(vec![rule.clone(); 16]),
            json!(vec![rule; 17]),
            "",
        ),
        (
            "goals",
            json!([{"kind": "wander", "radius": 64}]),
            json!([{"kind": "wander", "radius": 65}]),
            "/0/radius",
        ),
        (
            "goals",
            json!([{"kind": "look_at_player", "range": 64}]),
            json!([{"kind": "look_at_player", "range": 65}]),
            "/0/range",
        ),
        (
            "goals",
            json!([{"kind": "melee", "reach": 16, "cooldown_ticks": 1}]),
            json!([{"kind": "melee", "reach": 17, "cooldown_ticks": 1}]),
            "/0/reach",
        ),
        ("stats/max_health", json!(1024), json!(1025), ""),
        ("stats/attack_damage", json!(1024), json!(1025), ""),
        ("hitboxes", hitbox(16.), hitbox(16.5), "/0/max/1"),
    ] {
        assert!(with(field, most).validate().is_empty(), "{field}");
        let path = format!("{mob}/{field}{path}");
        assert_diagnostic(&with(field, over), DiagnosticCode::InvalidRange, &path);
    }

    // 64 stacks of 64, but a stack of this item is a single piece.
    assert!(with("drops", json!([drop(64)])).validate().is_empty());
    let mut json = serde_json::to_value(with("drops", json!([drop(65)]))).unwrap();
    let entries = json["entries"].as_array_mut().unwrap();
    let item = entries
        .iter_mut()
        .find(|e| e["id"] == json!(id(1)))
        .unwrap();
    item["definition"]["data"]["components"] = json!({"max_stack_size": 1});
    let set: ContentSet = serde_json::from_value(json).unwrap();
    assert_diagnostic(&set, DiagnosticCode::InvalidRange, &format!("{mob}/drops"));
}

#[test]
fn a_mob_has_no_more_hitboxes_than_the_runtime_accepts() {
    let boxes = "/entries/4/definition/data/hitboxes";
    let with = |count: usize| -> ContentSet {
        let mut json = serde_json::to_value(release()).unwrap();
        let list = json.pointer_mut(boxes).unwrap();
        *list = json!(vec![list[0].clone(); count]);
        serde_json::from_value(json).unwrap()
    };
    assert!(with(MAX_HITBOXES).validate().is_empty());
    assert_diagnostic(&with(MAX_HITBOXES + 1), DiagnosticCode::InvalidRange, boxes);
}
