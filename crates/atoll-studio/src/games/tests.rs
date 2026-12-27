use std::rc::Rc;

use atoll_api::Limits;
use atoll_store::Store;
use atoll_types::NetworkId;
use dioxus::prelude::*;
use dioxus_history::{History, MemoryHistory};
use serde_json::json;

use crate::{
    App, Route,
    route_tests::{change, interact, open, serve_raw, settle},
};

#[tokio::test]
async fn the_form_shows_the_template_and_leads_to_a_field_that_needs_repair() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server, _, _) = serve_raw(&store, Limits::default()).await;
    open(
        &client,
        "/games",
        &["Select a network to make a game for it."],
    )
    .await;
    let network = change(
        &client,
        "network.create",
        json!({"name": "pier", "budget": {"cpu_millis": 1000, "memory_mib": 1024}}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let path = Route::games(Some(network), None).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the form of the first template", |html| {
        html.contains("Kit of red")
    })
    .await;
    for section in ["Teams", "Phases", "Objective", "Rewards", "Map markers"] {
        assert!(html.contains(section), "{section}");
    }
    assert!(html.contains("Add an item to the kit of red"));
    assert!(html.contains("Remove the last item of the kit of blue"));
    assert!(html.contains("Always bright") && html.contains("As on the map"));
    assert!(html.contains("Matches without stored terrain are always bright."));
    interact(&mut dom, "game-light-kind", Some("map"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("value=\"map\" selected"), "{html}");

    interact(&mut dom, "game-key", Some("hill"));
    interact(&mut dom, "game-values-numbers-target", Some("many"));
    interact(&mut dom, "game-save", None);
    let html = settle(&mut dom, "the problem", |html| {
        html.contains("Fields to repair")
    })
    .await;
    assert!(html.contains("Enter a number") && html.contains("/values/numbers/target"));

    // Another template brings its own form and keeps the key.
    interact(&mut dom, "game-kind", Some("parkour"));
    let html = settle(&mut dom, "the course", |html| {
        html.contains("game-add-checkpoints")
    })
    .await;
    assert!(html.contains("value=\"hill\"") && !html.contains("Kit of red"));
    server.abort();
}
