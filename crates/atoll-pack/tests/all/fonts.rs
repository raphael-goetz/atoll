//! Reopen the generated providers and compare their pixels to the private registry.
#![allow(clippy::unwrap_used)]

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{Cursor, Read},
};

use atoll_content::{ContentId, ContentSet, Definition, shifted_font};
use atoll_pack::compiler::{
    CompileOptions, CompiledPack, ConflictPolicy, DiagnosticCode, LayerAssets, OptionalLayer,
    Overlay, ShaderProfile, Target, compile,
};
use atoll_store::BlobId;
use serde_json::{Value, json};
use zip::ZipArchive;

const CURRENT: Target = Target::Java26_4_1;
const FIXTURE: Target = Target::Java1_21_4;
type Blobs = HashMap<BlobId, Vec<u8>>;

fn font_id() -> ContentId {
    "cnt_00000000000000000000000001".parse().unwrap()
}

fn png(color: png::ColorType, samples: &[u8]) -> Vec<u8> {
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, 5, 2);
    encoder.set_color(color);
    if color == png::ColorType::Indexed {
        encoder.set_palette(vec![255, 255, 255, 0, 0, 0]);
        encoder.set_trns(vec![0, 1]);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(samples).unwrap();
    writer.finish().unwrap();
    bytes
}

fn fixture() -> (ContentSet, Blobs) {
    // All pixels are white, but only column two in the last row has ink.
    let mut rgba = [255; 40];
    for pixel in rgba.chunks_mut(4) {
        pixel[3] = 0;
    }
    rgba[31] = 1;
    let mut blobs = Blobs::new();
    let mut assets = BTreeMap::new();
    let mut glyphs = BTreeMap::new();
    for (name, image) in [
        ("mark", png(png::ColorType::Rgba, &rgba)),
        ("blank", png(png::ColorType::GrayscaleAlpha, &[0; 20])),
        ("black", png(png::ColorType::Rgb, &[0; 30])),
        (
            "indexed",
            png(png::ColorType::Indexed, &[0, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
        ),
    ] {
        let path = format!("demo:{name}.png");
        let hash = BlobId::digest(&image);
        assets.insert(path.clone(), hash);
        blobs.insert(hash, image);
        glyphs.insert(
            name,
            json!({"kind":"bitmap", "source":{"path":path,"hash":hash},
            "height":5, "ascent":4, "advance":99}),
        );
    }
    let icon = json!({"font":font_id(),"glyph":"mark"});
    let set = serde_json::from_value(json!({"assets":assets,"entries":[
        {"id":font_id(),"key":"demo:icons","schema_version":1,
            "definition":{"kind":"font","data":{"glyphs":glyphs}}},
        {"id":"cnt_00000000000000000000000002","key":"demo:panel","schema_version":1,
            "definition":{"kind":"hud","data":{
                "layers":[{"glyph":icon,"x":1,"y":-6},{"glyph":icon,"x":2,"y":-6}],
                "elements":[{"parts":[{"kind":"icon","glyph":icon,"y":3}]}]
            }}}
    ]}))
    .unwrap();
    (set, blobs)
}

fn member(pack: &CompiledPack, path: &str) -> Vec<u8> {
    let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
    let mut bytes = Vec::new();
    zip.by_name(path).unwrap().read_to_end(&mut bytes).unwrap();
    bytes
}

fn provider(pack: &CompiledPack, y: i16) -> Value {
    let key = shifted_font(font_id(), y);
    let path = format!(
        "assets/atoll/font/{}.json",
        key.strip_prefix("atoll:").unwrap()
    );
    let json: Value = serde_json::from_slice(&member(pack, &path)).unwrap();
    assert_eq!(json["providers"].as_array().unwrap().len(), 1);
    json["providers"][0].clone()
}

#[test]
fn only_scenes_with_a_fade_need_the_solid_title_glyph() {
    let mut set: ContentSet = serde_json::from_value(json!({"entries":[{
        "id":font_id(),"key":"demo:arrival","schema_version":1,
        "definition":{"kind":"scene","data":{
            "duration_ticks":10,"cancellation":"skippable","tracks":[
                {"kind":"text","cues":[{"tick":0,"value":[{"text":"Welcome"}]}]},
                {"kind":"fade","cues":[{"tick":2,"value":{
                    "fade_in_ticks":3,"stay_ticks":2,"fade_out_ticks":3}}]}
            ]
        }}
    }]}))
    .unwrap();
    let build =
        |set: &ContentSet| compile(set, &Blobs::new(), CompileOptions::new(CURRENT)).unwrap();
    let pack = build(&set);
    pack.verify().unwrap();
    let path = "assets/atoll/font/scene/fade.json";
    let font: Value = serde_json::from_slice(&member(&pack, path)).unwrap();
    assert_eq!(
        font["providers"][0],
        json!({
            "type":"bitmap", "file":"atoll:scene/fade.png", "chars":["\u{e000}"],
            "height":2048, "ascent":1024
        })
    );
    let texture = member(&pack, "assets/atoll/textures/scene/fade.png");
    let mut reader = png::Decoder::new(Cursor::new(texture)).read_info().unwrap();
    let mut pixel = [0; 4];
    reader.next_frame(&mut pixel).unwrap();
    assert_eq!(pixel, [0, 0, 0, 255]);
    let Definition::Scene(scene) = &mut set.entries[0].definition else {
        panic!()
    };
    scene.tracks.pop();
    assert!(!build(&set).manifest.files.contains_key(path));
}

#[test]
fn the_alpha_scan_ignores_authored_advances_and_preserves_raised_icons() {
    let (mut set, blobs) = fixture();
    for target in [CURRENT, FIXTURE] {
        let pack = compile(&set, &blobs, CompileOptions::new(target)).unwrap();
        pack.verify().unwrap();
        set.entries.reverse();
        assert_eq!(
            pack,
            compile(&set, &blobs, CompileOptions::new(target)).unwrap()
        );
        let registry = pack.manifest.hud_registry(&pack.registry).unwrap();
        let metrics = &registry.font(font_id()).unwrap().glyphs;
        for (name, advance) in [("mark", 9), ("blank", 1), ("black", 14), ("indexed", 6)] {
            assert_eq!(metrics[name].advance, advance);
            assert_eq!(pack.manifest.glyph_advances[&font_id()][name], advance);
        }
        let down = provider(&pack, 3);
        assert_eq!(
            down,
            json!({"type":"bitmap","chars":[metrics["mark"].character],
            "file":"demo:mark.png","height":5,"ascent":1})
        );
        let up = provider(&pack, -6);
        assert_eq!(up["ascent"], 10);
        assert_eq!(up["height"], 10);
        assert_eq!(up["chars"], down["chars"]);
        let file = up["file"].as_str().unwrap().strip_prefix("atoll:").unwrap();
        let pixels = member(&pack, &format!("assets/atoll/textures/{file}"));
        let mut reader = png::Decoder::new(Cursor::new(pixels)).read_info().unwrap();
        let mut rgba = [0; 80];
        let frame = reader.next_frame(&mut rgba).unwrap();
        assert_eq!((frame.width, frame.height), (5, 4));
        assert_eq!(rgba[31], 1);
        assert_eq!(rgba[40..], [0; 40]);
        let spaces: Value =
            serde_json::from_slice(&member(&pack, "assets/atoll/font/space.json")).unwrap();
        let advances = spaces["providers"][0]["advances"].as_object().unwrap();
        for n in [-512.0, -1.0, -0.5, 0.5, 1.0, 512.0] {
            assert!(advances.values().any(|v| v.as_f64() == Some(n)));
        }
        let mut missing = pack.manifest.clone();
        missing
            .files
            .retain(|name, _| !name.starts_with("assets/atoll/font/shift/"));
        assert_eq!(
            missing.hud_registry(&pack.registry).unwrap_err().code,
            DiagnosticCode::Integrity
        );
        let mut edited = pack.manifest;
        edited
            .glyph_advances
            .get_mut(&font_id())
            .unwrap()
            .insert("mark".into(), 99);
        assert_eq!(
            edited.hud_registry(&pack.registry).unwrap_err().code,
            DiagnosticCode::Integrity
        );
    }
}

#[test]
fn excessive_padding_fails_with_the_authored_source_location() {
    let (mut set, blobs) = fixture();
    let Definition::Hud(hud) = &mut set.entries[1].definition else {
        panic!()
    };
    hud.layers[0].y = -1024;
    let error = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::LimitExceeded);
    assert_eq!(
        error.diagnostics[0].path,
        "/entries/1/definition/data/layers/0/y"
    );
}

#[test]
fn overlays_cannot_displace_measured_glyphs_or_change_their_pixels() {
    let (set, blobs) = fixture();
    let build = |path: &str, data| {
        let overlay = Overlay {
            conflict: ConflictPolicy::PreferOverlay,
            files: BTreeMap::from([(path.to_owned(), data)]),
        };
        compile(
            &set,
            &blobs,
            CompileOptions {
                overlays: &[overlay],
                ..CompileOptions::new(CURRENT)
            },
        )
    };
    let spaces = |ch: char| {
        serde_json::to_vec(&json!({
            "providers":[{"type":"space","advances":{(ch.to_string()):7}}]
        }))
        .unwrap()
    };
    let font = "assets/demo/font/icons.json";
    let safe = build(font, spaces('x')).unwrap();
    assert!(build("assets/minecraft/font/include/custom.json", spaces('x')).is_ok());
    let merged: Value = serde_json::from_slice(&member(&safe, font)).unwrap();
    assert_eq!(merged["providers"].as_array().unwrap().len(), 5);
    for (path, data) in [
        (font, spaces('\u{e000}')),
        ("assets/atoll/font/space.json", spaces('\u{e000}')),
        (
            "assets/demo/textures/mark.png",
            png(png::ColorType::Rgb, &[0; 30]),
        ),
        ("assets/minecraft/font/default.json", spaces('x')),
        ("v2/assets/demo/font/icons.json", spaces('x')),
        (
            "v2/assets/demo/textures/mark.png",
            png(png::ColorType::Rgb, &[0; 30]),
        ),
    ] {
        let error = build(path, data).unwrap_err();
        assert_eq!(error.diagnostics[0].code, DiagnosticCode::OverlayConflict);
    }
    let layer = OptionalLayer {
        name: "festival".into(),
        dependencies: vec!["base".into()],
        assets: LayerAssets::Cosmetics(BTreeMap::from([(
            "demo:mark".parse().unwrap(),
            "demo:blank.png".parse().unwrap(),
        )])),
    };
    let error = compile(
        &set,
        &blobs,
        CompileOptions {
            layers: &[layer],
            ..CompileOptions::new(CURRENT)
        },
    )
    .unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::InvalidLayer);
}

#[test]
fn only_tested_targets_receive_a_separate_pinned_shader_zip() {
    let (mut set, mut blobs) = fixture();
    let bytes = b"shader fixture";
    let hash = BlobId::digest(bytes);
    blobs.insert(hash, bytes.to_vec());
    let key = "minecraft:shaders/core/demo.vsh".parse().unwrap();
    set.assets.insert(key, hash.to_string().parse().unwrap());
    let profile = ShaderProfile {
        tested_targets: BTreeSet::from([CURRENT]),
        files: BTreeMap::from([(
            "minecraft:shaders/core/demo.vsh".parse().unwrap(),
            hash.to_string().parse().unwrap(),
        )]),
    };
    let layer = OptionalLayer {
        name: "glow".into(),
        dependencies: vec!["base".into()],
        assets: LayerAssets::Shaders(profile.clone()),
    };
    for target in [CURRENT, FIXTURE] {
        let baseline = compile(&set, &blobs, CompileOptions::new(target)).unwrap();
        let pack = compile(
            &set,
            &blobs,
            CompileOptions {
                layers: std::slice::from_ref(&layer),
                ..CompileOptions::new(target)
            },
        )
        .unwrap();
        assert_eq!(baseline.zip, pack.zip);
        assert_eq!(
            baseline.manifest.glyph_advances,
            pack.manifest.glyph_advances
        );
        pack.verify().unwrap();
        if target == FIXTURE {
            assert_eq!(pack.warnings[0].code, DiagnosticCode::UnsupportedFeature);
            assert!(pack.manifest.shader_profiles.is_empty());
            assert!(pack.layer_zips.is_empty());
        } else {
            assert_eq!(pack.manifest.shader_profiles["glow"], profile);
            assert!(!pack.manifest.layers[0].delivery.required);
            assert_eq!(
                pack.manifest.layers[0].files["assets/minecraft/shaders/core/demo.vsh"].blake3,
                hash
            );
            let mut edited = pack;
            edited.manifest.shader_profiles.clear();
            assert_eq!(edited.verify().unwrap_err().code, DiagnosticCode::Integrity);
        }
    }
    for path in [
        "assets/minecraft/shaders/core/demo.vsh",
        "v2/assets/demo/post_effect/demo.json",
    ] {
        let overlay = Overlay {
            files: BTreeMap::from([(path.to_owned(), bytes.to_vec())]),
            ..Overlay::default()
        };
        let error = compile(
            &set,
            &blobs,
            CompileOptions {
                overlays: &[overlay],
                ..CompileOptions::new(CURRENT)
            },
        )
        .unwrap_err();
        assert_eq!(error.diagnostics[0].code, DiagnosticCode::InvalidOverlay);
    }
    // Testing a previous version of a shader cannot authorize changed source bytes.
    set.assets.insert(
        "minecraft:shaders/core/demo.vsh".parse().unwrap(),
        BlobId::digest(b"changed").to_string().parse().unwrap(),
    );
    let error = compile(
        &set,
        &blobs,
        CompileOptions {
            layers: &[layer],
            ..CompileOptions::new(CURRENT)
        },
    )
    .unwrap_err();
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::InvalidLayer);
}
