//! A published mob on the Models page of a real host.
use std::rc::Rc;

use atoll_api::Limits;
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_store::Store;
use atoll_types::{NetworkId, OperationId, Scope};
use dioxus::prelude::*;
use dioxus_history::{History, MemoryHistory};
use serde_json::{Value, json};

use crate::{
    kraken::View,
    library::{Source, send},
    route_tests::{change, interact, serve_raw, settle},
};

fn page(client: &Client, network: NetworkId) -> VirtualDom {
    let path = View::Models.route(Some(network), "dev").to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    dom
}

async fn choose(dom: &mut VirtualDom, mob: &str) -> String {
    settle(dom, "the mob entry in the list", |html| {
        html.contains("demo:lantern_mob")
    })
    .await;
    interact(dom, "ce-mob", Some(mob));
    settle(dom, "the mob on its rig", |html| {
        html.contains("Pink: 2 hitboxes")
    })
    .await
}

#[tokio::test]
async fn a_published_mob_is_shown_with_its_hitboxes_and_behavior_and_can_be_spawned() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 5000,
        ..Limits::default()
    };
    let (base, server, address, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"mob-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;

    let bytes = crate::content::sample::project().unwrap();
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let receipt = send(&staff, "asset", "lantern.bbmodel", size, &source, |_| {})
        .await
        .unwrap();
    let asset = change(
        &staff,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:models/lantern.bbmodel","used_as":"blockbench"}),
    )
    .await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Lantern mob"}),
    )
    .await["draft_id"]
        .clone();
    let add = async |expected: u64, key: &str, schema: &str, payload: Value| {
        change(
            &staff,
            "kraken.draft.add",
            json!({"draft_id":draft,"expected":expected,"key":key,"schema":schema,"version":1,"payload":payload}),
        )
        .await["entry_id"]
            .clone()
    };
    let rig = json!({"model":{"path":asset["path"],"hash":asset["hash"]}});
    let rig = add(0, "demo:lantern_rig", "atoll.rig", rig).await;
    let coin = json!({"display_name":[{"text":"Coin"}],"material":"minecraft:paper"});
    let coin = add(1, "demo:coin", "atoll.item", coin).await;
    let mob = add(
        2,
        "demo:lantern_mob",
        "atoll.mob",
        json!({
            "model": rig,
            "stats": {"max_health": 20, "movement_speed": 0.2, "attack_damage": 3},
            "hitboxes": [
                {"min": [-0.4, 0, -0.4], "max": [0.4, 0.5, 0.4]},
                {"min": [-0.25, 0, -0.25], "max": [0.25, 0.5, 0.25], "bone": "head", "damage": 2}
            ],
            "goals": [
                {"kind": "melee", "reach": 1, "cooldown_ticks": 20, "range": 16},
                {"kind": "wander", "radius": 8}
            ],
            "animations": {"idle": "nod"},
            "drops": [{"item": coin, "min": 1, "max": 2, "chance": 0.5}]
        }),
    )
    .await;
    let mob = mob.as_str().unwrap().to_owned();
    // Like the wolf of the guide: the texture is a file of its own.
    let mut linked: Value =
        serde_json::from_slice(&crate::content::sample::project().unwrap()).unwrap();
    linked["textures"] = json!([{"id":"skin","name":"fur.png","relative_path":"textures/fur.png"}]);
    let mut fur = Vec::new();
    let mut encoder = png::Encoder::new(&mut fur, 2, 3);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[90; 24]).unwrap();
    writer.finish().unwrap();
    let mut files = Vec::new();
    for (path, used_as, bytes) in [
        ("demo:textures/fur.png", "texture", fur),
        (
            "demo:models/wolf.bbmodel",
            "blockbench",
            serde_json::to_vec(&linked).unwrap(),
        ),
    ] {
        let size = bytes.len() as u64;
        let source = Source::Bytes(Rc::new(bytes));
        let name = path.rsplit('/').next().unwrap();
        let receipt = send(&staff, "asset", name, size, &source, |_| {})
            .await
            .unwrap();
        let input = json!({"upload":receipt["upload"],"path":path,"used_as":used_as});
        let asset = change(&staff, "asset.register", input).await;
        files.push(json!({"path":asset["path"],"hash":asset["hash"]}));
    }
    let rig = add(3, "demo:wolf_rig", "atoll.rig", json!({"model":files[1]})).await;
    let wolf = add(
        4,
        "demo:wolf",
        "atoll.mob",
        json!({"model": rig,
            "stats": {"max_health": 20, "movement_speed": 0.2, "attack_damage": 3},
            "hitboxes": [{"min": [-0.4, 0, -0.4], "max": [0.4, 0.5, 0.4]}]}),
    )
    .await;
    let requested = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":5}),
    )
    .await;
    let candidate = requested["candidate"].clone();
    change(
        &staff,
        "kraken.release.publish",
        json!({"draft_id":draft,"candidate":candidate}),
    )
    .await;

    let mut dom = page(&base, n);
    let html = choose(&mut dom, &mob).await;
    for part in [
        "2 bones · 2 clips · 1 texture",
        "<td>Bone head</td><td>0.5 × 0.5 × 0.5</td><td>-0.25, 0, -0.25</td><td>× 2</td>",
        "Clip nod",
        "Wander: walks within 8 blocks of its home",
        "1 to 2 of demo:coin, chance 50 %",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }

    interact(&mut dom, "ce-mob", wolf.as_str());
    let html = settle(&mut dom, "the mob with a texture of the library", |html| {
        html.contains("Pink: 1 hitbox")
    })
    .await;
    for part in ["Texture fur.png", "<td>2 × 3 pixels</td>"] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    assert!(!html.contains("Embed this texture"));
    interact(&mut dom, "ce-mob", Some(&mob));
    let html = settle(&mut dom, "the first mob again", |html| {
        html.contains("Pink: 2 hitboxes")
    })
    .await;

    // Both tables have the width of the page, outside the grid with the
    // picture, and the class that lifts the height limit of a table.
    let workbench = html.find(r#"class="ce-workbench""#).unwrap();
    let tables = html.find(r#"class="ce-mob-tables""#).unwrap();
    let after = html.find("Preview in game").unwrap();
    let depth =
        |part: &str| part.matches("<div").count() as i64 - part.matches("</div").count() as i64;
    let start = |at: usize| html[..at].rfind("<div").unwrap();
    assert_eq!(depth(&html[start(workbench)..start(tables)]), 0);
    let mut from = tables;
    for part in [
        "Hitboxes, in blocks",
        "Damage",
        "The offset is from the pivot",
        "<caption>Behavior",
    ] {
        from += html[from..].find(part).unwrap_or_else(|| panic!("{part}"));
        assert!(from < after, "{part}");
    }
    assert!(
        include_str!("../../../style.rs")
            .contains(".ce-mob-tables > .ui-data-scroll { max-block-size:none }")
    );

    // A refusal is shown in the server's own words.
    let ids = [
        atoll_types::GroupId::generate().to_string(),
        atoll_types::InstanceId::generate().to_string(),
        atoll_types::ReleaseId::generate().to_string(),
    ];
    let fields = ["ce-group", "ce-instance", "ce-release"];
    for (field, id) in fields.iter().zip(&ids) {
        interact(&mut dom, field, Some(id));
    }
    let input = json!({"network_id":n,"group_id":ids[0],"instance_id":ids[1],"generation":1,
        "release":ids[2],"mob":mob,"position":[0.5, 64.0, 0.5]});
    let refusal = base.plan("mob.spawn", &input).await.unwrap_err().message;
    assert!(!html.contains(&refusal));
    interact(&mut dom, "ce-mob-spawn", None);
    settle(&mut dom, "the server's refusal", |html| {
        html.contains(&refusal)
    })
    .await;
    assert!(html.contains("ce-mob-clear"));

    // Without the permission for the console, the mob is there to look at.
    let password = OperationId::generate().to_string();
    let account = change(
        &base,
        "account.create",
        json!({"handle":"dev","display_name":"Dev","password":password}),
    )
    .await;
    change(
        &base,
        "role.assign",
        json!({"account_id":account,"scope":{"network":n},"role":"developer"}),
    )
    .await;
    let token = Authenticator::new(store.clone())
        .login("dev", &password, "fixture")
        .unwrap()
        .token;
    let developer = Client::new(&address).unwrap().cookie(token);
    let html = choose(&mut page(&developer, n), &mob).await;
    for button in ["ce-mob-spawn", "ce-mob-clear"] {
        assert!(!html.contains(button), "{button}");
    }
    server.abort();
}

/// The person names the bone and the clip, because Tern does not guess them.
#[tokio::test]
async fn a_mob_that_tern_drafted_opens_here_once_it_is_published() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (base, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"tern-mob","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;
    let publish = async |draft: &Value| {
        let current = staff
            .read::<Value>("kraken.draft.get", &json!({"draft_id":draft}))
            .await
            .unwrap()
            .output;
        let input = json!({"draft_id":draft,"expected":current["edit_version"]});
        let requested = change(&staff, "kraken.review.request", input).await;
        let input = json!({"draft_id":draft,"candidate":requested["candidate"]});
        change(&staff, "kraken.release.publish", input).await;
    };

    let bytes = crate::content::sample::project().unwrap();
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let receipt = send(&staff, "asset", "lantern.bbmodel", size, &source, |_| {})
        .await
        .unwrap();
    let input = json!({"upload":receipt["upload"],"path":"demo:models/lantern.bbmodel","used_as":"blockbench"});
    let asset = change(&staff, "asset.register", input).await;
    let input = json!({"environment":"dev","name":"Rig"});
    let draft = change(&staff, "kraken.draft.create", input).await["draft_id"].clone();
    let model = json!({"model":{"path":asset["path"],"hash":asset["hash"]}});
    let input = json!({"draft_id":draft,"expected":0,"key":"demo:lantern_rig","schema":"atoll.rig","version":1,"payload":model});
    change(&staff, "kraken.draft.add", input).await;
    publish(&draft).await;

    let answer = json!({"key":"demo:lantern_mob","name":"Lantern mob","assumptions":[],"questions":[],
        "payload":{
            "stats":{"max_health":20.0,"movement_speed":0.2,"attack_damage":3.0},
            "hitboxes":[
                {"min":[-0.4,0.0,-0.4],"max":[0.4,0.5,0.4]},
                {"min":[-0.25,0.0,-0.25],"max":[0.25,0.5,0.25],"bone":"head","damage":2.0}],
            "goals":[{"kind":"wander","radius":8.0}],
            "animations":{"idle":"nod"}}});
    let fake = FakeProvider::start([Reply::Answer(answer.to_string())])
        .await
        .unwrap();
    let input =
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}});
    change(&staff, "assistant.configure", input).await;
    let input = json!({"mode":"draft","kind":"mob","environment":"dev",
        "prompt":"A lantern mob. The bone head takes double damage and it plays nod while idle."});
    let turn = staff
        .read::<Value>("assistant.turn", &input)
        .await
        .unwrap()
        .output;
    let input = turn["planned"]["input"].clone();
    let opened = change(&staff, "kraken.draft.create", input).await;
    let input = json!({"draft":turn["draft"],"draft_id":opened["draft_id"],"expected":opened["edit_version"]});
    let staged = staff
        .read::<Value>("assistant.stage", &input)
        .await
        .unwrap()
        .output;
    let added = change(&staff, "kraken.draft.add", staged["input"].clone()).await;
    publish(&opened["draft_id"]).await;

    let html = choose(&mut page(&base, n), added["entry_id"].as_str().unwrap()).await;
    for part in [
        "<td>Bone head</td><td>0.5 × 0.5 × 0.5</td><td>-0.25, 0, -0.25</td><td>× 2</td>",
        "Clip nod",
        "Wander: walks within 8 blocks of its home",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    server.abort();
}
