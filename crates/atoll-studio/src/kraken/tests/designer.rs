//! Drive the mounted designer's inputs and buttons through Dioxus. Keep
//! the router alive through registration to verify the explorer refetch.
#![cfg(test)]

use std::{rc::Rc, time::Duration};

use dioxus::dioxus_core::{NoOpMutations, VirtualDom};
use dioxus_history::{History, MemoryHistory};
use dioxus_html::{SerializedHtmlEventConverter, set_event_converter};
use tokio::time::timeout;

use super::*;
use crate::{App, route_tests::interact};

async fn wait_for(dom: &mut VirtualDom, expected: &[&str]) {
    timeout(Duration::from_secs(8), async {
        loop {
            let html = dioxus::ssr::render(dom);
            if expected.iter().all(|s| html.contains(s)) && !html.contains("Changes are paused") {
                return;
            }
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("designer did not render {expected:?}"));
}

async fn designer(base: &Client, network: atoll_types::NetworkId, version: u32) -> VirtualDom {
    let view = View::Designer {
        schema: if version == 0 {
            String::new()
        } else {
            "game.quest".into()
        },
        version,
    };
    let path = view.route(Some(network), "dev").to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(base.clone());
    dom.rebuild_in_place();
    wait_for(&mut dom, &["Check compatibility", "Type fields"]).await;
    let clean = dioxus::ssr::render(&dom);
    for premature in [
        "Name this field.",
        "Use a type key without spaces",
        "Register version",
    ] {
        assert!(!clean.contains(premature));
    }
    dom
}

#[tokio::test]
async fn register_publish_promote_and_evolve_a_custom_schema_from_studio() {
    set_event_converter(Box::new(SerializedHtmlEventConverter));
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
            "name":"quest-test","budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let mut dom = designer(&base, n, 0).await;
    interact(&mut dom, "kr-schema", Some("game.quest"));
    interact(&mut dom, "kr-field-1-name", Some("title"));
    interact(&mut dom, "kr-schema-check", None);
    wait_for(
        &mut dom,
        &[
            "Once registered, this version cannot change.",
            "Register version 1",
        ],
    )
    .await;
    interact(&mut dom, "kr-schema-register", None);
    wait_for(&mut dom, &["Added Game quest · Version 1", "New"]).await;
    interact(&mut dom, "kr-new", None);
    wait_for(&mut dom, &["New Game quest", "Name"]).await;
    drop(dom);

    let new_entry = View::Entry {
        schema: "game.quest".into(),
        version: 1,
        id: String::new(),
        draft: String::new(),
    };
    open(
        &base,
        &new_entry.route(Some(n), "dev").to_string(),
        &["New Game quest", "Title", "Technical details"],
    )
    .await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev", "name":"Quest"}),
    )
    .await;
    let id = &draft["draft_id"];
    let added = change(
        &staff,
        "kraken.draft.add",
        json!({
            "draft_id":id, "expected":0, "key":"hub:intro", "schema":"game.quest", "version":1,
            "payload":{"title":"First steps"}
        }),
    )
    .await;
    let proposal = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":id,"expected":added["edit_version"]}),
    )
    .await;
    let decision = json!({"draft_id":id,"candidate":proposal["candidate"]});
    change(&staff, "kraken.review.approve", decision.clone()).await;
    let live = change(&staff, "kraken.release.publish", decision).await;
    let transfer = change(
        &staff,
        "kraken.release.promote",
        json!({"environment":"staging","release_id":live["release_id"]}),
    )
    .await;
    let decision = json!({"draft_id":transfer["draft_id"],"candidate":transfer["candidate"]});
    change(&staff, "kraken.review.approve", decision.clone()).await;
    let staging = change(&staff, "kraken.release.publish", decision).await;
    assert_eq!(live["digest"], staging["digest"]);

    let mut dom = designer(&base, n, 1).await;
    interact(&mut dom, "kr-field-1-type", Some("integer"));
    interact(&mut dom, "kr-schema-check", None);
    wait_for(
        &mut dom,
        &["Registration blocked", "hub:intro", "Go to field"],
    )
    .await;
    interact(&mut dom, "kr-schema-register", None);
    assert_eq!(
        staff
            .read::<Value>(
                "kraken.schema.get",
                &json!({"schema":"game.quest","version":2})
            )
            .await
            .map(|response| response.output)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    interact(&mut dom, "kr-field-1-type", Some("string"));
    interact(&mut dom, "kr-label", Some("Quest title"));
    interact(&mut dom, "kr-schema-check", None);
    wait_for(
        &mut dom,
        &[
            "Once registered, this version cannot change.",
            "Register version 2",
        ],
    )
    .await;
    interact(&mut dom, "kr-schema-register", None);
    wait_for(&mut dom, &["Added Game quest · Version 2"]).await;
    let second = read(
        &staff,
        "schema.get",
        json!({"schema":"game.quest","version":2}),
    )
    .await;
    assert_eq!(second["editor"]["label"], "Quest title");
    let first = read(&staff, "entry.get", json!({"id":added["entry_id"]})).await;
    assert_eq!(first["schema_version"], 1);
    server.abort();
}
