//! Build the animated example and the editable Ghost House model through
//! the same public path as a content release.

use std::{collections::BTreeMap, io::Cursor};

use atoll_content::ContentSet;
use atoll_pack::compiler::{CompileOptions, Target, compile_release, release_mobs};
use atoll_store::BlobId;
use serde_json::{Value, json};
use zip::ZipArchive;

use super::{fixture, id, project};

#[test]
fn bedrock_keeps_the_golems_clip_the_chair_and_the_mourners_luminous_eyes() {
    let mut source = project();
    source["animations"] = json!([{
        "name":"stride","length":1,"loop":"loop","animators":{"arm":{
            "type":"bone", "keyframes":[
                {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
                {"time":1,"channel":"rotation","data_points":[{"x":0,"y":0,"z":30}]}
            ]
        }}
    }]);
    let (mut set, mut blobs) = fixture(&source);
    set.entries.push(
        serde_json::from_value(json!({
            "id":id(3), "schema_version":1, "key":"demo:golem",
            "definition":{"kind":"mob","data":{
                "model":id(1), "animations":{"walk":"stride"},
                "stats":{"max_health":20,"movement_speed":0.1,"attack_damage":2},
                "hitboxes":[{"min":[0,0,0],"max":[1,1,1],"bone":"arm","damage":2}]
            }}
        }))
        .unwrap(),
    );

    // The game publishes the exported items. Check its original embedded
    // texture project, too, as a rig with no external texture bindings.
    let ghost = include_bytes!("../../../atoll-game-sdk/examples/ghost-house/look/ghost.bbmodel");
    let original: Value = serde_json::from_slice(ghost).unwrap();
    let hash = BlobId::digest(ghost);
    let path = "ghost_house:ghost.bbmodel";
    blobs.insert(hash, ghost.to_vec());
    set.assets
        .insert(path.parse().unwrap(), hash.to_string().parse().unwrap());
    set.entries.push(
        serde_json::from_value(json!({
            "id":id(4), "schema_version":1, "key":"ghost_house:mourner",
            "definition":{"kind":"rig","data":{"model":{"path":path,"hash":hash}}}
        }))
        .unwrap(),
    );

    let build = |set: &ContentSet| {
        compile_release(
            set,
            &blobs,
            CompileOptions::new(Target::Java26_4_1),
            &Default::default(),
        )
        .unwrap()
    };
    let pack = build(&set);
    pack.verify().unwrap();
    let java = release_mobs(&pack.registry).unwrap();
    let bedrock = pack
        .bedrock
        .unwrap_or_else(|| panic!("{:?}", pack.warnings));
    let actors = &bedrock.index.entities;
    let (key, golem) = &java.mobs[&id(3)];
    assert_eq!(&bedrock.index.entries[&id(3)].key, key);
    let walk = golem.animations.walk.as_ref().unwrap();
    assert!(actors[&id(3)].animations.contains_key(walk));
    assert_eq!(bedrock.index.entries[&id(2)].key.as_str(), "demo:chair");
    assert_ne!(actors[&id(2)].identifier, actors[&id(3)].identifier);

    let mut zip = ZipArchive::new(Cursor::new(&bedrock.zip)).unwrap();
    let mut clients = BTreeMap::new();
    let mut models = BTreeMap::new();
    for i in 0..zip.len() {
        let file = zip.by_index(i).unwrap();
        if file.name_raw().starts_with(b"entity/") {
            let mut doc: Value = serde_json::from_reader(file).unwrap();
            let desc = doc["minecraft:client_entity"]["description"].take();
            clients.insert(desc["identifier"].as_str().unwrap().to_owned(), desc);
        } else if file.name_raw().starts_with(b"models/entity/") {
            let doc: Value = serde_json::from_reader(file).unwrap();
            for model in doc["minecraft:geometry"].as_array().unwrap() {
                let count = model["bones"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|bone| bone["cubes"].as_array())
                    .map(Vec::len)
                    .sum::<usize>();
                models.insert(
                    model["description"]["identifier"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    count,
                );
            }
        }
    }
    let mourner = &clients[&actors[&id(4)].identifier];
    assert_eq!(mourner["materials"]["default"], "entity_emissive_alpha");
    assert_eq!(
        models[mourner["geometry"]["default"].as_str().unwrap()],
        original["elements"].as_array().unwrap().len()
    );
    let actor = &clients[&actors[&id(3)].identifier];
    assert!(
        actor["scripts"]["animate"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );
    assert_eq!(models[actor["geometry"]["default"].as_str().unwrap()], 2);

    set.entries.reverse();
    let reordered = build(&set);
    assert_eq!(pack.zip, reordered.zip);
    assert_eq!(pack.registry, reordered.registry);
    let again = reordered.bedrock.unwrap();
    assert_eq!(bedrock.index, again.index);
    assert_eq!(bedrock.zip, again.zip);
}
