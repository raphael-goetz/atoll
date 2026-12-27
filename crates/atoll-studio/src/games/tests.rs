use std::rc::Rc;

use atoll_api::Limits;
use atoll_store::Store;
use atoll_types::{GroupId, Impact, NetworkId, Plan, PlanId, Timestamp};
use dioxus::prelude::*;
use dioxus_history::{History, MemoryHistory};
use serde_json::json;

use super::{Deployment, LaunchReview, Same, deployment};
use crate::{
    App, Route,
    route_tests::{change, interact, open, serve_raw, settle},
};

#[component]
fn LaunchFixture(connected: bool, permitted: bool) -> Element {
    let plan = Plan {
        plan_id: PlanId::generate(),
        digest: "reviewed".into(),
        expires_at: Timestamp::now(),
        impact: Impact {
            changes: json!({
                "game": "hill", "environment": "prod", "group": "play-hill",
                "release_id": "published", "previous_release": "earlier",
                "room": {"host": "play-hill.localhost", "minimum": 2, "capacity": 6},
                "requested_secrets": ["scores"], "secrets": [],
            }),
            approvals: vec!["ops.production".into()],
            warnings: vec!["Needs a free port.".into()],
            recovery: vec!["Launch the previous release.".into()],
            ..Impact::default()
        },
    };
    rsx! {
        LaunchReview { network: "reef", plan: Same(plan), connected, permitted,
            on_confirm: |_| {}, on_dismiss: |_| {} }
    }
}

#[test]
fn opening_a_release_shows_the_production_plan_before_confirmation() {
    let render = |connected, permitted| {
        dioxus::ssr::render_element(rsx! { LaunchFixture { connected, permitted } })
    };
    let html = render(true, true);
    for text in [
        "Open to players?",
        "reef",
        "prod",
        "published",
        "earlier",
        "play-hill.localhost",
        "Room › Minimum",
        "ops.production",
        "scores",
        "grants no service secrets",
        "Needs a free port.",
        "Launch the previous release.",
    ] {
        assert!(html.contains(text), "{text} missing in {html}");
    }
    let offline = render(false, true);
    assert!(offline.contains("Reconnect before confirming") && offline.contains("disabled"));
    let denied = render(true, false);
    assert!(denied.contains("no longer have permission") && denied.contains("disabled"));
}

#[component]
fn DeploymentFixture(network: NetworkId, group_id: GroupId) -> Element {
    let live: Option<Deployment> = serde_json::from_value(json!({
        "group_id": group_id, "environment": "prod", "revision": 3,
        "release_id": "serving", "state": "rolling_out", "host": "play-hill.localhost",
    }))
    .ok();
    rsx! {
        {deployment("Development", None, Some(network))}
        {deployment("Live", live.as_ref(), Some(network))}
    }
}

#[test]
fn a_live_group_has_its_own_release_state_and_route_without_a_dev_group() {
    let network = NetworkId::generate();
    let group_id = GroupId::generate();
    let html = dioxus::ssr::render_element(rsx! { DeploymentFixture { network, group_id } });
    for text in [
        "Development",
        "No group yet.",
        "Live",
        "rolling out",
        "serving",
        "play-hill.localhost",
    ] {
        assert!(html.contains(text), "{text} missing in {html}");
    }
    assert!(html.contains(&format!("<dd>{group_id}</dd>")));
    assert!(html.contains(&Route::group(Some(network), group_id).to_string()));
}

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
