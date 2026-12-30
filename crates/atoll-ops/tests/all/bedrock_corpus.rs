//! Use the same bundles, publication operations and release IDs as a network.

use std::collections::BTreeSet;

use atoll_content::Kind;
use atoll_kraken::{
    Kraken,
    builtin::{KIT, Kit},
};
use atoll_ops::games::Template;
use atoll_pack::{
    compiler::{Target, release_mobs, release_sound_registry},
    host::PackHost,
};
use atoll_store::Storage;
use serde_json::{Value, json};

use super::opened_lobby;

#[tokio::test]
async fn ghost_house_and_its_lobby_share_items_sounds_and_the_caught_picture() {
    let (f, _) = opened_lobby().await;
    let host = PackHost::new(f.store.clone());
    let scope = &f.ctx.principal.scope;
    let target = Target::Java26_4_1;
    let game = f.read("game.get", json!({"key":"manor"})).await;
    let first = serde_json::from_value(game["release_id"].clone()).unwrap();
    let house = host.bedrock_index(scope, first).unwrap();
    let items = host.item_registry(scope, first, target).unwrap();
    let look: Vec<Value> = serde_json::from_slice(include_bytes!(
        "../../../atoll-game-sdk/examples/ghost-house/look/entries.json"
    ))
    .unwrap();
    let bundled = |schema: &str| {
        look.iter()
            .filter(|row| row["schema"] == schema)
            .map(|row| row["key"].as_str().unwrap())
            .collect::<BTreeSet<_>>()
    };
    let mut models = bundled("atoll.item");
    // The pinned kit revisions, not a second list of starting equipment,
    // decide which vanilla items the scaffold must have registered.
    let cms = Kraken::new(
        f.store.clone(),
        serde_json::from_value(f.network()).unwrap(),
    );
    let release = cms.release(first).unwrap();
    let mut kit = BTreeSet::new();
    for pin in release
        .content
        .values()
        .filter(|pin| pin.schema == KIT && pin.key.as_str().starts_with("games:manor/kit/"))
    {
        let row = cms.get(pin.id, Some(pin.revision)).unwrap().unwrap();
        let definition: Kit = serde_json::from_value(row.payload).unwrap();
        kit.extend(definition.entries.into_iter().map(|stack| stack.item));
    }
    assert!(!kit.is_empty());
    let mut materials = BTreeSet::new();
    for id in &kit {
        let entry = items.get(*id).unwrap();
        assert!(house.items.contains_key(id), "{}", entry.key);
        materials.insert(entry.item.material.as_str());
    }
    let mut weapons = Vec::new();
    assert_eq!(items.iter().count(), house.items.len());
    for item in items.iter() {
        assert_eq!(house.entries[&item.id].key, item.key);
        let icon = &house.items[&item.id]["minecraft:icon"]["textures"]["default"];
        let equipped = kit.remove(&item.id);
        if item.key.as_str().starts_with("games:manor/item/") {
            assert!(equipped, "{}", item.key);
            assert_eq!(icon, item.item.material.path(), "{}", item.key);
        } else {
            assert!(models.remove(item.key.as_str()), "{}", item.key);
            if item.patch.equippable.is_none() && materials.contains(item.item.material.as_str()) {
                weapons.push(item.id);
            }
            assert!(
                icon.as_str().is_some_and(|key| key.starts_with("atoll_")),
                "{}",
                item.key
            );
        }
    }
    assert!(models.is_empty(), "Missing models: {models:?}");
    assert!(kit.is_empty(), "Missing kit items: {kit:?}");
    let huds = host.hud_registry(scope, first, target).unwrap();
    let title = huds
        .huds()
        .find(|hud| hud.key.as_str() == "ghost_house:caught")
        .unwrap();
    let face = &title.hud.layers[0].glyph;
    assert_eq!(house.entries[&face.font].key.as_str(), "ghost_house:face");
    assert_eq!(face.glyph, "caught");
    let character = house.character(face).unwrap();

    // The title image is much larger than one character cell. Its warning
    // must reach the editor with the right entry, and allow publication.
    let draft = f
        .change(
            "lobby.scaffold",
            json!({"template":"ghost-house","key":"manor"}),
        )
        .await;
    let draft = &draft["draft_id"];
    let check = f
        .read("pack.check", json!({"source":{"draft":draft}}))
        .await;
    assert!(check["summary"].is_object(), "{check}");
    assert!(
        check["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["entry"] == json!(face.font)
                    && issue["message"]
                        .as_str()
                        .is_some_and(|text| text.contains("Bedrock"))
            }),
        "{check}"
    );
    let published = f
        .change("kraken.release.publish", f.submit(draft).await)
        .await;
    let second = serde_json::from_value(published["release_id"].clone()).unwrap();
    let selection = json!({"release":second});
    f.change("pack.build", selection.clone()).await;
    f.change("pack.publish", selection).await;
    let pinned = f
        .read("pack.check", json!({"source":{"release":second}}))
        .await;
    assert!(
        pinned["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["entry"] == json!(face.font)
                    && issue["message"]
                        .as_str()
                        .is_some_and(|text| text.contains("Bedrock"))
            }),
        "{pinned}"
    );
    let lobby = host.bedrock_index(scope, second).unwrap();
    assert_eq!(lobby.character(face), Some(character));
    assert_eq!(lobby.items, house.items);
    for (id, resource) in &house.entries {
        assert_eq!(&lobby.entries[id], resource);
    }

    // The lobby adds two scenes and five sound sources. Their references
    // must reach the same resources as the server's frozen definitions.
    let release = host.get(scope, second, target).unwrap();
    let registry = f.store.blobs().get(release.registry).unwrap();
    let sounds = release_sound_registry(&registry).unwrap().unwrap();
    let mut recordings = bundled("atoll.sound");
    assert_eq!(sounds.emitters().count(), 5);
    for event in sounds.sounds() {
        assert!(recordings.remove(event.key.as_str()), "{}", event.key);
        assert_eq!(house.entries[&event.id].key, event.key);
        assert_eq!(lobby.entries[&event.id].key, event.key);
        assert_eq!(lobby.entries[&event.id].kind, Kind::Sound);
    }
    assert!(recordings.is_empty(), "Missing sounds: {recordings:?}");
    let actors = release_mobs(&registry).unwrap();
    assert_eq!(actors.scenes.len(), 2);
    for (id, (key, scene)) in actors.scenes {
        assert_eq!(lobby.entries[&id].key, key);
        for reference in scene.analyze().0.references {
            assert_eq!(lobby.entries[&reference.target].kind, reference.expected);
        }
    }

    // Team templates equip the head and the bundled versions of the
    // starting weapons, identified by their vanilla stand-ins.
    let item = |name| {
        items
            .iter()
            .find(|item| item.key.as_str() == name)
            .unwrap()
            .id
    };
    let head = item("ghost_house:ghost");
    assert!(!weapons.is_empty());
    assert_eq!(
        lobby.items[&head]["minecraft:wearable"]["slot"],
        "slot.armor.head"
    );
    for template in Template::ALL.into_iter().filter(|t| t.has_teams()) {
        let key = template.name();
        let mut kit: Vec<_> = weapons
            .iter()
            .enumerate()
            .map(|(slot, weapon)| json!({"item":weapon, "slot":slot}))
            .collect();
        kit.push(json!({"item":head, "slot":39}));
        f.change(
            "game.scaffold",
            json!({
                "template":key, "key":key, "name":key, "values":{"kits":{"red":kit}}
            }),
        )
        .await;
        assert_eq!(f.test(key).await["passed"], true, "{key}");
    }
}
