//! A published mob on the Models page of a real host.
use std::rc::Rc;

use atoll_api::Limits;
use atoll_client::Client;
use atoll_store::Store;
use atoll_types::{NetworkId, Scope};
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
async fn a_published_mob_is_shown_with_its_hitboxes_and_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 5000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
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
    let requested = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":3}),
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
        "2 bones · 2 clips · 1 embedded textures",
        "<td>Bone head</td><td>0.5 × 0.5 × 0.5</td><td>-0.25, 0, -0.25</td><td>× 2</td>",
        "Clip nod",
        "Wander: walks within 8 blocks of its home",
        "1 to 2 of demo:coin, chance 50 %",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    server.abort();
}
