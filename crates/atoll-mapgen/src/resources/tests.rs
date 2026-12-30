#![allow(clippy::unwrap_used)]

use super::*;
use std::{
    collections::HashMap,
    io::{Cursor, Write},
};

use atoll_pack::compiler::{CompileOptions, Target, carrier_state, compile};
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

fn rgba(colors: &[[u8; 4]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, colors.len() as u32);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(colors.as_flattened()).unwrap();
    writer.finish().unwrap();
    bytes
}

fn archive(files: &[(&str, Value)], sprites: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, value) in files {
        writer
            .start_file(*name, SimpleFileOptions::DEFAULT)
            .unwrap();
        serde_json::to_writer(&mut writer, value).unwrap();
    }
    for (name, bytes) in sprites {
        writer
            .start_file(*name, SimpleFileOptions::DEFAULT)
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn state(name: &str, properties: &[(&str, &str)]) -> BlockState {
    BlockState {
        name: name.into(),
        properties: properties
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

const PAINT: &str = "assets/test/textures/block/paint.png";
const SHAPE: &str = "assets/test/models/block/shape.json";
const STATE: &str = "assets/test/blockstates/panel.json";

#[test]
fn translucent_bindings_do_not_change_shared_cutout_sprites() {
    let files = [
        (STATE, json!({"variants":{"":{"model":"test:block/shape"}}})),
        (
            SHAPE,
            json!({
                "textures":{
                    "pane":"#glass",
                    "glass":{"sprite":"test:block/paint","force_translucent":true},
                    "leaf":"test:block/paint"
                },
                "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
                    "north":{"texture":"#pane"},
                    "south":{"texture":"#leaf","tintindex":0}
                }}]
            }),
        ),
    ];
    let pixels = rgba(&[[99, 72, 81, 255], [0, 0, 0, 0]]);
    let archive_bytes = archive(&files, &[(PAINT, pixels.clone())]);
    let mut resources = Resources::new(Some(&archive_bytes), None, None).unwrap();
    let model = resources.block(&state("test:panel", &[]), 0);
    assert_eq!(model.diagnostic, None);
    let pane = &model.quads[0];
    let leaf = &model.quads[1];
    assert_eq!(pane.pass, Pass::Translucent);
    assert_eq!(leaf.pass, Pass::Cutout);
    assert!(leaf.tinted);
    assert!(Arc::ptr_eq(&pane.texture, &leaf.texture));
    let id = pane.texture.id;
    assert!(resources.vanilla_sprite(PAINT, id).is_some());
    assert!(
        resources
            .vanilla_sprite(PAINT, BlobId::digest(b"wrong"))
            .is_none()
    );
    let pack = archive(&[], &[(PAINT, pixels)]);
    let mut layered = Resources::new(Some(&archive_bytes), Some(&pack), None).unwrap();
    let replacement = layered.block(&state("test:panel", &[]), 0);
    assert!(
        layered
            .vanilla_sprite(PAINT, replacement.quads[0].texture.id)
            .is_none()
    );
}

#[test]
fn an_invisible_barrier_can_hold_visible_water() {
    let client = archive(
        &[
            (
                "assets/minecraft/blockstates/barrier.json",
                json!({"variants":{"":{"model":"test:block/shape"}}}),
            ),
            (SHAPE, json!({"textures":{"particle":"test:block/paint"}})),
        ],
        &[(
            "assets/minecraft/textures/block/water_still.png",
            rgba(&[[105, 140, 180, 122]]),
        )],
    );
    let mut resources = Resources::new(Some(&client), None, None).unwrap();
    let dry = resources.block(&state("minecraft:barrier", &[]), 0);
    assert!(dry.quads.is_empty());
    assert!(!dry.occludes);
    assert_eq!(dry.diagnostic, None);
    let wet = resources.block(&state("minecraft:barrier", &[("waterlogged", "true")]), 0);
    assert_eq!(wet.diagnostic, None);
    assert_eq!(wet.quads.len(), 6);
    assert!(
        wet.quads
            .iter()
            .all(|q| q.water && q.pass == Pass::Translucent)
    );
}

#[test]
fn tint_indices_follow_the_block_even_when_the_model_is_shared() {
    let mut files = vec![(
        SHAPE,
        json!({
            "elements":[{"from":[0,0,0],"to":[16,9,16],"faces":{
                "up":{"texture":"test:block/paint","tintindex":0}
            }}]
        }),
    )];
    let names = [
        "water_cauldron",
        "powder_snow_cauldron",
        "spruce_leaves",
        "oak_leaves",
    ]
    .map(|name| file(name, "blockstates", ".json"));
    for path in &names {
        files.push((path, json!({"variants":{"":{"model":"test:block/shape"}}})));
    }
    let client = archive(&files, &[(PAINT, rgba(&[[137, 137, 137, 255]]))]);
    let mut resources = Resources::new(Some(&client), None, None).unwrap();
    let mut model = |name| resources.block(&state(name, &[]), 0);
    assert!(model("water_cauldron").quads[0].water);
    assert!(!model("powder_snow_cauldron").quads[0].tinted);
    assert!(model("spruce_leaves").quads[0].dye.is_some());
    let oak = model("oak_leaves");
    assert!(oak.quads[0].tinted);
    assert!(oak.quads[0].dye.is_none());
}

#[test]
fn a_tinted_overlay_does_not_open_an_opaque_cube() {
    let mut faces = palette_quads("dirt");
    let mut overlay = palette_quads("oak_leaves").remove(0);
    overlay.tinted = true;
    faces.push(overlay);
    assert!(full_cube(&faces));
    faces.remove(0);
    assert!(!full_cube(&faces));
}

#[test]
fn layers_inherit_geometry_override_bindings_and_lock_uv_in_world_space() {
    let vanilla = archive(
        &[
            (STATE, json!({"variants":{"":{"model":"test:block/old"}}})),
            (
                SHAPE,
                json!({"textures":{"face":"#pigment","pigment":"test:block/old"},"elements":[
                {"from":[0,0,0],"to":[8,4,16],"faces":{
                    "north":{"texture":"#face","cullface":"north","rotation":90},
                    "up":{"texture":"#face","tintindex":0}
                }}]}),
            ),
            (
                "assets/test/models/block/mid.json",
                json!({"parent":"test:block/shape"}),
            ),
        ],
        &[
            (PAINT, rgba(&[[24, 32, 55, 255]])),
            ("unrelated/data.bin", vec![42]),
        ],
    );
    let project = [
        (
            STATE,
            json!({"variants":{
                "facing=east,locked=true":{"model":"test:block/blue","y":90,"uvlock":true},
                "facing=east,locked=false":{"model":"test:block/blue","y":90}
            }}),
        ),
        (
            "assets/test/models/block/blue.json",
            json!({"parent":"test:block/mid","textures":{"pigment":"test:block/paint"}}),
        ),
    ];
    let pack = archive(&project, &[(PAINT, rgba(&[[55, 77, 122, 255]]))]);
    let mut resources = Resources::new(Some(&vanilla), Some(&pack), None).unwrap();
    assert!(!resources.assets.files.contains_key("unrelated/data.bin"));
    let block = |locked: &str| state("test:panel", &[("facing", "east"), ("locked", locked)]);
    let locked = resources.block(&block("true"), 0);
    assert_eq!(locked.diagnostic, None);
    assert_eq!(locked.quads.len(), 2);
    assert!(!locked.occludes);
    let north = &locked.quads[0];
    assert_eq!(north.cull, Some([1, 0, 0]));
    assert_eq!(north.positions[0], [1., 0.25, 0.5]);
    assert_eq!(north.uv[0], [0.5, 1.]);
    let top = &locked.quads[1];
    assert!(top.tinted);
    assert_eq!(top.uv[0], [1., 0.]);
    assert_eq!(top.texture.average, [55, 77, 122, 255]);
    assert!(top.texture.vanilla_path.is_none());
    let unlocked = resources.block(&block("false"), 1);
    assert_eq!(unlocked.quads[1].uv[0], [0., 0.]);
    assert_eq!(unlocked.quads[1].positions, top.positions);
    let external = archive(&project, &[]);
    let mut resources = Resources::new(Some(&vanilla), Some(&external), None).unwrap();
    let local = resources.block(&block("true"), 0);
    assert_eq!(local.quads[1].texture.vanilla_path.as_deref(), Some(PAINT));
    assert_ne!(local.digest, locked.digest);
}

#[test]
fn multipart_conditions_weighted_variants_and_waterlogging_are_deterministic() {
    let pack = archive(
        &[
            (
                STATE,
                json!({"multipart":[
                    {"apply":[{"model":"test:block/shape","weight":2},{"model":"test:block/shape","y":90}]},
                    {"when":{"AND":[{"powered":true},{"OR":[{"axis":"x|z"},{"facing":"!south"}]}]},"apply":{"model":"test:block/shape","x":90}},
                    {"when":{"powered":"false"},"apply":{"model":"test:block/absent"}}
                ]}),
            ),
            (
                SHAPE,
                json!({"elements":[{"from":[0,0,0],"to":[16,8,16],
            "rotation":{"origin":[8,8,8],"axis":"y","angle":90},
            "faces":{"north":{"texture":"test:block/paint","cullface":"north"}}}]}),
            ),
            (
                "assets/test/textures/block/paint.png.mcmeta",
                json!({"animation":{"frames":[{"index":1,"time":2},0]}}),
            ),
        ],
        &[(PAINT, rgba(&[[21, 36, 187, 255], [54, 72, 177, 128]]))],
    );
    let mut r = Resources::new(None, Some(&pack), None).unwrap();
    let powered = state(
        "test:panel",
        &[("axis", "x"), ("powered", "true"), ("waterlogged", "true")],
    );
    let model = r.block(&powered, 0);
    assert_eq!(model.diagnostic, None);
    assert_eq!(model.quads.len(), 8);
    assert_eq!(model.quads[0].positions[0], [0., 0.5, 0.]);
    assert_eq!(model.quads[1].cull, Some([0, -1, 0]));
    assert_eq!(model.quads[0].texture.average, [54, 72, 177, 128]);
    assert_eq!(model.quads[0].pass, Pass::Translucent);
    assert!(model.quads[2..].iter().all(|q| q.water && q.tinted));
    assert!(Arc::ptr_eq(&model, &r.block(&powered, 1)));
    assert_eq!(r.block(&powered, 2).quads[0].cull, Some([1, 0, 0]));
    let simple = r.block(
        &state("test:panel", &[("axis", "y"), ("powered", "true")]),
        0,
    );
    assert_eq!(simple.quads.len(), 1);
}

#[test]
fn generated_carrier_uses_compiled_texture_without_a_client_jar() {
    let template = br#"{"parent":"minecraft:block/cube_all"}"#.to_vec();
    let texture = rgba(&[[166, 76, 45, 255]]);
    let model = BlobId::digest(&template);
    let sprite = BlobId::digest(&texture);
    let authored=serde_json::from_value(json!({
        "assets":{"test:model.json":model,"test:textures/block/paint.png":sprite},
        "entries":[{"id":ContentId::generate(),"schema_version":1,"key":"test:brick",
                    "definition":{"kind":"block","data":{"model":{"path":"test:model.json","hash":model},
                        "textures":{"all":{"path":"test:textures/block/paint.png","hash":sprite}},
                        "carrier":"note_block","hardness":1.5}}}]
    })).unwrap();
    let pack = compile(
        &authored,
        &HashMap::from([(model, template), (sprite, texture)]),
        CompileOptions::new(Target::Java26_4_1),
    )
    .unwrap();
    let slot = &pack.manifest.allocations.blocks.assignments[0];
    let (name, key) = carrier_state(slot.family, slot.slot).unwrap();
    let properties = key
        .split(',')
        .map(|s| s.split_once('=').unwrap())
        .collect::<Vec<_>>();
    let mut r = Resources::new(None, Some(&pack.zip), Some(&pack.registry)).unwrap();
    let model = r.block(&state(name, &properties), 0);
    assert_eq!(model.diagnostic, None);
    assert!(model.occludes);
    assert_eq!(model.quads.len(), 6);
    assert!(
        model
            .quads
            .iter()
            .all(|q| q.texture.average == [166, 76, 45, 255])
    );
}

#[test]
fn rig_composes_parent_pivot_rotation_and_display_only_compensation() {
    let asset = ContentId::generate();
    let placement: Placement = serde_json::from_value(json!({
        "asset":asset,"item":ContentId::generate(),"revision":BlobId::digest(b"rig"),
        "position":{"dimension":"minecraft:overworld","xyz":[100,40,47]},
        "transform":[[1,0,0,3],[0,1,0,1],[0,0,1,0]]
    }))
    .unwrap();
    let item_hash = BlobId::digest(b"item");
    let registry = serde_json::to_vec(&json!({"content":{
        "assets":{"test:asset":placement.revision,"test:item":item_hash},
        "entries":[
            {"id":asset,"definition":{"kind":"rig","data":{"model":{"path":"test:asset","hash":placement.revision}}}},
            {"id":placement.item,"definition":{"kind":"item","data":{"model":{"path":"test:item","hash":item_hash}}}}
        ]
    },"rigs":{asset.to_string():{"nodes":[
        {"id":"r","parent":null,"pivot":[0,16,0],"rotation":[0,90,0],"display":null},
        {"id":"part","parent":0,"pivot":[16,0,0],"rotation":[0,0,0],
         "display":{"item_model":"test:part","scale":0.5,"compensation":2.0}}
    ]}}}))
    .unwrap();
    let pack = archive(
        &[
            (
                "assets/test/items/part.json",
                json!({"model":{"type":"minecraft:model","model":"test:block/shape"}}),
            ),
            (
                SHAPE,
                json!({"elements":[{"from":[8,8,8],"to":[16,16,16],"faces":{
            "north":{"texture":"test:block/paint","cullface":"north"}}}]}),
            ),
        ],
        &[(PAINT, rgba(&[[55, 77, 122, 255]]))],
    );
    let mut resources = Resources::new(None, Some(&pack), Some(&registry)).unwrap();
    let model = resources.placement(&placement);
    assert_eq!(model.diagnostic, None);
    assert_eq!(model.quads[0].positions[0], [3., 3., -2.]);
    assert_eq!(model.quads[0].cull, None);
    // The represented item may have no model; it must still be a live item.
    let with = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut document: serde_json::Value = serde_json::from_slice(&registry).unwrap();
        edit(&mut document["content"]);
        let bytes = serde_json::to_vec(&document).unwrap();
        let mut resources = Resources::new(None, Some(&pack), Some(&bytes)).unwrap();
        resources.placement(&placement).diagnostic.is_none()
    };
    let bare = |content: &mut serde_json::Value| {
        content["entries"][1]["definition"]["data"] = json!({"material":"minecraft:paper"});
    };
    assert!(with(&bare));
    assert!(!with(&|content| {
        bare(content);
        content["retired"] = json!([placement.item]);
    }));
    assert!(!with(&|content| {
        bare(content);
        content["entries"][1]["definition"]["kind"] = json!("block");
    }));
    assert!(!with(&|content| {
        content["assets"]["test:item"] = json!(BlobId::digest(b"other"));
    }));
    // The placed asset itself still needs its model.
    assert!(!with(&|content| {
        content["entries"][0]["definition"]["data"] = json!({});
    }));
    let mut changed = placement;
    changed.revision = BlobId::digest(b"new model");
    assert!(resources.placement(&changed).diagnostic.is_some());
}

#[test]
fn malformed_parent_cycles_missing_textures_and_huge_models_are_bounded() {
    let block = state("test:panel", &[]);
    for (doc, reason) in [
        (json!({"parent":"test:block/shape"}), "shape.json"),
        (
            json!({"parent":"block/cube_all","textures":{"all":"#loop","loop":"#all"}}),
            "#all",
        ),
        (
            json!({"parent":"block/cube_all","textures":{"all":"test:lost"}}),
            "lost.png",
        ),
        (
            json!({"elements":[{"from":[0,0,0],"to":[48,16,16],"faces":{"up":{"texture":"test:lost"}}}]}),
            "oversized",
        ),
    ] {
        let pack = archive(
            &[
                (STATE, json!({"variants":{"":{"model":"test:block/shape"}}})),
                (SHAPE, doc),
            ],
            &[],
        );
        let mut r = Resources::new(None, Some(&pack), None).unwrap();
        let model = r.block(&block, 0);
        let diagnostic = model.diagnostic.as_deref().unwrap();
        assert!(
            diagnostic.contains("test:panel") && diagnostic.contains(reason),
            "{diagnostic}"
        );
        assert_eq!(model.quads.len(), 6);
        assert!(!model.occludes);
    }
}

#[test]
fn over_limit_mesh_is_replaced_without_poisoning_other_assets() {
    let element =
        json!({"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"test:block/paint"}}});
    let pack = archive(
        &[
            (STATE, json!({"variants":{"":{"model":"test:block/shape"}}})),
            (SHAPE, json!({"elements":vec![element; MAX_QUADS+1]})),
            (
                "assets/test/blockstates/spare.json",
                json!({"variants":{"":{"model":"test:block/spare"}}}),
            ),
            (
                "assets/test/models/block/spare.json",
                json!({"parent":"block/cube_all","textures":{"all":"test:block/paint"}}),
            ),
        ],
        &[(PAINT, rgba(&[[1, 2, 3, 255]]))],
    );
    let mut resources = Resources::new(None, Some(&pack), None).unwrap();
    let huge = resources.block(&state("test:panel", &[]), 0);
    assert_eq!(huge.quads.len(), 6);
    assert!(huge.diagnostic.as_deref().unwrap().contains("oversized"));
    let spare = state("test:spare", &[]);
    let valid = resources.block(&spare, 0);
    assert!(valid.occludes);
    assert_eq!(valid.diagnostic, None);
    resources.start_tile();
    assert_eq!(valid.digest, resources.block(&spare, 123).digest);
}

#[test]
fn dependencies_track_selected_origins_missing_files_and_animation_metadata() {
    let files = [
        (STATE, json!({"variants":{"":{"model":"test:block/shape"}}})),
        (
            SHAPE,
            json!({"parent":"block/cube_all","textures":{"all":"test:block/paint"}}),
        ),
    ];
    let pixel = rgba(&[[21, 36, 187, 255]]);
    let pack = archive(&files, &[(PAINT, pixel.clone())]);
    let mut resources = Resources::new(None, Some(&pack), None).unwrap();
    resources.block(&state("test:panel", &[]), 0);
    let inputs = resources.dependencies().unwrap();
    let paths = inputs
        .iter()
        .map(|(path, id)| (path.as_str(), id.is_some()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        paths,
        BTreeMap::from([
            (STATE, true),
            (SHAPE, true),
            (PAINT, true),
            ("assets/test/textures/block/paint.png.mcmeta", false),
            ("assets/minecraft/models/block/cube_all.json", false),
        ])
    );
    assert!(resources.unchanged(&inputs));
    let unused = archive(
        &files,
        &[
            (PAINT, pixel.clone()),
            ("assets/test/textures/block/else.png", pixel.clone()),
        ],
    );
    assert!(
        Resources::new(None, Some(&unused), None)
            .unwrap()
            .unchanged(&inputs)
    );
    assert!(
        !Resources::new(Some(&pack), None, None)
            .unwrap()
            .unchanged(&inputs)
    );
    let sidecar = archive(
        &[(
            "assets/test/textures/block/paint.png.mcmeta",
            json!({"animation":{}}),
        )],
        &[],
    );
    assert!(
        Resources::new(Some(&sidecar), Some(&pack), None)
            .unwrap()
            .unchanged(&inputs)
    );
    let altered = archive(
        &[
            files[0].clone(),
            files[1].clone(),
            (
                "assets/test/textures/block/paint.png.mcmeta",
                json!({"animation":{}}),
            ),
        ],
        &[(PAINT, pixel)],
    );
    assert!(
        !Resources::new(None, Some(&altered), None)
            .unwrap()
            .unchanged(&inputs)
    );
    resources.start_tile();
    assert_eq!(resources.dependencies(), Some(Vec::new()));
    resources.block(&state("test:missing", &[]), 0);
    let misses = resources.dependencies().unwrap();
    assert_eq!(
        misses,
        vec![("assets/test/blockstates/missing.json".to_owned(), None)]
    );
    let fixed = archive(
        &[("assets/test/blockstates/missing.json", files[0].1.clone())],
        &[],
    );
    assert!(
        !Resources::new(None, Some(&fixed), None)
            .unwrap()
            .unchanged(&misses)
    );
}

#[test]
fn tracker_overflow_falls_back_to_full_cache_identity_for_one_tile() {
    let mut resources = Resources::new(None, None, None).unwrap();
    for index in 0..5000 {
        assert!(
            resources
                .assets
                .get(&format!("assets/test/models/{index}.json"))
                .is_none()
        );
    }
    assert!(resources.dependencies().is_none());
    resources.start_tile();
    assert_eq!(resources.dependencies(), Some(Vec::new()));
}

#[test]
fn particle_models_gain_textured_parts_without_embedding_the_client_sprite() {
    let pixel = || rgba(&[[91, 74, 62, 255]]);
    for (kind, sprite, count) in [
        ("chest", "entity/chest/normal", 18),
        ("skeleton_wall_skull", "entity/skeleton/skeleton", 6),
        ("red_wall_banner", "entity/banner/banner_base", 12),
        ("red_banner", "entity/banner/banner_base", 18),
        (
            "decorated_pot",
            "entity/decorated_pot/decorated_pot_side",
            18,
        ),
        ("black_shulker_box", "block/black_shulker_box", 6),
    ] {
        let path = file(kind, "blockstates", ".json");
        let skin = file(sprite, "textures", ".png");
        let vanilla = archive(
            &[
                (&path, json!({"variants":{"":{"model":"test:block/shape"}}})),
                (SHAPE, json!({"textures":{"particle":"test:block/paint"}})),
            ],
            &[
                (&skin, pixel()),
                (
                    "assets/minecraft/textures/entity/decorated_pot/decorated_pot_base.png",
                    pixel(),
                ),
                (
                    "assets/minecraft/textures/block/red_wool.png",
                    rgba(&[[204, 52, 33, 255]]),
                ),
            ],
        );
        let mut resources = Resources::new(Some(&vanilla), None, None).unwrap();
        let model = resources.block(&state(kind, &[("facing", "east")]), 0);
        assert_eq!(model.diagnostic, None, "{kind}");
        assert_eq!(model.quads.len(), count, "{kind}");
        assert_eq!(
            model.quads[0].texture.vanilla_path.as_deref(),
            Some(skin.as_str())
        );
        assert!(model.quads.iter().all(|face| {
            face.texture.vanilla_path.is_some()
                && face.uv.iter().flatten().all(|v| (0. ..=1.).contains(v))
        }));
        if kind.ends_with("_banner") {
            assert_eq!(model.quads[0].dye, None);
            assert_eq!(model.quads[count - 1].dye, Some([204, 52, 33]));
        }
        if kind == "chest" {
            // The latch faces east. The two north-facing halves meet along X.
            assert!(model.quads[12].positions.iter().all(|p| p[0] == 1.));
            for (half, x) in [("left", 1.), ("right", 0.)] {
                let half = resources.block(&state(kind, &[("facing", "north"), ("type", half)]), 0);
                assert!(half.quads[12].positions.iter().any(|p| p[0] == x));
            }
        }
        if kind == "skeleton_wall_skull" {
            assert!(
                model
                    .quads
                    .iter()
                    .flat_map(|f| f.positions)
                    .all(|p| p[0] <= 0.5)
            );
        }
    }
}

#[test]
fn bell_fills_its_mount_but_does_not_replace_a_pack_model() {
    let mount = json!({"elements":[{"from":[7,13,7],"to":[9,16,9],
        "faces":{"north":{"texture":"test:block/paint"}}}]});
    let vanilla = archive(
        &[
            (
                "assets/minecraft/blockstates/bell.json",
                json!({"variants":{"":{"model":"test:block/shape"}}}),
            ),
            (SHAPE, mount.clone()),
        ],
        &[
            (PAINT, rgba(&[[70, 50, 25, 255]])),
            (
                "assets/minecraft/textures/entity/bell/bell_body.png",
                rgba(&[[205, 182, 59, 255]]),
            ),
        ],
    );
    let bell = state("minecraft:bell", &[]);
    let mut resources = Resources::new(Some(&vanilla), None, None).unwrap();
    let model = resources.block(&bell, 0);
    assert_eq!(model.diagnostic, None);
    assert_eq!(model.quads.len(), 13);
    assert_eq!(model.quads[0].texture.average, [70, 50, 25, 255]);
    assert_eq!(model.quads[1].texture.average, [205, 182, 59, 255]);
    let custom = archive(&[(SHAPE, mount)], &[]);
    let mut resources = Resources::new(Some(&vanilla), Some(&custom), None).unwrap();
    assert_eq!(resources.block(&bell, 0).quads.len(), 1);
}

#[test]
fn climate_selects_grass_and_leaves_and_preserves_water_overrides() {
    let path = "data/minecraft/worldgen/biome/meadow.json";
    let grass = "assets/minecraft/textures/colormap/grass.png";
    let client = archive(
        &[(
            path,
            json!({"temperature":1.0, "downfall":0.0, "effects":{
                "foliage_color":"#132353", "water_color":"#0fa555"
            }}),
        )],
        &[(grass, rgba(&[[10, 11, 12, 255], [101, 102, 103, 255]]))],
    );
    let mut res = Resources::new(Some(&client), None, None).unwrap();
    let tints = res.tints(
        "minecraft:meadow",
        "minecraft:short_grass",
        Tints::default(),
    );
    assert_eq!(tints.plants, [101, 102, 103]);
    assert_eq!(tints.water, [15, 165, 85]);
    let leaves = res.tints("minecraft:meadow", "minecraft:oak_leaves", Tints::default());
    assert_eq!(leaves.plants, [19, 35, 83]);
    let deps = res.dependencies().unwrap();
    assert!(deps.iter().any(|(file, _)| file == path));
    assert!(deps.iter().any(|(file, _)| file == grass));
    res.start_tile();
    res.tints("minecraft:meadow", "minecraft:oak_leaves", Tints::default());
    assert_eq!(deps, res.dependencies().unwrap());
}
