//! Reopen built archives and inspect the client-visible resources and build record.
#![allow(clippy::unwrap_used)]

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Cursor, Read},
};

use atoll_content::{
    ContentId, ContentSet, Definition, DiagnosticCode as ContentCode, EquipmentSlot, Equippable,
    ItemView, Severity,
};
use atoll_pack::compiler::{
    CompileOptions, CompiledPack, ConflictPolicy, DiagnosticCode, LayerAssets, OptionalLayer,
    Overlay, PackManifest, Target, VanillaFallback, compile,
};
use atoll_pack::host::{CHUNK_SIZE, PackHost, retained_blobs};
use atoll_store::{BlobId, BlobStore, Storage, Store};
use atoll_types::ReleaseId;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use zip::{CompressionMethod, DateTime, ZipArchive};

const CURRENT: Target = Target::Java26_4_1;
const FIXTURE: Target = Target::Java1_21_4;
const OGG: &[u8] = include_bytes!("../fixtures/short.ogg");
const MODEL: &str = "assets/demo/models/item/bell.json";
type Blobs = HashMap<BlobId, Vec<u8>>;

fn png(height: u32, pixel: u8) -> Vec<u8> {
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, 2, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![pixel; 8 * height as usize])
        .unwrap();
    writer.finish().unwrap();
    bytes
}

fn id(n: u8) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn entry(n: u8, name: &str, kind: &str, data: Value) -> Value {
    json!({"id":id(n),"schema_version":1,"key":format!("demo:{name}"),"definition":{"kind":kind,"data":data}})
}

fn fixture() -> (ContentSet, Blobs) {
    let mut blobs = Blobs::new();
    let mut assets = BTreeMap::new();
    let mut add = |path: &str, data: &[u8]| {
        let hash = BlobId::digest(data);
        blobs.insert(hash, data.to_vec());
        assets.insert(path.to_string(), hash);
        json!({"path":path,"hash":hash})
    };
    let model = add("demo:bell.json", br#"{
        "textures":{"layer1":"trim:item/bell","layer0":"demo:item/bell"}, "parent":"demo:item/template"
    }"#);
    add(
        "demo:models/item/template.json",
        br#"{"parent":"minecraft:item/generated"}"#,
    );
    add("demo:textures/item/bell.png", &png(4, 1));
    add(
        "demo:textures/item/bell.png.mcmeta",
        br#"{"animation":{"frametime":2,"frames":[1,0,1]}}"#,
    );
    add("trim:item/bell", &png(2, 2));
    let cube = add(
        "demo:cube.json",
        br#"{"parent":"minecraft:block/cube_all"}"#,
    );
    let tile = add("demo:textures/block/tile.png", &png(2, 3));
    let image = add("demo:font/bell.png", &png(2, 2));
    let sound = add("demo:sounds/bell.ogg", OGG);
    let rig = add(
        "demo:guide.bbmodel",
        br#"{"meta":{"format_version":"5.0"},"resolution":{"width":16,"height":16},"elements":[],"textures":[],"outliner":[]}"#,
    );
    let content = serde_json::from_value(json!({"assets":assets,"entries":[
        entry(1,"bell","item",json!({"model":model,"display_name":[{"text":"Bell"}],"material":"minecraft:paper"})),
        entry(2,"tile","block",json!({"model":cube,"textures":{"all":tile},"carrier":"note_block","hardness":1.5})),
        entry(3,"ring","sound",json!({"subtitle":"demo.ring","variants":[{"weight":2,"volume":0.5,
            "source":{"kind":"file","asset":sound,"stream":true,"attenuation_distance":12}}]})),
        entry(4,"signal","sound",json!({"variants":[{"source":{"kind":"event","sound":id(3)}}]})),
        entry(5,"hud","font",json!({"glyphs":{
            "back":{"kind":"space","advance":-8},
            "bell":{"kind":"bitmap","source":image,"height":8,"ascent":7,"advance":8}
        }})),
        entry(6,"panel","hud",json!({"layers":[{"glyph":{"font":id(5),"glyph":"bell"},"x":1,"y":0}]})),
        entry(7,"guide","rig",json!({"model":rig})),
        entry(8,"chair","furniture",json!({"model":rig,"rotation":"free"}))
    ]})).unwrap();
    (content, blobs)
}

fn inspect(pack: &CompiledPack) -> BTreeMap<String, Value> {
    let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
    let mut snapshot = BTreeMap::new();
    assert_eq!(zip.len(), pack.manifest.files.len());
    for (i, (name, expected)) in pack.manifest.files.iter().enumerate() {
        let mut file = zip.by_index(i).unwrap();
        assert_eq!(file.name_raw(), name.as_bytes());
        assert_eq!(file.last_modified(), Some(DateTime::DEFAULT));
        assert_eq!(file.unix_mode().unwrap() & 0o777, 0o644);
        assert_eq!(file.compression(), CompressionMethod::Deflated);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(expected.size, bytes.len() as u64);
        assert_eq!(expected.blake3, BlobId::digest(&bytes));
        let value = if name.ends_with(".png") || name.ends_with(".ogg") {
            match name.as_str() {
                "assets/demo/textures/item/bell.png" => assert_eq!(bytes, png(4, 1)),
                "assets/demo/textures/block/tile.png" => assert_eq!(bytes, png(2, 3)),
                "assets/demo/sounds/bell.ogg" => assert_eq!(bytes, OGG),
                _ => assert_eq!(bytes, png(2, 2)),
            }
            Value::Null
        } else {
            let mut value: Value = serde_json::from_slice(&bytes).unwrap();
            value.sort_all_objects();
            assert_eq!(serde_json::to_vec(&value).unwrap(), bytes);
            if name.ends_with("blockstates/note_block.json") {
                let variants = value["variants"].as_object().unwrap();
                json!({"count":variants.len(), "assigned":variants["instrument=harp,note=0,powered=true"]})
            } else {
                value
            }
        };
        snapshot.insert(name.clone(), value);
    }
    snapshot
}

#[test]
fn profiles_match_their_archived_resource_snapshots_and_hashes() {
    let snapshots: Value = serde_json::from_str(include_str!("../fixtures/compiler.json")).unwrap();
    let (content, blobs) = fixture();
    for target in [CURRENT, FIXTURE] {
        let pack = compile(&content, &blobs, CompileOptions::new(target)).unwrap();
        let key = serde_json::to_value(target).unwrap();
        let mut expected = snapshots["shared"].as_object().unwrap().clone();
        expected.extend(
            snapshots[key.as_str().unwrap()]
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(json!(inspect(&pack)), Value::Object(expected));
        let manifest = &pack.manifest;
        // Empty projects have no client resources, even for furniture.
        assert_eq!(manifest.rigs.len(), 2);
        assert!(manifest.rigs.values().all(|rig| rig.nodes.is_empty()));
        assert!(manifest.allocations.part_models.is_empty());
        let archive = &snapshots["archives"][key.as_str().unwrap()];
        assert_eq!(archive["sha1"], manifest.sha1);
        assert_eq!(archive["blake3"], manifest.pack.blake3.to_string());
        assert_eq!(manifest.content_revisions.len(), content.entries.len());
        assert_eq!(manifest.sha1, hex::encode(Sha1::digest(&pack.zip)));
        assert_eq!(manifest.pack.blake3, BlobId::digest(&pack.zip));
        assert_eq!(manifest.registry.blake3, BlobId::digest(&pack.registry));
        assert_eq!(manifest.pack.size, pack.zip.len() as u64);
        assert_eq!(
            *manifest,
            serde_json::from_slice::<PackManifest>(&serde_json::to_vec(manifest).unwrap()).unwrap()
        );
        manifest.verify(&pack.zip, &pack.registry).unwrap();
    }
}

#[test]
fn a_file_that_nothing_uses_is_not_in_the_registry() {
    let (mut set, blobs) = fixture();
    let first = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap();
    let used = set.assets[&"demo:bell.json".parse().unwrap()].clone();
    let secret = "demo:models/surprise.json"
        .parse::<atoll_content::Key>()
        .unwrap();
    // The same bytes as a used file, so only the path tells them apart.
    set.assets.insert(secret.clone(), used);
    let pack = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap();
    assert_eq!(pack, first);
    let text = std::str::from_utf8(&pack.registry).unwrap();
    assert!(text.contains("demo:bell.json") && !text.contains("surprise"));
    assert!(!pack.consulted.contains(&secret));
    // A look at a path without a file counts too.
    let sidecar = "trim:item/bell.mcmeta"
        .parse::<atoll_content::Key>()
        .unwrap();
    assert!(pack.consulted.contains(&sidecar));
}

#[test]
fn pin_matches_vendored_profile_data() {
    let pin: Value = serde_json::from_str(include_str!(
        "../../../../vendor/pumpkin/assets/game_version.json"
    ))
    .unwrap();
    assert_eq!(pin["id"], "26.4.1");
    assert_eq!(pin["resource_pack_major"], CURRENT.profile().pack_format);
    assert_eq!(pin["resource_pack_minor"], CURRENT.profile().minor);
}

#[test]
fn rebuilding_shuffled_snapshots_and_switching_blob_sources_preserve_every_byte() {
    let (mut content, blobs) = fixture();
    let data = tempfile::tempdir().unwrap();
    let storage = BlobStore::open(data.path()).unwrap();
    for (hash, bytes) in &blobs {
        assert_eq!(storage.put(bytes).unwrap(), *hash);
    }
    for target in [CURRENT, FIXTURE] {
        let first = compile(&content, &blobs, CompileOptions::new(target)).unwrap();
        assert_eq!(
            first,
            compile(&content, &blobs, CompileOptions::new(target)).unwrap()
        );
        content.entries.rotate_left(3);
        content.entries.reverse();
        assert_eq!(
            first,
            compile(&content, &storage, CompileOptions::new(target)).unwrap()
        );
        let next = CompileOptions {
            previous: Some(&first.manifest.allocations),
            ..CompileOptions::new(target)
        };
        assert_eq!(compile(&content, &blobs, next).unwrap(), first);
    }
}

#[test]
fn delivery_and_registry_changes_are_independent_and_swaps_are_detected() {
    let (mut content, blobs) = fixture();
    let pack = compile(&content, &blobs, CompileOptions::new(CURRENT)).unwrap();
    let Definition::Block(block) = &mut content.entries[1].definition else {
        panic!()
    };
    block.hardness = 3.25;
    let revised = compile(&content, &blobs, CompileOptions::new(CURRENT)).unwrap();
    assert_eq!(pack.zip, revised.zip);
    assert_ne!(
        pack.manifest.content_revisions[&id(2)],
        revised.manifest.content_revisions[&id(2)]
    );
    let mut manifest = pack.manifest;
    assert_eq!(
        manifest
            .verify(&pack.zip, &revised.registry)
            .unwrap_err()
            .path,
        "/registry"
    );
    assert_eq!(
        manifest
            .verify(&pack.zip[1..], &pack.registry)
            .unwrap_err()
            .path,
        "/pack"
    );
    manifest.allocation_revision = BlobId::digest(&[]);
    assert_eq!(
        manifest.verify(&pack.zip, &pack.registry).unwrap_err().path,
        "/allocations"
    );
}

#[test]
fn unsupported_item_components_can_be_warnings_for_fixture_builds() {
    let (mut content, blobs) = fixture();
    let Definition::Item(item) = &mut content.entries[0].definition else {
        panic!()
    };
    item.components.equippable = Some(Equippable {
        slot: EquipmentSlot::Saddle,
        sound: None,
    });
    assert!(
        compile(&content, &blobs, CompileOptions::new(CURRENT))
            .unwrap()
            .warnings
            .is_empty()
    );
    let errors = compile(&content, &blobs, CompileOptions::new(FIXTURE)).unwrap_err();
    let finding = &errors.diagnostics[0];
    assert_eq!(finding.code, DiagnosticCode::UnsupportedFeature);
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(
        finding.path,
        "/entries/0/definition/data/components/equippable/slot"
    );
    let options = CompileOptions {
        unsupported: Severity::Warning,
        ..CompileOptions::new(FIXTURE)
    };
    let warnings = compile(&content, &blobs, options).unwrap().warnings;
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(warnings[0].path, finding.path);
}

#[test]
fn missing_dependencies_and_corrupt_blobs_report_the_authored_source() {
    for (path, code) in [
        (
            "demo:textures/item/bell.png",
            DiagnosticCode::MissingTexture,
        ),
        (
            "demo:models/item/template.json",
            DiagnosticCode::UnresolvedModel,
        ),
        ("demo:bell.json", DiagnosticCode::UnresolvedModel),
    ] {
        let (mut set, mut blobs) = fixture();
        let key = path.parse().unwrap();
        let hash = set.assets[&key].to_string().parse::<BlobId>().unwrap();
        blobs.remove(&hash);
        let bad = || {
            compile(&set, &blobs, CompileOptions::new(CURRENT))
                .unwrap_err()
                .diagnostics
                .remove(0)
        };
        let finding = bad();
        assert_eq!(finding.path, "/entries/0/definition/data/model");
        assert_eq!(finding.code, code);
        blobs.insert(hash, b"wrong".to_vec());
        let errors = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap_err();
        assert_eq!(errors.diagnostics[0].code, DiagnosticCode::InvalidAsset);
        set.assets.remove(&key);
        let errors = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap_err();
        assert_eq!(
            errors.diagnostics[0].code,
            if path == "demo:bell.json" {
                DiagnosticCode::Content(ContentCode::MissingAsset)
            } else {
                code
            }
        );
    }
}

#[test]
fn conflicting_base_packs_require_the_selected_resolution() {
    let (set, blobs) = fixture();
    let overlay = |policy| Overlay {
        conflict: policy,
        files: BTreeMap::from([(
            MODEL.into(),
            br#"{"parent":"minecraft:item/paper"}"#.to_vec(),
        )]),
    };
    let build = |policy| {
        compile(
            &set,
            &blobs,
            CompileOptions {
                overlays: &[overlay(policy)],
                ..CompileOptions::new(CURRENT)
            },
        )
    };
    let errors = build(ConflictPolicy::Error).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::OverlayConflict);
    assert_eq!(
        errors.diagnostics[0].path,
        "/overlays/0/files/assets~1demo~1models~1item~1bell.json"
    );
    let generated = build(ConflictPolicy::PreferGenerated).unwrap();
    let overlaid = build(ConflictPolicy::PreferOverlay).unwrap();
    assert_eq!(inspect(&generated)[MODEL]["parent"], "demo:item/template");
    assert_eq!(inspect(&overlaid)[MODEL]["parent"], "minecraft:item/paper");
    assert_ne!(generated.manifest.pack, overlaid.manifest.pack);
}

fn with_overlay(
    set: &ContentSet,
    blobs: &Blobs,
    target: Target,
    path: &str,
    value: Value,
) -> Result<CompiledPack, atoll_pack::compiler::CompileError> {
    let overlay = Overlay {
        conflict: ConflictPolicy::PreferOverlay,
        files: BTreeMap::from([(path.into(), serde_json::to_vec(&value).unwrap())]),
    };
    compile(
        set,
        blobs,
        CompileOptions {
            overlays: &[overlay],
            ..CompileOptions::new(target)
        },
    )
}

#[test]
fn a_replaced_template_texture_does_not_mix_atlases() {
    let (set, blobs) = fixture();
    let original = inspect(&compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap());
    let template = "assets/demo/models/item/template.json";
    let parent = json!({
        "parent":"minecraft:item/generated",
        "textures":{"layer0":"demo:block/tile"}
    });
    let files = inspect(&with_overlay(&set, &blobs, CURRENT, template, parent).unwrap());
    for name in ["blocks", "items"] {
        let path = format!("assets/minecraft/atlases/{name}.json");
        assert_eq!(files[&path], original[&path]);
    }
}

#[test]
fn the_atlas_change_keeps_revision_five_builds_readable() {
    let (set, blobs) = fixture();
    let pack = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap();
    let mut manifest = pack.manifest;
    let mut registry: Value = serde_json::from_slice(&pack.registry).unwrap();
    registry["compiler_revision"] = json!(5);
    let bytes = serde_json::to_vec(&registry).unwrap();
    manifest.registry.blake3 = BlobId::digest(&bytes);
    manifest.registry.size = bytes.len() as u64;
    assert!(manifest.verify(&pack.zip, &bytes).is_err());
    manifest.compiler_revision = 5;
    manifest.verify(&pack.zip, &bytes).unwrap();
}

#[test]
fn inherited_faces_resolve_against_child_bindings_and_cycles_fail() {
    let (set, blobs) = fixture();
    let template = "assets/demo/models/item/template.json";
    let face = |texture: &str| {
        json!({"elements":[{
            "from":[0,0,0], "to":[16,16,16], "faces":{"up":{"texture":texture}}
        }]})
    };
    with_overlay(&set, &blobs, CURRENT, template, face("#layer0")).unwrap();
    let errors = with_overlay(&set, &blobs, CURRENT, template, face("#absent")).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::MissingTexture);
    let looped = json!({"parent":"demo:item/bell"});
    let errors = with_overlay(&set, &blobs, CURRENT, template, looped).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::UnresolvedModel);
    let aliases = json!({"parent":"minecraft:item/generated","textures":{"a":"#b","b":"#a"}});
    let errors = with_overlay(&set, &blobs, CURRENT, MODEL, aliases).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::MissingTexture);
}

#[test]
fn winning_overlay_entry_points_must_resolve() {
    let (set, blobs) = fixture();
    for (name, value) in [
        (
            "assets/demo/items/bell.json",
            json!({"model":{
                "type":"minecraft:select","cases":[{"when":"red","model":{
                    "type":"minecraft:model","model":"demo:item/missing"
                }}]
            }}),
        ),
        (
            "assets/minecraft/blockstates/note_block.json",
            json!({"variants":{"":{"model":"demo:block/missing"}}}),
        ),
    ] {
        let errors = with_overlay(&set, &blobs, CURRENT, name, value).unwrap_err();
        assert_eq!(errors.diagnostics[0].code, DiagnosticCode::UnresolvedModel);
        assert_eq!(
            errors.diagnostics[0].path,
            format!("/overlays/0/files/{}", name.replace('/', "~1"))
        );
    }
}

#[test]
fn block_sprites_can_be_shared_but_mixed_atlases_are_target_dependent() {
    let (set, blobs) = fixture();
    let mut model =
        json!({"parent":"minecraft:item/generated","textures":{"layer0":"demo:block/tile"}});
    let shared = with_overlay(&set, &blobs, CURRENT, MODEL, model.clone()).unwrap();
    let files = inspect(&shared);
    assert!(!files.contains_key("assets/minecraft/atlases/items.json"));
    assert_eq!(
        files["assets/minecraft/atlases/blocks.json"]["sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    model["textures"]["layer1"] = json!("trim:item/bell");
    let errors = with_overlay(&set, &blobs, CURRENT, MODEL, model.clone()).unwrap_err();
    assert_eq!(
        errors.diagnostics[0].code,
        DiagnosticCode::UnsupportedFeature
    );
    with_overlay(&set, &blobs, FIXTURE, MODEL, model).unwrap();
}

#[test]
fn unavailable_media_storage_failures_and_oversized_names_are_distinct() {
    struct Offline;
    impl atoll_pack::compiler::AssetSource for Offline {
        fn read(&self, _: BlobId) -> Result<Option<Vec<u8>>, atoll_store::BlobError> {
            Err(atoll_store::BlobError::Io(std::io::Error::other(
                "private backend detail",
            )))
        }
    }
    let (set, mut blobs) = fixture();
    let errors = compile(&set, &Offline, CompileOptions::new(CURRENT)).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::Storage);
    assert!(
        !errors.diagnostics[0]
            .message
            .contains("private backend detail")
    );
    blobs.remove(&BlobId::digest(OGG));
    let errors = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::MissingAsset);
    assert_eq!(
        errors.diagnostics[0].path,
        "/entries/2/definition/data/variants/0/source/asset"
    );
    let errors = with_overlay(
        &ContentSet::default(),
        &blobs,
        CURRENT,
        &"a".repeat(65536),
        json!({}),
    )
    .unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::LimitExceeded);
}

#[test]
fn normalized_resource_collisions_do_not_overwrite_pixels() {
    let (mut set, mut blobs) = fixture();
    let bytes = png(2, 4);
    let hash = BlobId::digest(&bytes);
    blobs.insert(hash, bytes);
    let path = "demo:block/tile";
    set.assets
        .insert(path.parse().unwrap(), hash.to_string().parse().unwrap());
    // Bind a font bitmap to the same output path as the block texture.
    let Definition::Font(font) = &mut set.entries[4].definition else {
        panic!()
    };
    let Some(atoll_content::Glyph::Bitmap { source, .. }) = font.glyphs.get_mut("bell") else {
        panic!()
    };
    source.path = path.parse().unwrap();
    source.hash = hash.to_string().parse().unwrap();
    let errors = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap_err();
    assert_eq!(errors.diagnostics[0].code, DiagnosticCode::OutputConflict);
}

fn stack() -> [OptionalLayer; 2] {
    [
        OptionalLayer {
            name: "audio".into(),
            dependencies: vec!["base".into()],
            assets: LayerAssets::Audio,
        },
        OptionalLayer {
            name: "festival".into(),
            dependencies: vec!["base".into(), "audio".into()],
            assets: LayerAssets::Cosmetics(BTreeMap::from([(
                "demo:item/bell".parse().unwrap(),
                "trim:item/bell".parse().unwrap(),
            )])),
        },
    ]
}

fn vanilla(layer: &str) -> VanillaFallback {
    VanillaFallback {
        id: id(1),
        layer: layer.into(),
        material: "minecraft:bell".parse().unwrap(),
        label: "Festival bell".into(),
    }
}

#[test]
fn split_stack_preserves_base_art_and_hashes_each_download_independently() {
    let (mut content, mut blobs) = fixture();
    let layers = stack();
    let fallbacks = [vanilla("festival")];
    let build = |set: &ContentSet, blobs: &Blobs| {
        compile(
            set,
            blobs,
            CompileOptions {
                layers: &layers,
                fallbacks: &fallbacks,
                ..CompileOptions::new(CURRENT)
            },
        )
        .unwrap()
    };
    let first = build(&content, &blobs);
    first.verify().unwrap();
    let manifest = &first.manifest;
    assert_eq!(manifest.fallbacks, fallbacks);
    let items = manifest.item_registry(&first.registry).unwrap();
    assert!(items.get(id(1)).unwrap().item.fallback.is_none());
    assert_eq!(manifest.target, CURRENT.profile());
    assert_eq!(manifest.compiler_version, env!("CARGO_PKG_VERSION"));
    assert!(manifest.compiler_revision > 0);
    assert_eq!(manifest.registry.size, first.registry.len() as u64);
    assert_eq!(manifest.registry.blake3, BlobId::digest(&first.registry));
    let descriptors: Vec<_> = manifest.packs().collect();
    let registry: Value = serde_json::from_slice(&first.registry).unwrap();
    assert_eq!(registry["packs"], json!(descriptors));
    assert_eq!(registry["fallbacks"], json!(fallbacks));
    assert_eq!(descriptors.len(), 3);
    assert_eq!(descriptors[2].dependencies, ["base", "audio"]);
    for (index, (layer, bytes)) in descriptors.iter().zip(first.zips()).enumerate() {
        assert_eq!(layer.name, ["base", "audio", "festival"][index]);
        assert_eq!(layer.order as usize, index);
        assert_eq!(layer.required, index == 0);
        assert_eq!(layer.pack.blake3, BlobId::digest(bytes));
        assert_eq!(layer.pack.size, bytes.len() as u64);
        assert_eq!(layer.sha1, hex::encode(Sha1::digest(bytes)));
        let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert!(zip.by_name("pack.mcmeta").is_ok());
        assert_eq!(zip.by_name("assets/demo/sounds.json").is_ok(), index == 1);
        assert_eq!(
            zip.by_name("assets/demo/sounds/bell.ogg").is_ok(),
            index == 1
        );
        if index != 1 {
            let mut image = Vec::new();
            zip.by_name("assets/demo/textures/item/bell.png")
                .unwrap()
                .read_to_end(&mut image)
                .unwrap();
            assert_eq!(image, if index == 0 { png(4, 1) } else { png(2, 2) });
        }
    }

    // Retune the original mono fixture and reseal its Ogg identification page.
    let mut sound = OGG.to_vec();
    sound[40..44].copy_from_slice(&16_000u32.to_le_bytes());
    sound[22..26].fill(0);
    let mut crc = 0u32;
    for byte in &sound[..58] {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c1_1db7 };
        }
    }
    sound[22..26].copy_from_slice(&crc.to_le_bytes());
    let digest = BlobId::digest(&sound);
    blobs.insert(digest, sound);
    let Definition::Sound(sound) = &mut content.entries[2].definition else {
        panic!()
    };
    let atoll_content::SoundSource::File { asset, .. } = &mut sound.variants[0].source else {
        panic!()
    };
    asset.hash = digest.to_string().parse().unwrap();
    content
        .assets
        .insert(asset.path.clone(), asset.hash.clone());
    let second = build(&content, &blobs);
    second.verify().unwrap();
    assert_ne!(manifest.source_revision, second.manifest.source_revision);
    assert_ne!(manifest.registry, second.manifest.registry);
    assert_eq!(manifest.pack, second.manifest.pack);
    assert_ne!(manifest.layers[0], second.manifest.layers[0]);
    assert_eq!(manifest.layers[1], second.manifest.layers[1]);

    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let host = PackHost::new(store.clone());
    let mut downloads = HashSet::new();
    let mut roots = HashSet::new();
    for build in [&first, &second] {
        let release = ReleaseId::generate();
        let pin = host.stage("local", release, build).unwrap();
        roots.extend([pin, build.manifest.registry.blake3]);
        let published = host.publish("local", release, CURRENT).unwrap();
        assert_eq!(published.manifest, pin);
        assert!(published.packs.iter().cloned().eq(build.manifest.packs()));
        for (layer, zip) in published.packs.iter().zip(build.zips()) {
            // These small ZIPs each occupy a single complete blob.
            assert!(zip.len() <= CHUNK_SIZE);
            let reader = host.open(layer.pack.blake3).unwrap().unwrap();
            assert_eq!(reader.len(), zip.len() as u64);
            assert_eq!(reader.read_chunk(0, CHUNK_SIZE).unwrap(), zip);
            downloads.insert(layer.pack.blake3);
        }
    }
    assert_eq!(downloads.len(), 4);
    roots.extend(downloads);
    assert_eq!(store.read(retained_blobs).unwrap(), roots);
}

#[test]
fn incomplete_swapped_or_tampered_stacks_cannot_be_verified() {
    let (set, blobs) = fixture();
    let pack = compile(
        &set,
        &blobs,
        CompileOptions {
            layers: &stack(),
            fallbacks: &[vanilla("festival")],
            ..CompileOptions::new(CURRENT)
        },
    )
    .unwrap();
    let manifest = &pack.manifest;
    let mut zips: Vec<_> = pack.zips().collect();
    assert!(manifest.verify(&pack.zip, &pack.registry).is_err());
    zips.swap(1, 2);
    assert!(manifest.verify_all(&zips, &pack.registry).is_err());
    zips.swap(1, 2);
    for change in 0..7 {
        let mut edited = manifest.clone();
        let audio = &mut edited.layers[0].delivery;
        match change {
            0 => audio.dependencies.clear(),
            1 => audio.sha1.clear(),
            2 => audio.order = 2,
            3 => audio.pack.size += 1,
            4 => edited.compiler_revision += 1,
            5 => edited.fallbacks[0].label.clear(),
            _ => edited.layers[1].files.clear(),
        }
        assert_eq!(
            edited.verify_all(&zips, &pack.registry).unwrap_err().code,
            DiagnosticCode::Integrity
        );
    }
}

#[test]
fn legacy_allocations_can_seed_a_rebuild_but_do_not_authenticate_new_downloads() {
    let (set, blobs) = fixture();
    let pack = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap();
    let mut legacy = json!(pack.manifest);
    for field in ["compiler_revision", "required", "layers", "fallbacks"] {
        legacy.as_object_mut().unwrap().remove(field);
    }
    let prior: PackManifest = serde_json::from_value(legacy).unwrap();
    assert!(prior.required);
    assert!(prior.verify(&pack.zip, &pack.registry).is_err());
    let rebuilt = compile(
        &set,
        &blobs,
        CompileOptions {
            previous: Some(&prior.allocations),
            ..CompileOptions::new(CURRENT)
        },
    )
    .unwrap();
    assert_eq!(rebuilt, pack);
}

#[test]
fn configured_base_fallback_is_validated_without_rewriting_the_source() {
    let (set, blobs) = fixture();
    let build = |fallbacks: &[VanillaFallback]| {
        compile(
            &set,
            &blobs,
            CompileOptions {
                required: false,
                fallbacks,
                ..CompileOptions::new(CURRENT)
            },
        )
    };
    let pack = build(&[vanilla("base")]).unwrap();
    let manifest = &pack.manifest;
    assert_eq!(
        manifest.source_revision,
        build(&[]).unwrap().manifest.source_revision
    );
    let items = manifest.item_registry(&pack.registry).unwrap();
    let stack = items.stack(id(1), 2, "en").unwrap();
    assert!(
        matches!(items.view(&stack, false), ItemView::Vanilla(view, 2)
        if view.material.as_str() == "minecraft:bell" && view.label == "Festival bell")
    );

    for field in ["material", "label"] {
        let mut fallback = vanilla("base");
        if field == "material" {
            fallback.material = "minecraft:unknown_material".parse().unwrap();
        } else {
            fallback.label = "§aBell".into();
        }
        let error = build(std::slice::from_ref(&fallback)).unwrap_err();
        let path = format!("/fallbacks/0/{field}");
        assert_eq!(error.diagnostics[0].path, path);

        // Even a matching manifest and registry must pass the pinned item checks.
        let mut edited = manifest.clone();
        edited.fallbacks[0] = fallback;
        let mut registry: Value = serde_json::from_slice(&pack.registry).unwrap();
        registry["fallbacks"] = json!(edited.fallbacks);
        let bytes = serde_json::to_vec(&registry).unwrap();
        edited.registry.blake3 = BlobId::digest(&bytes);
        edited.registry.size = bytes.len() as u64;
        assert_eq!(edited.item_registry(&bytes).unwrap_err().path, path);
    }
}

#[test]
fn layer_names_order_and_vanilla_presentations_are_checked_before_release() {
    let (set, blobs) = fixture();
    let build = |layers: &[OptionalLayer], fallbacks: &[VanillaFallback], required| {
        compile(
            &set,
            &blobs,
            CompileOptions {
                layers,
                fallbacks,
                required,
                ..CompileOptions::new(CURRENT)
            },
        )
    };
    let optional = build(&[], &[vanilla("base")], false).unwrap();
    optional.verify().unwrap();
    assert!(!optional.manifest.packs().next().unwrap().required);
    let required = build(&[], &[], true).unwrap();
    assert_eq!(optional.zip, required.zip);
    assert_ne!(optional.registry, required.registry);

    for change in 0..7 {
        let mut layers = stack();
        match change {
            0 => layers.swap(0, 1),
            1 => layers[0].dependencies = vec!["audio".into()],
            2 => layers[1].name = "audio".into(),
            3 => layers[0].name = "base".into(),
            4 => layers[0].name = "../unsafe".into(),
            5 => layers[1].dependencies = vec!["base".into(), "base".into()],
            _ => layers[1].dependencies.clear(),
        }
        assert_eq!(
            build(&layers, &[], true).unwrap_err().diagnostics[0].code,
            DiagnosticCode::InvalidLayer
        );
    }
    for change in 0..7 {
        let mut fallback = vanilla("festival");
        match change {
            0 => fallback.label = "  ".into(),
            1 => fallback.material = "custom:bell".parse().unwrap(),
            2 => fallback.id = id(99),
            3 => fallback.layer = "base".into(),
            4 => fallback.layer = "unknown".into(),
            5 => fallback.material = "minecraft:air".parse().unwrap(),
            _ => fallback.label = "a".repeat(257),
        }
        assert_eq!(
            build(&stack(), &[fallback], true).unwrap_err().diagnostics[0].code,
            DiagnosticCode::InvalidLayer
        );
    }
}
