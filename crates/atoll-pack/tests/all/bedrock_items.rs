//! Check the files that actually reach the player against the private table.
#![allow(clippy::unwrap_used)]

use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Read},
};

use atoll_content::{ContentId, ContentSet, Definition, Severity};
use atoll_pack::compiler::{CompileOptions, CompiledPack, Target, compile_release};
use atoll_store::BlobId;
use serde_json::{Value, json};
use zip::ZipArchive;

fn id(i: usize) -> ContentId {
    format!("cnt_{i:026}").parse().unwrap()
}

fn png(pixels: &[[u8; 4]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, pixels.len() as u32);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels.as_flattened()).unwrap();
    writer.finish().unwrap();
    bytes
}

struct Fixture {
    set: ContentSet,
    blobs: HashMap<BlobId, Vec<u8>>,
}

impl Fixture {
    fn new() -> Self {
        let mut blobs = HashMap::new();
        let mut assets = BTreeMap::new();
        let mut asset = |path: &str, data: &[u8]| {
            let hash = BlobId::digest(data);
            assets.insert(path.to_owned(), hash);
            blobs.insert(hash, data.to_vec());
            json!({"path":path,"hash":hash})
        };
        let icon = asset(
            "demo:token.json",
            br##"{
            "parent":"demo:item/base","textures":{"layer0":"#base","base":"demo:item/blue"}
        }"##,
        );
        asset(
            "demo:models/item/base.json",
            br#"{
            "parent":"minecraft:item/generated","textures":{"layer1":"demo:item/green"},
            "display":{"head":{"translation":[0,-3.2,0],"scale":[1.6,1.6,1.6]},
            "firstperson_righthand":{"translation":[1,3,1],"rotation":[0,-76,18]}}
        }"#,
        );
        asset(
            "demo:textures/item/blue.png",
            &png(&[[255, 0, 0, 255], [0, 0, 255, 255]]),
        );
        asset(
            "demo:textures/item/blue.png.mcmeta",
            br#"{"animation":{"frames":[1,0]}}"#,
        );
        asset("demo:textures/item/green.png", &png(&[[0, 255, 0, 128]]));
        let base = asset(
            "demo:base.json",
            br#"{"parent":"minecraft:block/cube_all"}"#,
        );
        let half = asset(
            "demo:half.json",
            br##"{
            "elements":[{"from":[0,0,0],"to":[16,8,16],"faces":{"up":{"texture":"#all"}}}]
        }"##,
        );
        let block = asset("demo:textures/block/brick.png", &png(&[[20, 42, 255, 255]]));
        let game = asset("demo:game.json", br#"{"parent":"minecraft:item/paper"}"#);
        let set = serde_json::from_value(json!({"assets":assets,"entries":[
            {"id":id(0),"key":"atoll:token","schema_version":1,
             "definition":{"kind":"item","data":{
                "display_name":[{"text":"Token"}],"model":icon,"material":"minecraft:paper",
                "permission":"demo:use.token","components":{
                    "equippable":{"slot":"head"},"max_stack_size":1,
                    "enchantment_glint_override":true
                }
             }}},
            {"id":id(1),"key":"atoll:light","schema_version":1,
             "definition":{"kind":"block","data":{
                "model":base,"carrier":"slab","collision":"slab","hardness":2.5,
                "light":13,"textures":{"all":block},"item":id(0),
                "properties":{"facing":["east","north"]},
                "variants":[{"when":{"facing":"north"}},
                    {"when":{"facing":"east"},"rotation":{"y":90},"model":half}]
             }}},
            {"id":id(2),"key":"atoll:letter","schema_version":1,
             "definition":{"kind":"item","data":{
                 "display_name":[{"text":"Letter"}],"material":"minecraft:paper","model":game
             }}}
        ]}))
        .unwrap();
        Self { set, blobs }
    }

    fn build(&self) -> CompiledPack {
        let pack = compile_release(
            &self.set,
            &self.blobs,
            CompileOptions::new(Target::Java26_4_1),
            &Default::default(),
        )
        .unwrap();
        pack.verify().unwrap();
        pack
    }
}

fn bytes(zip: &[u8], path: &str) -> Vec<u8> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut data = Vec::new();
    archive
        .by_name(path)
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    data
}

fn read(zip: &[u8], path: &str) -> Value {
    serde_json::from_slice(&bytes(zip, path)).unwrap()
}

#[test]
fn the_held_and_worn_item_uses_the_same_composite_as_its_inventory_icon() {
    let pack = Fixture::new().build();
    let bedrock = pack.bedrock.unwrap();
    let index = bedrock.index;
    let item = &index.items[&id(0)];
    let stem = format!("i{}", index.entries[&id(0)].number);
    assert_eq!(item["minecraft:wearable"]["slot"], "slot.armor.head");
    assert_eq!(item["minecraft:glint"], true);
    assert_eq!(item["minecraft:block_placer"]["block"], "atoll:light");
    assert!(!item.to_string().contains("demo:use.token"));
    let icon = item["minecraft:icon"]["textures"]["default"]
        .as_str()
        .unwrap();
    let atlas = read(&bedrock.zip, "textures/item_texture.json");
    let icon_path = atlas["texture_data"][icon]["textures"].as_str().unwrap();
    let held = read(&bedrock.zip, &format!("attachables/{stem}.json"));
    let desc = &held["minecraft:attachable"]["description"];
    assert_eq!(desc["identifier"], "atoll:token");
    assert_eq!(desc["materials"]["lit"], "entity_emissive_alpha");
    assert!(
        desc["render_controllers"][2]["controller.render.atoll.outline"]
            .as_str()
            .unwrap()
            .contains("mark_variant) == 2")
    );
    let bright = bytes(&bedrock.zip, &format!("textures/items/{stem}_lit.png"));
    let mut decoder = png::Decoder::new(Cursor::new(bright)).read_info().unwrap();
    let mut pixel = [0; 4];
    decoder.next_frame(&mut pixel).unwrap();
    assert_eq!(pixel, [0, 128, 127, 1]);
    let edge = read(
        &bedrock.zip,
        &format!("models/entity/{stem}_outline.geo.json"),
    );
    assert_eq!(
        edge["minecraft:geometry"][0]["description"]["identifier"],
        desc["geometry"]["outline"]
    );
    let held_path = desc["textures"]["default"].as_str().unwrap();
    for path in [icon_path, held_path] {
        let data = bytes(&bedrock.zip, &format!("{path}.png"));
        let mut reader = png::Decoder::new(Cursor::new(data)).read_info().unwrap();
        let mut pixel = [0; 4];
        reader.next_frame(&mut pixel).unwrap();
        // Blue is the first *played* frame, the top row of the sheet is red.
        assert_eq!(pixel, [0, 128, 127, 255]);
    }
    let file = read(&bedrock.zip, &format!("animations/{stem}.animation.json"));
    let pose = |name: &str| {
        &file["animations"][desc["animations"][name].as_str().unwrap()]["bones"]["root"]
    };
    assert_eq!(pose("head")["scale"], json!([1.0, 1.0, 1.0]));
    assert_eq!(pose("hide")["scale"], 0);
    assert_eq!(
        pose("firstperson_righthand")["rotation"],
        json!([0.0, 76.0, 18.0])
    );
    assert_eq!(
        pose("firstperson_lefthand")["rotation"],
        json!([0.0, -76.0, -18.0])
    );
    assert_ne!(pose("firstperson_righthand"), pose("thirdperson_righthand"));
    let geo = read(&bedrock.zip, &format!("models/entity/{stem}.geo.json"));
    let binding = geo["minecraft:geometry"][0]["bones"][0]["binding"]
        .as_str()
        .unwrap();
    assert!(binding.contains("'head'") && binding.contains("item_slot_to_bone_name"));
    assert_eq!(
        index.items[&id(2)]["minecraft:icon"]["textures"]["default"],
        "paper"
    );
    assert!(pack.warnings.iter().any(|d| d.severity == Severity::Warning
        && d.message.contains("Bedrock")
        && d.path.starts_with("/entries/2")));
}

#[test]
fn variants_resolve_their_own_models_and_preserve_light_collision_and_mining_time() {
    let mut fixture = Fixture::new();
    let pack = fixture.build().bedrock.unwrap();
    let block = &pack.index.blocks[&id(1)];
    assert_eq!(block.properties["atoll:facing"], ["east", "north"]);
    assert_eq!(block.components["minecraft:light_emission"], 13);
    assert_eq!(
        block.components["minecraft:destructible_by_mining"]["seconds_to_destroy"],
        3.75
    );
    let east = &block.permutations[0];
    assert_eq!(east["condition"], "q.block_state('atoll:facing') == 'east'");
    let overrides = &east["components"];
    assert_eq!(
        overrides["minecraft:collision_box"],
        json!({"origin":[-8,0,-8],"size":[16,8,16]})
    );
    assert_eq!(
        overrides["minecraft:transformation"]["rotation"],
        json!([0, -90, 0])
    );
    assert_ne!(
        overrides["minecraft:geometry"],
        block.components["minecraft:geometry"]
    );
    let Definition::Block(block) = &mut fixture.set.entries[1].definition else {
        panic!()
    };
    block.variants.reverse();
    fixture.set.entries.reverse();
    let reordered = fixture.build().bedrock.unwrap();
    assert_eq!(pack.zip, reordered.zip);
    assert_eq!(pack.index, reordered.index);
}

#[test]
fn state_labels_cannot_insert_an_extra_condition() {
    let mut fixture = Fixture::new();
    let Definition::Block(block) = &mut fixture.set.entries[1].definition else {
        panic!()
    };
    let label = "east' || q.is_baby || '";
    block.properties.get_mut("facing").unwrap()[0] = label.into();
    block.variants[1].when.insert("facing".into(), label.into());
    let pack = fixture.build().bedrock.unwrap();
    let block = &pack.index.blocks[&id(1)];
    let token = &block.properties["atoll:facing"][0];
    assert!(!token.contains('\''));
    assert_eq!(
        block.permutations[0]["condition"],
        format!("q.block_state('atoll:facing') == '{token}'")
    );
}

#[test]
fn a_blockbench_hat_keeps_its_glowing_faces_and_draws_an_inventory_thumbnail() {
    let mut fixture = Fixture::new();
    let data = serde_json::to_vec(&json!({
        "meta":{"format_version":"5.0","model_format":"java_block"},
        "resolution":{"width":16,"height":16},
        "textures":[{"name":"brick.png","relative_path":"textures/block/brick.png"}],
        "outliner":["badge"],
        "elements":[{"uuid":"badge","from":[2,2,2],"to":[14,14,14],"light_emission":12,
            "faces":{"north":{"texture":0,"uv":[0,0,16,16]},
                     "south":{"texture":0,"uv":[0,0,16,16]}}}]
    }))
    .unwrap();
    let hash = BlobId::digest(&data);
    fixture.blobs.insert(hash, data);
    let path = "demo:hat.bbmodel";
    fixture
        .set
        .assets
        .insert(path.parse().unwrap(), hash.to_string().parse().unwrap());
    let Definition::Item(item) = &mut fixture.set.entries[0].definition else {
        panic!()
    };
    item.model = Some(serde_json::from_value(json!({"path":path,"hash":hash})).unwrap());
    let pack = fixture.build().bedrock.unwrap();
    let stem = format!("i{}", pack.index.entries[&id(0)].number);
    let file = read(&pack.zip, &format!("attachables/{stem}.json"));
    assert_eq!(
        file["minecraft:attachable"]["description"]["materials"]["default"],
        "entity_emissive_alpha"
    );
    let icon = bytes(&pack.zip, &format!("textures/items/{stem}.png"));
    let mut reader = png::Decoder::new(Cursor::new(icon)).read_info().unwrap();
    let mut pixels = [0; 32 * 32 * 4];
    let frame = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (32, 32));
    assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 0));
}

#[test]
fn too_many_values_keep_the_base_block_and_name_the_entry_in_a_warning() {
    let mut fixture = Fixture::new();
    let Definition::Block(block) = &mut fixture.set.entries[1].definition else {
        panic!()
    };
    let domain: Vec<_> = (0..17).map(|i| format!("v{i}")).collect();
    block.variants = domain
        .iter()
        .map(|value| atoll_content::BlockVariant {
            when: BTreeMap::from([("shade".into(), value.to_owned())]),
            model: None,
            rotation: None,
        })
        .collect();
    block.properties = BTreeMap::from([("shade".into(), domain)]);
    let pack = fixture.build();
    assert!(pack.warnings.iter().any(|d| d.severity == Severity::Warning
        && d.message.contains("16 values")
        && d.path.starts_with("/entries/1")));
    let bedrock = pack.bedrock.unwrap();
    let block = &bedrock.index.blocks[&id(1)];
    assert!(block.properties.is_empty() && block.permutations.is_empty());
    assert_eq!(block.components["minecraft:light_emission"], 13);
}
