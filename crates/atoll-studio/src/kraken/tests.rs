#![cfg(test)]

mod designer;
mod models;

use atoll_api::Limits;
use atoll_client::Client;
use atoll_kraken::{
    Kraken as Domain,
    distribution::{Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, Rollout},
};
use atoll_store::Store;
use atoll_types::{ApiError, ErrorCode, Scope};
use serde_json::{Value, json};

use super::{Route, View, api::collect};
use crate::route_tests::{change, interact, open, serve_raw, settle};

#[test]
fn routes_round_trip_without_carrying_a_draft_across_networks() {
    let n = atoll_types::NetworkId::generate();
    for view in [
        View::Explorer,
        View::Types,
        View::Kind {
            schema: "atoll.item".into(),
            version: 1,
        },
        View::New {
            schema: "atoll.item".into(),
            version: 1,
        },
        View::History {
            id: "entry".into(),
            draft: "draft".into(),
        },
        View::Packs,
        View::Models,
        View::Designer {
            schema: "game.quest".into(),
            version: 3,
        },
        View::Entry {
            schema: "card".into(),
            version: 1,
            id: "entry".into(),
            draft: "draft".into(),
        },
        View::Review {
            draft: "draft".into(),
        },
        View::Release {
            draft: "draft".into(),
        },
    ] {
        let route = view.route(Some(n), "production");
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        assert_eq!(route.with_network(None), Route::kraken(None));
    }
}

async fn read(client: &Client, name: &str, input: Value) -> Value {
    client
        .read::<Value>(&format!("kraken.{name}"), &input)
        .await
        .unwrap()
        .output
}

// Use the same signed cookie, CSRF handshake, registry and generated routes
// as Studio. No direct writes to the CMS or exempt test principal.
#[tokio::test]
async fn author_review_publish_and_promote_a_pinned_message() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 2000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({
            "name":"atoll-test","budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    let route = |view: View, env: &str| view.route(Some(n), env).to_string();
    let explorer = route(View::Explorer, "dev");
    let setup = &["Add types to start", "Install built-in types", "Own types"];
    open(&base, "/operations/kraken", setup).await;
    open(&base, &explorer, setup).await;
    open(
        &base,
        &route(
            View::Designer {
                schema: String::new(),
                version: 0,
            },
            "dev",
        ),
        &["New type", "Type key", "Check compatibility", "Type fields"],
    )
    .await;

    let installed = change(&staff, "kraken.schema.install_builtins", json!({})).await;
    assert_eq!(installed["added"].as_array().unwrap().len(), 23);
    let schemas = collect(&staff, "kraken.schema.list", json!({"limit":1}))
        .await
        .unwrap();
    assert_eq!(schemas.len(), 23);
    open(&base, &explorer, &["Nothing here yet", "kr-new", "Filter"]).await;
    let entry = |id: String, draft: String| View::Entry {
        schema: "atoll.message".into(),
        version: 1,
        id,
        draft,
    };
    open(
        &base,
        &route(entry(String::new(), String::new()), "dev"),
        &["New text", "Technical details", "kr-entry-form"],
    )
    .await;

    let created = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Arrival"}),
    )
    .await;
    let draft = created["draft_id"].as_str().unwrap().to_owned();
    let add = json!({"draft_id":draft,"expected":0,"key":"hub:arrival","schema":"atoll.message","version":1,
        "payload":{"locales":{"network_default":"en","required":["en","de"]},"placeholders":{},
            "text":{"translations":{"en":"Welcome aboard","de":"Willkommen"},"packaged":"Welcome"}}});
    let staged = change(&staff, "kraken.draft.add", add.clone()).await;
    assert_eq!(staged["edit_version"], 1);
    let id = staged["entry_id"].as_str().unwrap().to_owned();
    assert_eq!(
        staff.plan("kraken.draft.add", &add).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    open(
        &base,
        &route(entry(id.clone(), draft.clone()), "dev"),
        &["Arrival", "Welcome aboard", "Publish 1 change"],
    )
    .await;
    open(
        &base,
        &explorer,
        &[
            "Arrival",
            "Screens and texts",
            "Changed, not published",
            "Publish 1 change",
            "Find content",
        ],
    )
    .await;
    let queue = |draft: &str| View::Review {
        draft: draft.to_owned(),
    };
    open(
        &base,
        &route(queue(&draft), "staging"),
        &["different environment"],
    )
    .await;
    let mount = |view: View| {
        use dioxus::prelude::VirtualDom;
        use dioxus_history::{History, MemoryHistory};
        use std::rc::Rc;
        let history: Rc<dyn History> =
            Rc::new(MemoryHistory::with_initial_path(route(view, "dev")));
        let mut dom = VirtualDom::new(crate::App)
            .with_root_context(history)
            .with_root_context(base.clone());
        dom.rebuild_in_place();
        dom
    };
    {
        let mut dom = mount(queue(&draft));
        settle(&mut dom, "the option to preview the translation", |html| {
            html.contains("kr-preview")
        })
        .await;
        interact(&mut dom, "kr-preview", None);
        let preview = settle(
            &mut dom,
            "the checked changes and both translations",
            |html| {
                [
                    "Welcome aboard",
                    "Willkommen",
                    "Review and publish",
                    "What players will see",
                ]
                .iter()
                .all(|text| html.contains(text))
                    && !html.contains("Checking the changes")
                    && !html.contains("Waiting for the comparison")
            },
        )
        .await;
        assert!(!preview.contains("Who needs to review"));
        interact(&mut dom, "kr-submit", None);
        settle(
            &mut dom,
            "the final scope and plan before publishing",
            |html| {
                html.contains("What will happen") && html.contains("Servers and proxies can switch")
            },
        )
        .await;
        // Closing the page with a reviewed plan must leave players unaffected.
    }
    let unchanged = read(&staff, "environment.get", json!({"environment":"dev"})).await;
    assert!(unchanged["active"].is_null());
    let requested = read(&staff, "draft.get", json!({"draft_id":draft})).await;
    assert!(requested["candidate"].is_string());
    let candidate = json!({"draft_id":draft,"candidate":requested["candidate"]});
    let mut comment = candidate.clone();
    comment["text"] = json!("Both locales checked.");
    change(&staff, "kraken.review.comment", comment.clone()).await;
    change(&staff, "kraken.review.request_changes", comment).await;
    open(
        &base,
        &route(queue(&draft), "dev"),
        &["Both locales checked.", "Changes requested", "Approve"],
    )
    .await;
    let mut review = mount(queue(&draft));
    settle(&mut review, "a comment on the current submission", |html| {
        html.contains("kr-review-note")
    })
    .await;
    interact(
        &mut review,
        "kr-review-note",
        Some("Check the greeting again"),
    );
    let approved = change(&staff, "kraken.review.approve", candidate.clone()).await;
    assert_eq!(approved["status"], "approved");
    let board = route(
        View::Release {
            draft: draft.clone(),
        },
        "dev",
    );
    open(
        &base,
        &board,
        &[
            "What changed",
            "Approved",
            "What players will see",
            "Publish to Development",
        ],
    )
    .await;
    let published = change(&staff, "kraken.release.publish", candidate).await;
    assert_eq!(published["generation"], 1);
    let definitions = collect(
        &staff,
        "kraken.schema.check",
        json!({"schema":{
            "id":"atoll.message","version":2,
            "json_schema":{"type":"object","required":["missing"]}
        }}),
    )
    .await
    .unwrap();
    assert_eq!(definitions[0]["issue"]["details"]["path"], "/missing");
    let revision = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Translation correction"}),
    )
    .await;
    let correction = revision["draft_id"].as_str().unwrap();
    let patch = json!({"draft_id":correction,"expected":0,"id":id,
        "edits":[{"path":"/text/translations/de","value":"Willkommen an Bord"}]});
    change(&staff, "kraken.draft.patch", patch.clone()).await;
    assert_eq!(
        staff
            .plan("kraken.draft.patch", &patch)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    open(
        &base,
        &route(queue(correction), "dev"),
        &["Before", "After", "Willkommen an Bord", "Text (de)"],
    )
    .await;

    // Exercise the real distribution hub and keep the last acknowledged phase.
    let hub = Hub::new(Domain::new(store.clone(), n), "dev", 4).unwrap();
    let grant = Grant::new("edge-test", ConsumerKind::Proxy, "dev").allow_schema("atoll.message");
    let mut subscription = hub.subscribe(grant.clone(), grant.hello()).await.unwrap();
    for phase in [
        Phase::Downloaded,
        Phase::Staged,
        Phase::Rejected(ApiError::new(ErrorCode::Conflict, "Unsupported binding")),
    ] {
        subscription
            .receive(ClientMessage::Ack(Acknowledgement::new(
                "edge-test",
                1,
                phase,
            )))
            .await
            .unwrap();
    }
    let consumers = collect(&staff, "kraken.consumer.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(consumers[0]["staged"], 1);
    assert_eq!(consumers[0]["active"], Value::Null);
    let versions = View::Release {
        draft: String::new(),
    };
    {
        let mut dom = mount(versions.clone());
        settle(
            &mut dom,
            "the published version and its failed delivery",
            |html| {
                [
                    "Version 1",
                    "Published by Owner",
                    "Unsupported binding",
                    "Servers using this version",
                ]
                .iter()
                .all(|text| html.contains(text))
            },
        )
        .await;
        interact(&mut dom, "kr-version-1", None);
        settle(
            &mut dom,
            "the selected version can be sent elsewhere",
            |html| html.contains("Send to…"),
        )
        .await;
    }
    let release = &published["release_id"];
    let transfer = change(
        &staff,
        "kraken.release.promote",
        json!({"environment":"staging","release_id":release}),
    )
    .await;
    let dest = transfer["draft_id"].as_str().unwrap();
    open(
        &base,
        &route(queue(dest), "staging"),
        &["From a published version", "Welcome aboard"],
    )
    .await;
    let approved = change(
        &staff,
        "kraken.review.approve",
        json!({"draft_id":dest,"candidate":transfer["candidate"]}),
    )
    .await;
    let result = change(
        &staff,
        "kraken.release.publish",
        json!({"draft_id":dest,"candidate":approved["candidate"]}),
    )
    .await;
    assert_eq!(result["digest"], published["digest"]);
    assert_ne!(result["release_id"], *release);
    let compared = collect(
        &staff,
        "kraken.release.diff",
        json!({"from":release,"to":{"release":result["release_id"]}}),
    )
    .await
    .unwrap();
    assert!(compared.is_empty());
    let mut kept_versions = mount(versions.clone());
    settle(&mut kept_versions, "the version to keep", |html| {
        html.contains("kr-version-1")
    })
    .await;
    interact(&mut kept_versions, "kr-version-1", None);
    settle(&mut kept_versions, "the expanded version", |html| {
        html.contains("Send to…")
    })
    .await;
    {
        let mut dom = mount(versions);
        settle(&mut dom, "comparison offered on demand", |html| {
            html.contains("Compare versions")
        })
        .await;
        interact(&mut dom, "kr-compare", None);
        settle(&mut dom, "identical content in both versions", |html| {
            html.contains("No changes between these snapshots.")
        })
        .await;
    }
    assert_eq!(
        read(
            &staff,
            "environment.get",
            json!({"environment":"production"})
        )
        .await["generation"],
        0
    );
    open(
        &base,
        &route(View::Explorer, "staging"),
        &["Arrival", "Texts", "Staging"],
    )
    .await;
    server.abort();
    let _ = server.await;
    for (dom, expected) in [
        (&mut review, "Check the greeting again"),
        (&mut kept_versions, "Send to…"),
    ] {
        interact(dom, "kr-publish-options-trigger", None);
        interact(dom, "kr-publish-options-menu-item-1", None);
        let html = settle(dom, "the last successful review or version", |html| {
            html.contains("Couldn’t refresh")
        })
        .await;
        assert!(html.contains(expected), "{expected}");
    }
}

/// Somebody else can end a trial while its page is open.
#[tokio::test]
async fn refreshing_the_versions_reads_the_delivery_again() {
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let (base, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"trial-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let hub = Hub::new(Domain::new(store.clone(), n), "dev", 4).unwrap();
    hub.schedule(Rollout {
        generation: 1,
        start_at: None,
        groups: Default::default(),
        reject_at: std::num::NonZeroU32::MIN,
    })
    .unwrap();
    let versions = View::Release {
        draft: String::new(),
    };
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(
        versions.route(Some(n), "dev").to_string(),
    ));
    let mut dom = dioxus::prelude::VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base);
    dom.rebuild_in_place();
    settle(&mut dom, "the trial", |html| {
        html.contains("Trial scheduled")
    })
    .await;
    hub.finish_rollout(1).unwrap();
    interact(&mut dom, "kr-publish-options-trigger", None);
    interact(&mut dom, "kr-publish-options-menu-item-1", None);
    settle(&mut dom, "the versions without the trial", |html| {
        html.contains("Your first published version")
            && !html.contains("Checking delivery settings")
            && !html.contains("Trial scheduled")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn pack_check_follows_draft_diagnostics_then_stages_and_publishes_only_in_scope() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let (base, server, _, _) = serve_raw(
        &store,
        Limits {
            requests_per_minute: 2000,
            ..Limits::default()
        },
    )
    .await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"pack-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    open(
        &base,
        &View::Explorer.route(Some(n), "dev").to_string(),
        &["Install built-in types"],
    )
    .await;
    let installed = change(&staff, "kraken.schema.install_packs", json!({})).await;
    assert_eq!(
        installed["added"],
        json!([
            "atoll.item",
            "atoll.block",
            "atoll.font",
            "atoll.hud",
            "atoll.rig",
            "atoll.mob",
            "atoll.sound",
            "atoll.sound_emitter",
            "atoll.scene",
            "atoll.furniture"
        ])
    );
    let again = change(&staff, "kraken.schema.install_packs", json!({})).await;
    assert_eq!(again["added"], json!([]));
    let route = View::Packs.route(Some(n), "dev").to_string();
    open(
        &base,
        &route,
        &["Resource pack", "Save something in Content"],
    )
    .await;
    let created = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Board font"}),
    )
    .await;
    let draft = created["draft_id"].as_str().unwrap();
    let add = json!({"draft_id":draft,"expected":0,"key":"port:board","schema":"atoll.font","version":1,
        "payload":{"glyphs":{"coin":{"kind":"bitmap","ascent":7,"height":8,
        "source":{"path":"port:coin.png","hash":"a".repeat(64)}}}}});
    let staged = change(&staff, "kraken.draft.add", add).await;
    let id = staged["entry_id"].as_str().unwrap();
    let input = json!({"source":{"draft":draft}});
    let broken = staff
        .read::<Value>("pack.check", &input)
        .await
        .unwrap()
        .output;
    assert!(broken["summary"].is_null());
    assert_eq!(broken["diagnostics"][0]["entry"], id, "{broken}");
    assert_eq!(broken["diagnostics"][0]["bedrock_only"], false);
    let (rendered, link) = super::packs::render_draft(&broken, draft).unwrap();
    assert!(rendered.contains("href="));
    let fix = View::Entry {
        schema: "atoll.font".into(),
        version: 1,
        id: id.into(),
        draft: draft.into(),
    };
    assert_eq!(link, Some(fix.clone()));
    open(
        &base,
        &fix.route(Some(n), "dev").to_string(),
        &["Board", "Saved", "Publish 1 change"],
    )
    .await;
    change(
        &staff,
        "kraken.draft.patch",
        json!({"draft_id":draft,"expected":1,"id":id,
        "edits":[{"path":"/glyphs/coin","value":{"kind":"space","advance":4}}]}),
    )
    .await;
    let checked = staff
        .read::<Value>("pack.check", &input)
        .await
        .unwrap()
        .output;
    assert!(checked["summary"]["bytes"].as_u64().unwrap() > 0);
    let (rendered, link) = super::packs::render_draft(&checked, draft).unwrap();
    assert!(link.is_none() && rendered.contains("Ready to build"));
    let (main, details) = rendered.split_once("<details").unwrap();
    assert!(!main.contains("Worth checking") && !main.contains("Bedrock"));
    let (attributes, notes) = details.split_once('>').unwrap();
    assert!(!attributes.contains("open"));
    assert!(notes.contains("Bedrock compatibility"));
    assert!(notes.contains("Bedrock fits icons") && notes.contains("href="));
    assert_eq!(checked["edit_version"], 2);
    assert_eq!(checked["pinned"], false);
    assert_eq!(checked["profile"]["playable"], true);
    let compat = staff
        .read::<Value>(
            "pack.check",
            &json!({"source":{"draft":draft},"target":"java-1.21.4"}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(compat["profile"]["playable"], false);
    open(
        &base,
        &route,
        &[
            "Resource pack",
            "Java 26.4.1",
            "Board font",
            "Ready to build",
        ],
    )
    .await;
    let request = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":2}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(&staff, "kraken.review.approve", candidate.clone()).await;
    let published = change(&staff, "kraken.release.publish", candidate).await;
    let release = published["release_id"].clone();
    let args = json!({"release":release});
    let staged = change(&staff, "pack.build", args.clone()).await;
    assert_eq!(
        staged["packs"][0]["pack"]["blake3"],
        checked["summary"]["packs"][0]["pack"]["blake3"]
    );
    assert_eq!(
        staff
            .read::<Value>("pack.delivery", &args)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    open(&base, &route, &["Built privately", "Send to players"]).await;
    let live = change(&staff, "pack.publish", args.clone()).await;
    assert_eq!(live["manifest"], staged["manifest"]);
    let report = staff
        .read::<Value>("pack.check", &json!({"source":{"release":release}}))
        .await
        .unwrap()
        .output;
    assert_eq!(report["published"], true);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["entry"] == id && issue["bedrock_only"] == true)
    );
    let detached = staff
        .read::<Value>("pack.sessions", &args)
        .await
        .unwrap()
        .output;
    assert_eq!(detached, json!({"attached":false,"rows":[]}));
    open(
        &base,
        &route,
        &[
            "Ready for players",
            "Player downloads",
            "No player reports are available",
            "Download link",
        ],
    )
    .await;
    assert!(base.read::<Value>("pack.sessions", &args).await.is_err());
    let other = change(
        &base,
        "network.create",
        json!({"name":"pack-other","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let other = base.clone().with_scope(Scope::Network(
        serde_json::from_value(other["id"].clone()).unwrap(),
    ));
    assert_eq!(
        other
            .read::<Value>("pack.check", &json!({"source":{"release":release}}))
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        other
            .read::<Value>("pack.sessions", &args)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    let next = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Wider spacing"}),
    )
    .await;
    change(
        &staff,
        "kraken.draft.patch",
        json!({"draft_id":next["draft_id"],"expected":0,"id":id,
        "edits":[{"path":"/glyphs/coin/advance","value":6}]}),
    )
    .await;
    let after = staff
        .read::<Value>("pack.check", &json!({"source":{"draft":next["draft_id"]}}))
        .await
        .unwrap()
        .output;
    let (rendered, _) =
        super::packs::render_draft(&after, next["draft_id"].as_str().unwrap()).unwrap();
    let diff = &after["summary"]["diff"];
    assert_eq!(diff["base"], release);
    let changed = diff["modified"].as_u64().unwrap();
    assert!(changed > 0);
    assert!(rendered.contains("Changes since the previous build"));
    assert!(rendered.contains(&format!("{changed} changed")));
    assert!(rendered.contains("Download size"));
    assert!(!rendered.contains(release.as_str().unwrap()));

    // Refreshing Build options must not discard the selected pack or its report.
    use dioxus::prelude::VirtualDom;
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&route));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base);
    dom.rebuild_in_place();
    settle(&mut dom, "the published pack", |html| {
        html.contains("Ready for players") && html.contains("No player reports are available")
    })
    .await;
    server.abort();
    let _ = server.await;
    interact(&mut dom, "kr-pack-refresh", None);
    let stale = settle(&mut dom, "the last good pack report", |html| {
        html.contains("Couldn’t refresh")
    })
    .await;
    assert!(
        stale.contains("Ready for players") && stale.contains("No player reports are available")
    );
}
