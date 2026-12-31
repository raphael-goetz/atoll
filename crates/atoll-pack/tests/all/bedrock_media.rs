//! Reopen the release as a player would. Check the actual cells and recordings,
//! including references shared between fonts and nested sound events.
#![allow(clippy::unwrap_used)]

use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
};

use atoll_content::{ContentId, ContentSet, Severity};
use atoll_pack::compiler::{CompileOptions, Target, bedrock::BedrockAllocations, compile_release};
use atoll_store::BlobId;
use serde_json::{Value, json};
use zip::ZipArchive;

fn id(n: u8) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn entry(n: u8, key: &str, kind: &str, data: Value) -> Value {
    json!({"id":id(n),"schema_version":1,"key":key,"definition":{"kind":kind,"data":data}})
}

fn member(zip: &[u8], path: &str) -> Vec<u8> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut bytes = vec![];
    archive
        .by_name(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn gray() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
    encoder.set_color(png::ColorType::GrayscaleAlpha);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[90, 255, 170, 87]).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn shared_pictures_keep_distinct_global_cells_and_tooltips_use_the_right_font() {
    let bytes = gray();
    let hash = BlobId::digest(&bytes);
    let blobs = HashMap::from([(hash, bytes)]);
    let glyph = json!({"kind":"bitmap", "source":{"path":"demo:mark.png","hash":hash}, "height":6, "ascent":5});
    let content: ContentSet = serde_json::from_value(json!({
        "assets":{"demo:mark.png":hash},
        "entries":[
            entry(1, "demo:font", "font", json!({"glyphs":{"mark":glyph,"space":{"kind":"space","advance":-4}}})),
            entry(2, "demo:second", "font", json!({"glyphs":{"mark":glyph}})),
            entry(3, "atoll:token", "item", json!({
                "display_name":[{"text":"\u{e000}\u{e001}","font":id(1)},{"text":"\u{e000}","font":id(2)}],
                "material":"minecraft:paper"
            }))
        ]
    })).unwrap();
    let mut reserved = BedrockAllocations::default();
    reserved
        .glyphs
        .insert(id(1), BTreeMap::from([("mark".into(), '\u{f8fe}')]));
    let result = compile_release(
        &content,
        &blobs,
        CompileOptions::new(Target::Java26_4_1),
        &reserved,
    )
    .unwrap();
    result.verify().unwrap();
    assert!(
        result
            .warnings
            .iter()
            .any(|d| d.severity == Severity::Warning
                && d.message.contains("Bedrock")
                && d.path.starts_with("/entries/0"))
    );
    let pack = result.bedrock.unwrap();
    let first = &pack.index.pictures[&id(1)];
    assert!(!first.contains_key("space"));
    assert_eq!(first["mark"].character, '\u{f8fe}');
    assert_eq!(pack.index.pictures[&id(2)]["mark"].character, '\u{e200}');
    let titles = String::from_utf8(member(&pack.zip, "texts/en_us.lang")).unwrap();
    assert!(titles.contains("item.atoll:token.name=\u{f8fe}\u{e200}\n"));
    for (page, x, y) in [("f8", 14 * 16, 15 * 16), ("e2", 0, 0)] {
        let bytes = member(&pack.zip, &format!("font/glyph_{page}.png"));
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.color_type),
            (256, 256, png::ColorType::Rgba)
        );
        let pixel = |dx: usize, dy: usize| {
            let at = ((y + dy) * 256 + x + dx) * 4;
            &rgba[at..at + 4]
        };
        assert_eq!(pixel(0, 3), [0; 4]);
        assert_eq!(pixel(7, 4), [90, 90, 90, 255]);
        assert_eq!(pixel(8, 11), [170, 170, 170, 87]);
        assert_eq!(pixel(15, 12), [0; 4]);
        assert_eq!(pixel(16, 8), [0; 4]);
    }
}

#[test]
fn nested_recordings_share_bytes_and_keep_relative_chances_and_effects() {
    let ogg = include_bytes!("../fixtures/short.ogg");
    let hash = BlobId::digest(ogg);
    let blobs = HashMap::from([(hash, ogg.to_vec())]);
    let recording = json!({"kind":"file","asset":{"path":"demo:tune.ogg","hash":hash},
        "stream":true,"attenuation_distance":48});
    let mut content: ContentSet = serde_json::from_value(json!({
        "assets":{"demo:tune.ogg":hash},
        "entries":[
            entry(1, "atoll:theme", "sound", json!({"variants":[
                {"source":recording, "weight":2},
                {"source":{"kind":"event","sound":id(2)},"weight":1,"volume":0.5,"pitch":1.5}
            ]})),
            entry(2, "atoll:ring", "sound", json!({"variants":[
                {"source":recording,"weight":1,"volume":0.5,"pitch":0.5},
                {"source":recording,"weight":3}
            ]})),
            entry(3, "demo:jukebox", "sound_emitter", json!({
                "sound":id(1),"channel":"music","area":{"kind":"everywhere"},"place":{"kind":"map","map":"harbor"}
            }))
        ]
    })).unwrap();
    let build = |set: &ContentSet| {
        let release = compile_release(
            set,
            &blobs,
            CompileOptions::new(Target::Java26_4_1),
            &BedrockAllocations::default(),
        )
        .unwrap();
        release.verify().unwrap();
        release.bedrock.unwrap()
    };
    let pack = build(&content);
    content.entries.reverse();
    assert_eq!(pack.zip, build(&content).zip);
    content.entries.retain(|entry| entry.id != id(3));
    let without_emitter = build(&content);
    assert_eq!(
        pack.index.sound_channels,
        without_emitter.index.sound_channels
    );
    assert_eq!(pack.zip, without_emitter.zip);
    let archive = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
    assert_eq!(
        archive
            .file_names()
            .map(Result::unwrap)
            .filter(|name| name.ends_with(".ogg"))
            .count(),
        1
    );
    let catalog: Value =
        serde_json::from_slice(&member(&pack.zip, "sounds/sound_definitions.json")).unwrap();
    let events = &catalog["sound_definitions"];
    let theme = &events[pack.index.sound_channels["atoll:theme"]["music"].as_str()];
    assert_eq!(theme["category"], "music");
    assert_eq!(theme["max_distance"], 48.0);
    let variants = theme["sounds"].as_array().unwrap();
    assert_eq!(
        variants
            .iter()
            .map(|s| s["weight"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [8, 1, 3]
    );
    assert_eq!(variants[1]["volume"], 0.25);
    assert_eq!(variants[1]["pitch"], 0.75);
    for v in variants {
        assert_eq!(v["stream"], true);
        assert_eq!(v["is3D"], false);
        assert_eq!(
            member(&pack.zip, &format!("{}.ogg", v["name"].as_str().unwrap())),
            ogg.as_slice()
        );
    }
    assert_eq!(events["atoll:ring"]["sounds"][0]["is3D"], true);
    let channels = &pack.index.sound_channels["atoll:ring"];
    assert_eq!(channels.len(), 11);
    let music = &events[channels["music"].as_str()];
    let block = &events[channels["blocks"].as_str()];
    assert_eq!(music["category"], "music");
    assert_eq!(block["category"], "block");
    assert_eq!(music["sounds"][0]["is3D"], false);
    assert_eq!(block["sounds"][0]["is3D"], true);
    assert_eq!(music["sounds"][0]["name"], block["sounds"][0]["name"]);
    assert_ne!(channels["voice"], channels["neutral"]);
}

#[test]
fn languages_choose_exact_then_base_then_packaged_and_keep_binding_order() {
    let content: ContentSet = serde_json::from_value(json!({
        "entries":[
            entry(1, "atoll:coin", "item", json!({
                "display_name":[{"text":"Coin"}],"material":"minecraft:gold_nugget",
                "translations":{
                    "fr":{"display_name":[{"text":"Pièce"}], "lore":[[{"text":"Une pièce"}]]},
                    "fr-CA":{"display_name":[{"text":"Sou"}]}
                }
            })),
            entry(2, "atoll:score", "hud", json!({
                "elements":[{"parts":[{"kind":"text","packaged":"<bold><player></bold> <count:int>",
                    "translations":{"de":"<count:int> für <player>","fr":"<player> a <count:int>"}
                }]}]
            }))
        ]
    }))
    .unwrap();
    let release = compile_release(
        &content,
        &HashMap::new(),
        CompileOptions::new(Target::Java26_4_1),
        &BedrockAllocations::default(),
    )
    .unwrap();
    release.verify().unwrap();
    let pack = release.bedrock.unwrap();
    let languages: Vec<String> =
        serde_json::from_slice(&member(&pack.zip, "texts/languages.json")).unwrap();
    assert_eq!(languages, ["de_DE", "en_US", "fr_CA", "fr_FR"]);
    for (code, name, hud) in [
        ("en_us", "Coin", "%2 %1"),
        ("fr_fr", "Pièce", "%2 a %1"),
        ("fr_ca", "Sou", "%2 a %1"),
        ("de_de", "Coin", "%1 für %2"),
    ] {
        let text = String::from_utf8(member(&pack.zip, &format!("texts/{code}.lang"))).unwrap();
        assert!(
            text.contains(&format!("item.atoll:coin.name={name}\n")),
            "{text}"
        );
        assert!(
            text.contains(&format!("hud.atoll:score.0.0={hud}\n")),
            "{text}"
        );
        assert_eq!(
            text.contains("item.atoll:coin.lore.0=Une pièce"),
            code == "fr_fr"
        );
    }
}

#[test]
fn native_surfaces_keep_localized_text_and_segmented_bars_without_cursor_codes() {
    let image = gray();
    let hash = BlobId::digest(&image);
    let blobs = HashMap::from([(hash, image)]);
    let picture = json!({"kind":"bitmap","source":{"path":"demo:mark.png","hash":hash},"height":8,"ascent":8});
    let icon = json!({"font":id(1),"glyph":"mark"});
    for surface in [
        "title",
        "subtitle",
        "action_bar",
        "boss_bar",
        "sidebar",
        "notice",
    ] {
        let duration = (surface == "notice").then_some(20);
        let set: ContentSet = serde_json::from_value(json!({
            "assets":{"demo:mark.png":hash},
            "entries":[
                entry(1,"demo:font","font",json!({"glyphs":{"mark":picture}})),
                entry(3,"demo:alternate","font",json!({"glyphs":{"mark":picture}})),
                entry(2,"demo:line","hud",json!({"surface":surface,"duration_ticks":duration,
                    "elements":[{"x":30,"parts":[
                        {"kind":"text","packaged":"Air ","translations":{"de":"Luft "}},
                        {"kind":"bar","filled":icon,"empty":icon,"segments":3,"value":2,"maximum":3},
                        {"kind":"icon","glyph":{"font":id(3),"glyph":"mark"},"y":1}
                    ]}]
                }))
            ]
        }))
        .unwrap();
        let pack = compile_release(
            &set,
            &blobs,
            CompileOptions::new(Target::Java26_4_1),
            &Default::default(),
        )
        .unwrap();
        pack.verify().unwrap();
        let registry = pack.manifest.hud_registry(&pack.registry).unwrap();
        let index = &pack.bedrock.as_ref().unwrap().index;
        let line = index
            .hud(&registry)
            .unwrap()
            .line(id(2), "de-AT", &Default::default())
            .unwrap();
        assert_eq!(json!(line.surface), surface);
        assert_eq!(line.duration_ticks, duration);
        assert_eq!(
            line.text,
            format!(
                "Luft {}{}",
                index.pictures[&id(1)]["mark"]
                    .character
                    .to_string()
                    .repeat(3),
                index.pictures[&id(3)]["mark"].character
            )
        );
    }
}

#[test]
fn no_free_picture_slot_refuses_only_the_companion_and_keeps_all_reservations() {
    let image = gray();
    let hash = BlobId::digest(&image);
    let set: ContentSet = serde_json::from_value(json!({
        "assets":{"demo:icon.png":hash},
        "entries":[entry(1,"demo:another","font",json!({
            "glyphs":{"mark":{"kind":"bitmap","source":{"path":"demo:icon.png","hash":hash},"height":8,"ascent":8}}
        }))]
    })).unwrap();
    let mut previous = BedrockAllocations::default();
    previous.glyphs.insert(
        id(2),
        ('\u{e200}'..='\u{f8ff}')
            .map(|c| (c.to_string(), c))
            .collect(),
    );
    let pack = compile_release(
        &set,
        &HashMap::from([(hash, image)]),
        CompileOptions::new(Target::Java26_4_1),
        &previous,
    )
    .unwrap();
    assert!(pack.bedrock.is_none());
    assert_eq!(pack.manifest.bedrock_allocations(), Some(&previous));
    assert!(pack.warnings.iter().any(|d| d.severity == Severity::Warning
        && d.path.starts_with("/entries/0")
        && d.message.contains("5,888")
        && d.message.ends_with("no Bedrock pack.")));
    pack.verify().unwrap();
}
