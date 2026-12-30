//! NPC skins in the generated pack.
#![allow(clippy::unwrap_used)]

use std::{
    collections::HashMap,
    io::{Cursor, Read},
};

use atoll_content::ContentSet;
use atoll_pack::compiler::{
    CompileError, CompileOptions, CompiledPack, Target, compile, compile_release, release_npc_skins,
};
use atoll_store::BlobId;
use serde_json::json;
use zip::ZipArchive;

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    let pixels = vec![200; width as usize * height as usize * 4];
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

fn build(skin: Vec<u8>, dual: bool) -> Result<CompiledPack, CompileError> {
    let hash = BlobId::digest(&skin);
    let content: ContentSet = serde_json::from_value(json!({
        "assets": {"hub:skins/guide.png": hash},
        "entries": [{
            "id": "cnt_00000000000000000000000001", "schema_version": 1, "key": "hub:guide",
            "definition": {"kind": "npc", "data": {
                "skin": {"path": "hub:skins/guide.png", "hash": hash}, "slim": true}}
        }]
    }))
    .unwrap();
    let blobs = HashMap::from([(hash, skin)]);
    let options = CompileOptions::new(Target::Java26_4_1);
    if dual {
        compile_release(&content, &blobs, options, &Default::default())
    } else {
        compile(&content, &blobs, options)
    }
}

#[test]
fn a_skin_ships_under_the_name_the_server_sends() {
    let skin = png(64, 64);
    let pack = build(skin.clone(), false).unwrap();
    pack.verify().unwrap();
    let mut zip = ZipArchive::new(Cursor::new(&pack.zip)).unwrap();
    let name = format!("assets/atoll/textures/npc/{}.png", BlobId::digest(&skin));
    let mut bytes = Vec::new();
    zip.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, skin);
}

#[test]
fn a_skin_of_another_size_is_refused() {
    let error = build(png(64, 32), false).unwrap_err();
    assert_eq!(error.diagnostics.len(), 1);
    assert!(error.diagnostics[0].message.contains("64 by 64"));
}

#[test]
fn native_profiles_get_the_same_verified_image_only_in_a_dual_release() {
    let skin = png(64, 64);
    let java = build(skin.clone(), false).unwrap();
    let dual = build(skin.clone(), true).unwrap();
    dual.verify().unwrap();
    assert_eq!(java.zip, dual.zip);
    assert!(release_npc_skins(&java.registry).unwrap().is_empty());
    let texture = format!("atoll:npc/{}", BlobId::digest(&skin));
    let images = release_npc_skins(&dual.registry).unwrap();
    assert_eq!(images[&texture], skin);
    let mut edited: serde_json::Value = serde_json::from_slice(&dual.registry).unwrap();
    edited["npc_skins"][&texture] = json!("00");
    assert!(release_npc_skins(&serde_json::to_vec(&edited).unwrap()).is_err());
}
