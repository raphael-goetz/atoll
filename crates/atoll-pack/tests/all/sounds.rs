//! Sound definitions in the generated catalogs, their refusal and their
//! measured lengths in the private registry.
#![allow(clippy::unwrap_used)]

use std::{
    cell::Cell,
    collections::HashMap,
    io::{Cursor, Read},
};

use atoll_content::{ContentId, ContentSet, Severity, SoundArea};
use atoll_pack::compiler::{
    AssetSource, CompileOptions, CompiledPack, Diagnostic, DiagnosticCode, Target, compile,
    release_sound_registry,
};
use atoll_store::{BlobError, BlobId};
use serde_json::{Value, json};
use zip::ZipArchive;

/// 100 ms of mono Vorbis at 8 kHz.
const OGG: &[u8] = include_bytes!("../fixtures/short.ogg");

fn id(n: u8) -> ContentId {
    format!("cnt_{n:026}").parse().unwrap()
}

fn entry(n: u8, key: &str, kind: &str, data: Value) -> Value {
    json!({"id":id(n),"schema_version":1,"key":key,"definition":{"kind":kind,"data":data}})
}

/// Change the identification header and seal its page again.
fn resealed(channels: u8, rate: u32) -> Vec<u8> {
    let mut sound = OGG.to_vec();
    sound[39] = channels;
    sound[40..44].copy_from_slice(&rate.to_le_bytes());
    sound[22..26].fill(0);
    let mut crc = 0u32;
    for byte in &sound[..58] {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 == 0 { 0 } else { 0x04c1_1db7 };
        }
    }
    sound[22..26].copy_from_slice(&crc.to_le_bytes());
    sound
}

/// A bell with every option, and a horn whose recording each test chooses.
fn release(horn: &[u8]) -> (ContentSet, HashMap<BlobId, Vec<u8>>) {
    let (bell_hash, horn_hash) = (BlobId::digest(OGG), BlobId::digest(horn));
    let bell = json!({"path":"harbor:sounds/bell/low.ogg","hash":bell_hash});
    let horn_asset = json!({"path":"harbor:horn.ogg","hash":horn_hash});
    let content = json!({
        "assets":{"harbor:sounds/bell/low.ogg":bell_hash,"harbor:horn.ogg":horn_hash},
        "entries":[
            entry(1,"harbor:bell/ring","sound",json!({
                "subtitle":"harbor.subtitle.bell",
                "variants":[
                    {"weight":3,"volume":0.5,"pitch":1.25,"source":{"kind":"file","asset":bell,
                        "stream":true,"preload":true,"attenuation_distance":48}},
                    {"source":{"kind":"event","sound":id(2)}}
                ]})),
            entry(2,"town:horn","sound",json!({
                "variants":[{"source":{"kind":"file","asset":horn_asset}}]})),
            entry(3,"harbor:pier","sound_emitter",json!({
                "sound":id(2),"place":{"kind":"map","map":"harbor"},"area":{"kind":"point","position":[8,64,8],"radius":24}}))
        ]
    });
    let blobs = HashMap::from([(bell_hash, OGG.to_vec()), (horn_hash, horn.to_vec())]);
    (serde_json::from_value(content).unwrap(), blobs)
}

fn build(content: &ContentSet, blobs: &HashMap<BlobId, Vec<u8>>) -> CompiledPack {
    compile(content, blobs, CompileOptions::new(Target::Java26_4_1)).unwrap()
}

fn refused(horn: &[u8]) -> Diagnostic {
    let (content, blobs) = release(horn);
    let error = compile(&content, &blobs, CompileOptions::new(Target::Java26_4_1)).unwrap_err();
    assert_eq!(error.diagnostics.len(), 1);
    error.diagnostics.into_iter().next().unwrap()
}

fn catalog(pack: &CompiledPack, namespace: &str) -> Value {
    let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
    let mut file = zip
        .by_name(&format!("assets/{namespace}/sounds.json"))
        .unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn a_vanilla_emitter_survives_publication_without_shipping_audio() {
    let event = "minecraft:ambient.soul_sand_valley.loop";
    let wind = entry(
        1,
        "harbor:wind",
        "sound_emitter",
        json!({
            "sound":{"event":event,"duration_ticks":400},
            "area":{"kind":"everywhere"}, "place":{"kind":"map","map":"harbor"}
        }),
    );
    let content = serde_json::from_value(json!({"entries":[wind]})).unwrap();
    let pack = build(&content, &HashMap::new());
    pack.verify().unwrap();
    assert!(
        pack.manifest
            .files
            .keys()
            .all(|path| !path.ends_with(".ogg") && !path.ends_with("sounds.json"))
    );
    let sounds = release_sound_registry(&pack.registry).unwrap().unwrap();
    assert!(!sounds.is_empty());
    let emitter = sounds.emitters().next().unwrap();
    assert_eq!(emitter.event.as_str(), event);
    assert_eq!((emitter.duration, emitter.interval), (400, 400));
}

#[test]
fn every_authored_option_reaches_the_catalog_of_its_namespace() {
    let (content, blobs) = release(&resealed(1, 16_000));
    let pack = build(&content, &blobs);
    pack.verify().unwrap();
    assert_eq!(
        catalog(&pack, "harbor"),
        json!({"bell/ring":{"subtitle":"harbor.subtitle.bell","sounds":[
            {"name":"harbor:bell/low","weight":3,"volume":0.5,"pitch":1.25,
                "stream":true,"preload":true,"attenuation_distance":48},
            {"type":"event","name":"town:horn","weight":1,"volume":1.0,"pitch":1.0}
        ]}})
    );
    assert_eq!(
        catalog(&pack, "town"),
        json!({"horn":{"sounds":[
            {"name":"harbor:horn","weight":1,"volume":1.0,"pitch":1.0,
                "stream":false,"preload":false}
        ]}})
    );
    for name in [
        "assets/harbor/sounds/bell/low.ogg",
        "assets/harbor/sounds/horn.ogg",
    ] {
        assert!(pack.manifest.files.contains_key(name), "{name}");
    }
}

#[test]
fn event_names_survive_unrelated_changes_and_reordering() {
    let (mut content, blobs) = release(OGG);
    let first = build(&content, &blobs);
    content.entries.push(
        serde_json::from_value(entry(
            9,
            "harbor:alarm",
            "sound",
            json!({"variants":[{"source":{"kind":"event","sound":id(1)}}]}),
        ))
        .unwrap(),
    );
    content.entries.reverse();
    let options = CompileOptions {
        previous: Some(&first.manifest.allocations),
        ..CompileOptions::new(Target::Java26_4_1)
    };
    let second = compile(&content, &blobs, options).unwrap();
    assert_eq!(
        catalog(&first, "harbor")["bell/ring"],
        catalog(&second, "harbor")["bell/ring"]
    );
    assert_eq!(catalog(&first, "town"), catalog(&second, "town"));
    let events = release_sound_registry(&second.registry).unwrap().unwrap();
    let keys: Vec<_> = events.sounds().map(|s| (s.id, s.key.to_string())).collect();
    assert_eq!(
        keys,
        [
            (id(1), "harbor:bell/ring".to_owned()),
            (id(2), "town:horn".to_owned()),
            (id(9), "harbor:alarm".to_owned())
        ]
    );
}

#[test]
fn a_bad_recording_blocks_the_release_and_names_its_entry() {
    let mut corrupt = OGG.to_vec();
    corrupt[100] ^= 1;
    let oversized = vec![0; 32 * 1024 * 1024 + 1];
    for (horn, code) in [
        (corrupt, DiagnosticCode::InvalidAsset),
        (b"RIFF....WAVE".to_vec(), DiagnosticCode::InvalidAsset),
        // More channels than the client plays.
        (resealed(6, 8_000), DiagnosticCode::InvalidAsset),
        (oversized, DiagnosticCode::LimitExceeded),
    ] {
        let finding = refused(&horn);
        assert_eq!(finding.code, code, "{finding}");
        assert_eq!(finding.severity, Severity::Error);
        assert_eq!(
            finding.path,
            "/entries/1/definition/data/variants/0/source/asset"
        );
        assert!(
            finding.message.starts_with("town:horn, harbor:horn.ogg: "),
            "{finding}"
        );
    }
}

#[test]
fn the_registry_carries_lengths_and_a_stereo_point_is_reported() {
    let (content, blobs) = release(&resealed(1, 16_000));
    let pack = build(&content, &blobs);
    assert!(pack.warnings.is_empty(), "{:?}", pack.warnings);
    let sounds = release_sound_registry(&pack.registry).unwrap().unwrap();
    // 800 samples at 8 kHz, played at 1.25 of its speed.
    let bell = sounds.sound(id(1)).unwrap();
    assert_eq!((bell.duration_ms, bell.range), (80.0, 48.0));
    let horn = sounds.sound(id(2)).unwrap();
    assert_eq!((horn.duration_ms, horn.range), (50.0, 16.0));
    let emitters: Vec<_> = sounds.emitters().collect();
    assert_eq!(emitters.len(), 1);
    assert_eq!(emitters[0].event.as_str(), "town:horn");
    assert!(matches!(emitters[0].emitter.area, SoundArea::Point { .. }));

    let (content, blobs) = release(&resealed(2, 8_000));
    let pack = build(&content, &blobs);
    assert_eq!(pack.warnings.len(), 1);
    assert_eq!(pack.warnings[0].severity, Severity::Warning);
    assert_eq!(pack.warnings[0].path, "/entries/2/definition/data/sound");
    assert!(release_sound_registry(b"{}").is_err());
}

#[test]
fn a_registry_from_before_measured_lengths_is_accepted_without_placed_sounds() {
    let (mut content, blobs) = release(OGG);
    let old = |pack: &CompiledPack| {
        let mut registry: Value = serde_json::from_slice(&pack.registry).unwrap();
        let measured = registry.as_object_mut().unwrap().remove("recordings");
        assert!(measured.is_some());
        serde_json::to_vec(&registry).unwrap()
    };
    // A placed sound needs its length, so this registry is damaged.
    let error = release_sound_registry(&old(&build(&content, &blobs))).unwrap_err();
    assert_eq!(error.path, "/registry/recordings");
    // The release that such a build could contain.
    content.entries.retain(|entry| entry.id != id(3));
    assert!(
        release_sound_registry(&old(&build(&content, &blobs)))
            .unwrap()
            .is_none()
    );
}

#[test]
fn too_many_placed_sounds_in_one_chunk_block_the_pack() {
    let (mut content, blobs) = release(OGG);
    for n in 0..32 {
        let mut copy = content.entry(id(3)).unwrap().clone();
        copy.id = id(40 + n);
        copy.key = format!("harbor:pier/{n}").parse().unwrap();
        content.entries.push(copy);
    }
    let error = compile(&content, &blobs, CompileOptions::new(Target::Java26_4_1)).unwrap_err();
    assert_eq!(error.diagnostics.len(), 1);
    assert_eq!(error.diagnostics[0].code, DiagnosticCode::LimitExceeded);
    let message = &error.diagnostics[0].message;
    assert!(
        message.starts_with("33 placed sounds reach chunk ") && message.contains("of map harbor"),
        "{message}"
    );
}

#[test]
fn variants_that_share_a_recording_read_it_once() {
    struct Counted(HashMap<BlobId, Vec<u8>>, Cell<usize>);
    impl AssetSource for Counted {
        fn read(&self, id: BlobId) -> Result<Option<Vec<u8>>, BlobError> {
            self.1.set(self.1.get() + 1);
            self.0.read(id)
        }
    }
    let hash = BlobId::digest(OGG);
    let variant = json!({"source":{"kind":"file","asset":{"path":"harbor:bell.ogg","hash":hash}}});
    let content: ContentSet = serde_json::from_value(json!({
        "assets":{"harbor:bell.ogg":hash},
        "entries":[entry(1, "harbor:bell", "sound", json!({"variants":vec![variant; 50]}))]
    }))
    .unwrap();
    let blobs = Counted(HashMap::from([(hash, OGG.to_vec())]), Cell::new(0));
    let pack = compile(&content, &blobs, CompileOptions::new(Target::Java26_4_1)).unwrap();
    assert_eq!(blobs.1.get(), 1);
    let sounds = catalog(&pack, "harbor");
    assert_eq!(sounds["bell"]["sounds"].as_array().map(Vec::len), Some(50));
}
