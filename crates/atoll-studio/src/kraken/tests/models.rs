//! Server-side renders of the content editors through the real API and
//! router: the item and furniture editors and the model workbench.
#![cfg(test)]

mod mob;

use super::*;

#[tokio::test]
async fn content_editors_and_the_model_workbench_render_for_staff() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(temp.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 2000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"editor-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;
    // Furniture uses the standard registration with the content model's schema.
    let schema = crate::content::furniture_schema();
    change(
        &staff,
        "kraken.schema.register",
        json!({ "schema": schema }),
    )
    .await;
    let route = |view: View| view.route(Some(n), "dev").to_string();
    open(
        &base,
        &route(View::Models),
        &[
            "Model and mob editor",
            "Blockbench project",
            "Load generated sample",
            "No model loaded",
            "Preview in game",
            "Spawn actor",
            "Register furniture schema",
        ],
    )
    .await;
    let entry = |schema: &str| View::Entry {
        schema: schema.into(),
        version: 1,
        id: String::new(),
        draft: String::new(),
    };
    open(
        &base,
        &route(entry("atoll.item")),
        &["3D preview", "Preview model", "Save draft"],
    )
    .await;
    open(&base, &route(entry("atoll.block")), &["3D preview"]).await;
    open(
        &base,
        &route(entry("atoll.furniture")),
        &[
            "3D preview",
            "Placing furniture in game is not available yet",
        ],
    )
    .await;
    server.abort();
}

mod library {
    //! The upload control, the asset picker and world import against a real host.
    use std::{rc::Rc, time::Duration};

    use atoll_api::Limits;
    use atoll_client::Client;
    use atoll_store::Store;
    use atoll_types::{NetworkId, Scope};
    use dioxus::prelude::*;
    use dioxus_history::{History, MemoryHistory};
    use serde_json::json;
    use tokio::time::timeout;

    use crate::{
        Route,
        kraken::View,
        library::{Phase, Source, change, list, send, upload_asset},
        route_tests::{change as confirm, interact, open, serve_raw, settle},
    };

    /// Drive the real state machine; render only what the file list shows.
    #[component]
    fn Drive(path: String) -> Element {
        let client = use_context::<Client>();
        let phase = use_signal(|| Phase::Chosen {
            name: crate::content::sample::NAME.into(),
            size: crate::content::sample::project().map_or(0, |b| b.len() as u64),
        });
        use_hook(move || {
            let bytes = crate::content::sample::project().unwrap_or_default();
            spawn(async move {
                let _ = upload_asset(
                    client,
                    phase,
                    Source::Bytes(Rc::new(bytes)),
                    path,
                    "blockbench".into(),
                    false,
                )
                .await;
            });
        });
        rsx! {
            atoll_ui::FileDropzone { id: "drive", label: "Drive", files: phase().entry(),
                on_choose: |_| {}, on_remove: |_| {} }
        }
    }

    async fn drive(client: &Client, path: &str, until: &str) -> String {
        let mut dom = VirtualDom::new_with_props(Drive, DriveProps { path: path.into() })
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        let first = dioxus::ssr::render(&dom);
        assert!(!first.contains("Uploaded"), "{first}");
        timeout(Duration::from_secs(20), async {
            loop {
                let html = dioxus::ssr::render(&dom);
                if html.contains(until) {
                    return html;
                }
                dom.wait_for_work().await;
                dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
            }
        })
        .await
        .expect("upload did not settle")
    }

    #[tokio::test]
    async fn uploads_reach_the_library_picker_preview_and_map_import() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let limits = Limits {
            requests_per_minute: 5000,
            ..Limits::default()
        };
        let (base, server, _, _) = serve_raw(&store, limits).await;
        let network = confirm(
            &base,
            "network.create",
            json!({"name":"library-fixture","budget":{"cpu_millis":1000,"memory_mib":1024}}),
        )
        .await;
        let n: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
        let staff = base.clone().with_scope(Scope::Network(n));
        confirm(&staff, "kraken.schema.install_packs", json!({})).await;

        // The real state machine: "Uploaded" only after asset.register answered.
        let html = drive(&staff, "demo:models/lantern.bbmodel", "Uploaded").await;
        assert!(html.contains("sample-lantern.bbmodel"));
        let failed = drive(&staff, "Not A Path", "role=\"alert\"").await;
        assert!(!failed.contains("Uploaded"), "{failed}");
        let taken = drive(&staff, "demo:models/lantern.bbmodel", "role=\"alert\"").await;
        assert!(taken.contains("already uses the path"), "{taken}");

        // Parts through the route report real progress.
        let bytes = crate::content::sample::project().unwrap();
        let mut seen = Vec::new();
        let receipt = send(
            &staff,
            "asset",
            "copy.bbmodel",
            bytes.len() as u64,
            &Source::Bytes(Rc::new(bytes.clone())),
            |p| seen.push(p),
        )
        .await
        .unwrap();
        assert!(!seen.is_empty());
        assert_eq!(receipt["digest"], blake3::hash(&bytes).to_hex().as_str());
        let _ = change(&staff, "upload.abort", json!({"upload": receipt["upload"]})).await;

        let assets = list(&staff, &["blockbench"]).await.unwrap();
        let asset = assets
            .iter()
            .find(|a| a.path == "demo:models/lantern.bbmodel")
            .expect("registered asset is listed");

        // An item bound to the library asset: picker shows it, preview loads it.
        let created = confirm(
            &staff,
            "kraken.draft.create",
            json!({"environment":"dev","name":"Lantern"}),
        )
        .await;
        let draft = created["draft_id"].as_str().unwrap().to_owned();
        let staged = confirm(
            &staff,
            "kraken.draft.add",
            json!({"draft_id":draft,"expected":0,"key":"demo:lantern","schema":"atoll.item","version":1,
                "payload":{"display_name":[{"text":"Lantern"}],"material":"minecraft:paper",
                "model":{"path":asset.path,"hash":asset.hash}}}),
        )
        .await;
        let entry = View::Entry {
            schema: "atoll.item".into(),
            version: 1,
            id: staged["entry_id"].as_str().unwrap().into(),
            draft: draft.clone(),
        };
        open(
            &base,
            &entry.route(Some(n), "dev").to_string(),
            &[
                "Bound to",
                "demo:models/lantern.bbmodel",
                "Upload a new file",
                "Matches model.hash in this definition",
            ],
        )
        .await;
        let new = View::Entry {
            schema: "atoll.item".into(),
            version: 1,
            id: String::new(),
            draft: String::new(),
        };
        // An item needs no model: the picker appears once the author adds one.
        let path = new.route(Some(n), "dev").to_string();
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(crate::App)
            .with_root_context(history)
            .with_root_context(base.clone());
        dom.rebuild_in_place();
        let html = settle(&mut dom, "the new item form", |html| {
            html.contains("Add Model")
        })
        .await;
        assert!(html.contains("uses the look of"));
        assert!(!html.contains("No file is bound yet"));
        interact(&mut dom, "kr-value2f6d6f64656c-add", None);
        settle(&mut dom, "the asset picker", |html| {
            html.contains("Choose a file from this network")
                && html.contains("No file is bound yet")
        })
        .await;
        open(
            &base,
            &Route::maps(Some(n)).to_string(),
            &["Import world", "World ZIP", "map-import-file"],
        )
        .await;
        server.abort();
    }
}
