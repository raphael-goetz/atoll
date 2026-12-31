//! CT-040 through the public compiler, from frozen sources to client resources.
#![allow(clippy::unwrap_used)]

use std::{collections::HashMap, env, fs, io::Cursor, path::PathBuf};

use atoll_content::{ContentId, ContentSet, Key};
use atoll_pack::{
    assets::{AssetPipeline, DeclaredKind, Limits},
    compiler::{CompileOptions, DiagnosticCode, Target, compile, release_mobs},
};
use atoll_store::{BlobId, BlobStore};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use zip::ZipArchive;

const TARGETS: [Target; 2] = [Target::Java26_4_1, Target::Java1_21_4];
type Blobs = HashMap<BlobId, Vec<u8>>;

fn id(n: usize) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn project() -> Value {
    json!({
        "meta":{"format_version":"5.0"}, "resolution":{"width":16,"height":16},
        "textures":[{"id":"skin","name":"wood.png","relative_path":"textures/wood.png",
                     "uv_width":32,"uv_height":64}],
        "outliner":[{"uuid":"base","name":"base","origin":[10,4,0],"rotation":[0,30,0],
            "children":[{"uuid":"arm","name":"arm","origin":[12,8,-2],"rotation":[5,0,0],
                         "children":["beam","hinge"]}]}],
        "elements":[
            {"uuid":"beam","from":[-35,7,-3],"to":[59,9,-1],"inflate":1,
             "faces":{"north":{"texture":0,"uv":[16,4,0,32],"rotation":90}}},
            {"uuid":"hinge","from":[14,7,-2],"to":[16,9,0],"origin":[14,8,-2],
             "rotation":[15,-60,5],"faces":{"south":{"texture":0,"uv":[0,0,16,16]}}}
        ]
    })
}

fn fixture(source: &Value) -> (ContentSet, Blobs) {
    let mut image = Vec::new();
    let mut writer = png::Encoder::new(&mut image, 2, 2).write_header().unwrap();
    writer.write_image_data(&[0, 1, 2, 3]).unwrap();
    writer.finish().unwrap();
    let bytes = serde_json::to_vec(source).unwrap();
    let model = json!({"path":"demo:rig.bbmodel","hash":BlobId::digest(&bytes)});
    let texture = BlobId::digest(&image);
    // Two bindings to the same bytes. Furniture resolves the authored path.
    let set = serde_json::from_value(json!({
        "assets":{"demo:rig.bbmodel":model["hash"],"demo:textures/wood.png":texture,
                  "other:oak.png":texture},
        "entries":[
            {"id":id(1),"schema_version":1,"key":"demo:arm","definition":{"kind":"rig",
             "data":{"model":model,"textures":{"skin":{"path":"other:oak.png","hash":texture}}}}},
            {"id":id(2),"schema_version":1,"key":"demo:chair","definition":{"kind":"furniture",
             "data":{"model":model,"rotation":"free"}}}
        ]
    }))
    .unwrap();
    (
        set,
        HashMap::from([(BlobId::digest(&bytes), bytes), (texture, image)]),
    )
}

fn file(key: &Key, folder: &str, suffix: &str) -> String {
    format!("assets/{}/{folder}/{}{suffix}", key.namespace(), key.path())
}

#[test]
fn a_texture_on_no_face_is_looked_up_but_not_used() {
    let mut source = project();
    for name in ["spare", "twin"] {
        source["textures"].as_array_mut().unwrap().push(json!({
            "id": name, "name": format!("{name}.png"),
            "relative_path": format!("textures/{name}.png"), "uv_width": 32, "uv_height": 64,
        }));
    }
    // The twin has the bytes of the first texture, and faces show both.
    source["elements"][1]["faces"]["south"]["texture"] = json!(2);
    let (mut set, blobs) = fixture(&source);
    let [wood, twin, spare]: [Key; 3] =
        ["wood", "twin", "spare"].map(|name| format!("demo:textures/{name}.png").parse().unwrap());
    let picture = set.assets[&wood].clone();
    set.assets.insert(twin.clone(), picture);
    // Nobody has this file, so reading it would fail.
    let absent = BlobId::digest(b"spare").to_string().parse().unwrap();
    set.assets.insert(spare.clone(), absent);
    for target in TARGETS {
        let pack = compile(&set, &blobs, CompileOptions::new(target)).unwrap();
        assert!(pack.consulted.contains(&spare) && !pack.used.contains(&spare));
        assert!(pack.used.contains(&wood) && pack.used.contains(&twin));
        let registry = std::str::from_utf8(&pack.registry).unwrap();
        assert!(!registry.contains("spare.png"));
        // The files that a release records are enough to build it again.
        let mut recorded = set.clone();
        recorded.assets.retain(|path, _| pack.used.contains(path));
        let again = compile(&recorded, &blobs, CompileOptions::new(target)).unwrap();
        assert_eq!((again.zip, again.registry), (pack.zip, pack.registry));
    }
}

#[test]
fn blockbench_items_flatten_static_groups_and_reject_display_only_geometry() {
    let mut source = project();
    source["meta"]["model_format"] = json!("java_block");
    source["outliner"][0]["rotation"] = json!([0, 0, 0]);
    source["outliner"][0]["children"][0]["rotation"] = json!([0, 0, 0]);
    source["elements"][0]["from"] = json!([0, 7, 0]);
    source["elements"][0]["to"] = json!([12, 9, 1]);
    source["elements"][1]["rotation"] = json!([0, 45, 0]);
    let build = |source: &Value, target| {
        let (mut set, blobs) = fixture(source);
        let model = json!(set.entries[0])["definition"]["data"]["model"].clone();
        set.entries =
            vec![serde_json::from_value(json!({
            "id":id(1), "key":"demo:tool", "schema_version":1,
            "definition":{"kind":"item","data":{
                "model":model, "material":"minecraft:paper", "display_name":[{"text":"Tool"}]
            }}
        })).unwrap()];
        compile(&set, &blobs, CompileOptions::new(target))
    };
    for target in TARGETS {
        let pack = build(&source, target).unwrap();
        pack.verify().unwrap();
        let manifest = &pack.manifest;
        assert!(manifest.rigs.is_empty());
        assert!(manifest.allocations.part_models.is_empty());
        assert_eq!(
            manifest.allocations.item_models[&id(1)].as_str(),
            "demo:tool"
        );
        let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
        let mut read =
            |name: &str| serde_json::from_reader::<_, Value>(zip.by_name(name).unwrap()).unwrap();
        let item = read("assets/demo/items/tool.json");
        let model = serde_json::from_value(item["model"]["model"].clone()).unwrap();
        let model = read(&file(&model, "models", ".json"));
        let elements = model["elements"].as_array().unwrap();
        assert_eq!(elements.len(), 2);
        let beam = elements
            .iter()
            .find(|e| e["faces"]["north"].is_object())
            .unwrap();
        assert_eq!(beam["from"], json!([-1., 6., -1.]));
        assert_eq!(beam["to"], json!([13., 10., 2.]));
        let hinge = elements
            .iter()
            .find(|e| e["faces"]["south"].is_object())
            .unwrap();
        assert_eq!(hinge["rotation"]["origin"], json!([14., 8., -2.]));
        let sprite: Key = serde_json::from_value(model["textures"]["t0"].clone()).unwrap();
        assert!(
            manifest
                .files
                .contains_key(&file(&sprite, "textures", ".png"))
        );
    }

    for change in 0..3 {
        let mut invalid = source.clone();
        match change {
            0 => invalid["outliner"][0]["rotation"] = json!([0, 30, 0]),
            1 => invalid["elements"][0]["to"] = json!([64, 9, 1]),
            _ => invalid["elements"][1]["rotation"] = json!([15, -60, 5]),
        }
        let error = build(&invalid, Target::Java1_21_4).unwrap_err();
        assert_eq!(
            error.diagnostics[0].code,
            DiagnosticCode::UnsupportedFeature
        );
        assert!(
            error.diagnostics[0]
                .path
                .starts_with("/entries/0/definition/data/model")
        );
    }
}

#[test]
fn nested_displays_resolve_to_scaled_textured_geometry_in_the_target_atlas() {
    let (set, blobs) = fixture(&project());
    for target in TARGETS {
        let legacy = target == Target::Java1_21_4;
        let pack = compile(&set, &blobs, CompileOptions::new(target)).unwrap();
        pack.manifest.verify(&pack.zip, &pack.registry).unwrap();
        let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
        let mut read =
            |name: &str| serde_json::from_reader::<_, Value>(zip.by_name(name).unwrap()).unwrap();
        let atlas = if legacy { "blocks" } else { "items" };
        let atlas = read(&format!("assets/minecraft/atlases/{atlas}.json"));
        assert_eq!(atlas["sources"].as_array().unwrap().len(), 1);
        let sprite: Key = serde_json::from_value(atlas["sources"][0]["resource"].clone()).unwrap();
        let files = &pack.manifest.files;
        assert_eq!(files.keys().filter(|k| k.ends_with(".png")).count(), 1);
        assert_eq!(
            files[&file(&sprite, "textures", ".png")].blake3.to_string(),
            set.assets[&"other:oak.png".parse().unwrap()].to_string()
        );

        let count = if legacy { 2 } else { 1 };
        // Each owner gets distinct selectors even when all geometry is shared.
        let parts = &pack.manifest.allocations.part_models;
        assert_ne!(parts[&id(1)]["bone:arm"], parts[&id(2)]["bone:arm"]);
        assert_eq!(
            files
                .keys()
                .filter(|k| k.split('/').nth(2) == Some("models"))
                .count(),
            count
        );
        let mut geometry = |key: &Key| {
            let item = read(&file(key, "items", ".json"));
            assert_eq!(item["model"]["type"], "minecraft:model");
            let model = serde_json::from_value(item["model"]["model"].clone()).unwrap();
            read(&file(&model, "models", ".json"))
        };
        for owner in [id(1), id(2)] {
            let nodes = &pack.manifest.rigs[&owner].nodes;
            assert_eq!(nodes.iter().filter(|n| n.display.is_some()).count(), count);
            let node = |name: &str| nodes.iter().find(|n| n.id == name).unwrap();
            let base = node("bone:base");
            assert!(base.display.is_none() && base.parent.is_none());
            assert_eq!(base.pivot, [10., 4., 0.]);
            assert_eq!(base.rotation, [0., 30., 0.]);
            let arm = node("bone:arm");
            assert_eq!(nodes[arm.parent.unwrap()].id, base.id);
            assert_eq!(arm.pivot, [2., 4., -2.]);
            assert_eq!(arm.rotation, [5., 0., 0.]);
            let display = arm.display.as_ref().unwrap();
            assert_eq!(display.item_model, parts[&owner][&arm.id]);
            assert_eq!((display.scale, display.compensation), (0.5, 2.));
            let model = geometry(&display.item_model);
            let elements = model["elements"].as_array().unwrap();
            assert_eq!(elements.len(), if legacy { 1 } else { 2 });
            let beam = elements
                .iter()
                .find(|e| e["faces"]["north"].is_object())
                .unwrap();
            assert_eq!(beam["from"], json!([-16., 7., 7.]));
            assert_eq!(beam["to"], json!([32., 9., 9.]));
            let face = &beam["faces"]["north"];
            assert_eq!(face["uv"], json!([8., 1., 0., 8.]));
            assert_eq!(face["rotation"], 90);
            let slot = face["texture"].as_str().unwrap().strip_prefix('#').unwrap();
            assert_eq!(model["textures"][slot], sprite.as_str());

            if legacy {
                let split = node("cube:hinge");
                assert_eq!(nodes[split.parent.unwrap()].id, arm.id);
                assert_eq!(split.pivot, [2., 0., 0.]);
                assert_eq!(split.rotation, [15., -60., 5.]);
                let hinge = geometry(&split.display.as_ref().unwrap().item_model);
                let element = &hinge["elements"][0];
                assert_eq!(element["from"], json!([8., 7., 8.]));
                assert_eq!(element["to"], json!([10., 9., 10.]));
                assert!(element.get("rotation").is_none());
            } else {
                let hinge = elements
                    .iter()
                    .find(|e| e["faces"]["south"].is_object())
                    .unwrap();
                let rotation = &hinge["rotation"];
                assert_eq!(rotation["origin"], json!([9., 8., 8.]));
                assert_eq!(rotation["x"], 15.);
                assert_eq!(rotation["y"], -60.);
                assert_eq!(rotation["z"], 5.);
                assert!(rotation.get("axis").is_none());
            }
        }
    }
}

#[test]
fn reservations_survive_reordering_removal_replacement_and_restoration() {
    let (set, blobs) = fixture(&project());
    let mut shuffled = project();
    shuffled["elements"].as_array_mut().unwrap().reverse();
    shuffled["outliner"][0]["children"][0]["children"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let (mut reversed, reordered) = fixture(&shuffled);
    reversed.entries.reverse();
    let mut replacement = project();
    replacement["outliner"][0]["children"][0]["uuid"] = json!("replacement");
    let (changed, updated) = fixture(&replacement);
    for target in TARGETS {
        let first = compile(&set, &blobs, CompileOptions::new(target)).unwrap();
        let original = &first.manifest.allocations;
        let shuffled = compile(&reversed, &reordered, CompileOptions::new(target)).unwrap();
        assert_eq!(first.zip, shuffled.zip);
        assert_eq!(*original, shuffled.manifest.allocations);
        let mut options = CompileOptions::new(target);
        options.previous = Some(original);
        let removed = compile(&changed, &updated, options).unwrap();
        let retained = &removed.manifest.allocations;
        let old = &original.part_models[&id(1)]["bone:arm"];
        assert_eq!(*old, retained.part_models[&id(1)]["bone:arm"]);
        assert_ne!(*old, retained.part_models[&id(1)]["bone:replacement"]);
        assert!(
            !removed
                .manifest
                .files
                .contains_key(&file(old, "items", ".json"))
        );
        let mut options = CompileOptions::new(target);
        options.previous = Some(retained);
        let restored = compile(&set, &blobs, options).unwrap();
        assert_eq!(first.zip, restored.zip);
    }
}

#[test]
fn registered_texture_matches_the_furniture_binding() {
    let dir = tempfile::tempdir().unwrap();
    let store = BlobStore::open(dir.path()).unwrap();
    let pipeline = AssetPipeline::new(&store);
    for link in ["textures/wood.png", "./textures/wood.png"] {
        let mut source = project();
        source["textures"][0]["name"] = json!("label.png");
        source["textures"][0]["relative_path"] = json!(link);
        source["textures"][0]["path"] = json!("other/label.png");
        let bytes = serde_json::to_vec(&source).unwrap();
        let asset = pipeline
            .ingest(&bytes, DeclaredKind::Blockbench, &Limits::default())
            .unwrap();
        let atoll_pack::assets::AssetMetadata::Model(meta) = asset.metadata else {
            panic!("expected model metadata");
        };
        assert_eq!(meta.textures, ["textures/wood.png"]);
        let (mut set, blobs) = fixture(&source);
        set.entries.remove(0);
        let pack = compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap();
        let key: Key = format!("demo:{}", meta.textures[0]).parse().unwrap();
        assert!(pack.used.contains(&key));
    }
}

#[test]
fn missing_external_texture_fails_at_the_source_slot_unless_explicitly_bound() {
    let (mut set, blobs) = fixture(&project());
    set.assets
        .remove(&"demo:textures/wood.png".parse().unwrap());
    let err = compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap_err();
    let finding = &err.diagnostics[0];
    assert_eq!(finding.code, DiagnosticCode::MissingTexture);
    assert!(
        finding
            .path
            .starts_with("/entries/1/definition/data/model/")
    );
    set.entries.pop();
    compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap();
}

#[test]
fn embedded_rectangles_and_qualified_external_slots_preserve_distinct_pixels() {
    let mut image = Vec::new();
    let mut writer = png::Encoder::new(&mut image, 3, 2).write_header().unwrap();
    writer.write_image_data(&[3, 2, 1, 0, 1, 2]).unwrap();
    writer.finish().unwrap();

    let mut source = project();
    source["textures"] = json!([
        {"name":"wood.png","namespace":"extra","folder":"trim"},
        {"name":"demo:wood.png"},
        {"name":"wood.png","path":"/ignored/editor/link.png","source":format!("data:image/png;base64,{}", STANDARD.encode(&image))}
    ]);
    source["elements"][1]["faces"]["south"]["texture"] = json!(1);
    source["elements"][1]["faces"]["east"] = json!({"texture":2,"uv":[0,0,16,16]});
    let temp = tempfile::tempdir().unwrap();
    let store = BlobStore::open(temp.path()).unwrap();
    let ingest = |project: &Value| {
        AssetPipeline::new(&store).ingest(
            &serde_json::to_vec(project).unwrap(),
            DeclaredKind::Blockbench,
            &Limits::default(),
        )
    };
    ingest(&source).unwrap();
    let mut broken = source.clone();
    broken["textures"][2]["source"] = json!("data:image/png;base64,AA==");
    assert!(ingest(&broken).is_err());
    let (mut set, mut blobs) = fixture(&source);
    set.entries.remove(0);
    let hash = BlobId::digest(&image);
    set.assets.insert(
        "extra:textures/trim/wood.png".parse().unwrap(),
        hash.to_string().parse().unwrap(),
    );
    blobs.insert(hash, image);
    let compiled = compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap();
    let pngs: Vec<_> = compiled
        .manifest
        .files
        .iter()
        .filter(|(k, _)| k.ends_with(".png"))
        .collect();
    assert_eq!(pngs.len(), 2);
    assert!(pngs.iter().any(|(_, file)| file.blake3 == hash));
    set.assets
        .remove(&"extra:textures/trim/wood.png".parse().unwrap());
    let error = compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::MissingTexture);
}

#[test]
fn retired_parts_share_the_selector_namespace_and_runtime_metadata_is_verified() {
    let (set, blobs) = fixture(&project());
    let mut pack = compile(&set, &blobs, CompileOptions::new(TARGETS[0])).unwrap();
    let mut prior = pack.manifest.allocations.clone();
    let key = prior.part_models[&id(1)]["bone:arm"].clone();
    prior.item_models.insert(id(9), key);
    let options = CompileOptions {
        previous: Some(&prior),
        ..CompileOptions::new(TARGETS[0])
    };
    let error = compile(&ContentSet::default(), &blobs, options).unwrap_err();
    assert_eq!(
        error.diagnostics[0].code,
        DiagnosticCode::AllocationConflict
    );
    pack.manifest.rigs.get_mut(&id(1)).unwrap().nodes[0].pivot[0] += 1.;
    assert_eq!(
        pack.manifest
            .verify(&pack.zip, &pack.registry)
            .unwrap_err()
            .code,
        DiagnosticCode::Integrity
    );
}

/// Run with the same directory as atoll-model's corpus check. Use anonymous
/// snapshot keys and report aggregate counts only, even on invalid input.
#[test]
#[ignore = "requires a local ATOLL_BBMODEL_CORPUS directory"]
fn compile_directory() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::var_os("ATOLL_BBMODEL_CORPUS").ok_or("ATOLL_BBMODEL_CORPUS is required")?;
    let mut pending = vec![PathBuf::from(root)];
    let mut files = vec![];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("bbmodel"))
            {
                files.push(entry.path());
            }
        }
    }
    assert!(!files.is_empty(), "no .bbmodel files found");
    files.sort();
    let temp = tempfile::tempdir()?;
    let blobs = BlobStore::open(temp.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let mut set = ContentSet::default();
    for (i, path) in files.iter().enumerate() {
        let bytes = fs::read(path)?;
        let hash = pipeline
            .ingest(&bytes, DeclaredKind::Blockbench, &Limits::default())
            .map_err(|error| format!("input {i} failed ingestion: {}", error.message))?
            .hash;
        let path = format!("corpus:{i}.bbmodel");
        set.assets.insert(path.parse()?, hash.to_string().parse()?);
        set.entries.push(serde_json::from_value(json!({
            "id":id(i + 1), "key":format!("corpus:rig_{i}"), "schema_version":1,
            "definition":{"kind":"rig","data":{"model":{"path":path,"hash":hash}}}
        }))?);
    }
    for target in TARGETS {
        let pack = compile(&set, &blobs, CompileOptions::new(target)).map_err(|error| {
            format!(
                "{target:?} failed with {:?}",
                error.diagnostics.first().map(|d| d.code)
            )
        })?;
        pack.manifest.verify(&pack.zip, &pack.registry)?;
        let rigs = &pack.manifest.rigs;
        assert_eq!(rigs.len(), files.len());
        let displays = rigs
            .values()
            .flat_map(|rig| &rig.nodes)
            .filter(|n| n.display.is_some())
            .count();
        println!(
            "{target:?} compiled {} rigs, {displays} displays, {} ZIP members, {} warnings",
            rigs.len(),
            pack.manifest.files.len(),
            pack.warnings.len()
        );
    }
    Ok(())
}

#[test]
fn a_mob_hitbox_on_an_unknown_bone_blocks_the_build() {
    let build = |bone: &str| {
        let (mut set, blobs) = fixture(&project());
        set.entries.push(
            serde_json::from_value(json!({
                "id":id(3), "schema_version":1, "key":"demo:golem",
                "definition":{"kind":"mob","data":{
                    "model":id(1),
                    "stats":{"max_health":20,"movement_speed":0.1,"attack_damage":2},
                    "hitboxes":[{"min":[0,0,0],"max":[1,1,1]},
                                {"min":[0,0,0],"max":[1,1,1],"bone":bone}]
                }}
            }))
            .unwrap(),
        );
        compile(&set, &blobs, CompileOptions::new(Target::Java26_4_1))
    };
    build("arm").unwrap();
    let error = build("tail").unwrap_err();
    let [finding] = &error.diagnostics[..] else {
        panic!("expected one finding")
    };
    assert_eq!(
        finding.code,
        DiagnosticCode::Content(atoll_content::DiagnosticCode::UnresolvedReference)
    );
    assert_eq!(finding.path, "/entries/2/definition/data/hitboxes/1/bone");
    assert!(finding.message.contains("demo:golem"));
}

#[test]
fn a_server_gets_mobs_bones_and_clips_from_the_registry_alone() {
    let mut source = project();
    source["animations"] = json!([{"name":"stride","length":1,"loop":"loop","animators":{"arm":{
        "type":"bone", "keyframes":[
            {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
            {"time":1,"channel":"rotation","data_points":[{"x":0,"y":0,"z":30}]}
    ]}}}]);
    let build = |walk: &str, scene_clip: &str| {
        let (mut set, blobs) = fixture(&source);
        set.entries.push(
            serde_json::from_value(json!({
                "id":id(3), "schema_version":1, "key":"demo:golem",
                "definition":{"kind":"mob","data":{
                    "model":id(1), "animations":{"walk":walk},
                    "stats":{"max_health":20,"movement_speed":0.1,"attack_damage":2},
                    "hitboxes":[{"min":[0,0,0],"max":[1,1,1],"bone":"arm","damage":2}]
                }}
            }))
            .unwrap(),
        );
        set.entries.push(
            serde_json::from_value(json!({
                "id":id(4), "schema_version":1, "key":"demo:arrival",
                "definition":{"kind":"scene","data":{
                    "duration_ticks":40, "cancellation":"skippable",
                    "tracks":[{"kind":"actor","actor":{"kind":"mob","id":id(3)},
                        "cues":[{"tick":0,"value":scene_clip}]}]
                }}
            }))
            .unwrap(),
        );
        compile(&set, &blobs, CompileOptions::new(Target::Java26_4_1))
    };
    let pack = build("stride", "stride").unwrap();
    pack.verify().unwrap();
    let release = release_mobs(&pack.registry).unwrap();
    // Furniture has a baked graph too, but no server poses it.
    assert_eq!(release.rigs.keys().collect::<Vec<_>>(), [&id(1)]);
    let rig = &release.rigs[&id(1)];
    assert_eq!(rig.graph, pack.manifest.rigs[&id(1)]);
    assert_eq!(rig.motion.clips[0].name, "stride");
    assert_eq!(rig.motion.bones["arm"], "arm");
    let (key, mob) = &release.mobs[&id(3)];
    assert_eq!((key.as_str(), mob.model), ("demo:golem", id(1)));
    assert_eq!(mob.hitboxes[0].damage, 2.);
    assert_eq!(release.scenes[&id(4)].0.as_str(), "demo:arrival");
    let error = build("stride", "gallop").unwrap_err();
    assert_eq!(
        error.diagnostics[0].path,
        "/entries/3/definition/data/tracks/0/cues/0/value"
    );

    let error = build("gallop", "stride").unwrap_err();
    assert_eq!(
        error.diagnostics[0].path,
        "/entries/2/definition/data/animations/walk"
    );

    // One curve that servers cannot play blocks the build, even in a clip
    // that no mob names.
    let mut curved = source.clone();
    let mut second = curved["animations"][0].clone();
    second["name"] = json!("curl");
    second["animators"]["arm"]["keyframes"][0]["interpolation"] = json!("bezier");
    curved["animations"].as_array_mut().unwrap().push(second);
    let (set, blobs) = fixture(&curved);
    let error = compile(&set, &blobs, CompileOptions::new(Target::Java26_4_1)).unwrap_err();
    assert_eq!(
        error.diagnostics[0].path,
        "/entries/0/definition/data/model/animations/1"
    );
    assert!(error.diagnostics[0].message.contains("curl"), "{error:?}");

    // Without its rig data the registry is not complete.
    let mut registry: Value = serde_json::from_slice(&pack.registry).unwrap();
    registry.as_object_mut().unwrap().remove("motions").unwrap();
    assert!(release_mobs(&serde_json::to_vec(&registry).unwrap()).is_err());
}

#[path = "bedrock_corpus.rs"]
mod bedrock_corpus;
