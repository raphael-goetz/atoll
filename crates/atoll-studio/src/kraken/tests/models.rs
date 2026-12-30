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
        ],
    )
    .await;
    let entry = |schema: &str| View::Entry {
        schema: schema.into(),
        version: if schema == "atoll.furniture" { 2 } else { 1 },
        id: String::new(),
        draft: String::new(),
    };
    open(
        &base,
        &route(entry("atoll.item")),
        &["3D preview", "ce-tools-trigger", "Technical details"],
    )
    .await;
    open(&base, &route(entry("atoll.block")), &["3D preview"]).await;
    open(
        &base,
        &route(entry("atoll.furniture")),
        &["3D preview", "Preview model", "Technical details"],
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
        route_tests::{change as confirm, interact, serve_raw, settle},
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
        let mount = |path: &str| {
            let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
            let mut dom = VirtualDom::new(crate::App)
                .with_root_context(history)
                .with_root_context(base.clone());
            dom.rebuild_in_place();
            dom
        };
        let mut dom = mount(&entry.route(Some(n), "dev").to_string());
        let html = settle(&mut dom, "the bound model", |html| {
            html.contains("ce-viewport") && html.contains("ce-tools-trigger")
        })
        .await;
        for extra in [
            "View details",
            "Model details",
            "Matches the selected model",
            "Preview model",
            "Language preview",
        ] {
            assert!(!html.contains(extra), "{extra}");
        }
        assert!(html.contains("kr-add-trigger"));
        assert!(!html.contains("Add durability") && !html.contains("File details"));
        assert_eq!(html.matches(">More options<").count(), 1);
        interact(&mut dom, "kr-format", None);
        settle(&mut dom, "formatting for the item name", |html| {
            html.contains("Name colors and formatting")
        })
        .await;
        interact(
            &mut dom,
            "kr-value2f646973706c61795f6e616d652f30-options-trigger",
            None,
        );
        settle(&mut dom, "color and style choices", |html| {
            html.contains("Color") && html.contains("Bold")
        })
        .await;
        interact(&mut dom, "kr-format", None);
        interact(&mut dom, "ce-tools-trigger", None);
        settle(&mut dom, "the picture menu", |html| {
            [
                "View details",
                "Model details",
                "Preview a file from this computer",
                "Language preview",
            ]
            .iter()
            .all(|text| html.contains(text))
        })
        .await;
        interact(&mut dom, "ce-tools-menu-item-1", None);
        settle(&mut dom, "the selected file and model", |html| {
            html.contains("demo:models/lantern.bbmodel")
                && html.contains("Matches the selected model")
        })
        .await;
        interact(&mut dom, "ce-tools-trigger", None);
        interact(&mut dom, "ce-tools-menu-item-2", None);
        settle(&mut dom, "the local comparison", |html| {
            html.contains("Preview model")
                && html.contains("Choose a file to compare with")
                && !html.contains("Matches the selected model")
        })
        .await;
        drop(dom);
        let new = View::Entry {
            schema: "atoll.item".into(),
            version: 1,
            id: String::new(),
            draft: String::new(),
        };
        // An item needs no model: the picker appears once the author adds one.
        let path = new.route(Some(n), "dev").to_string();
        let mut dom = mount(&path);
        let html = settle(&mut dom, "the new item form", |html| {
            html.contains("kr-add-trigger")
        })
        .await;
        assert!(html.contains("uses the look of"));
        assert!(!html.contains("Choose a model or add one."));
        interact(&mut dom, "kr-add-trigger", None);
        settle(&mut dom, "the optional item fields", |html| {
            [
                "Model",
                "Description",
                "Durability",
                "Stack limit",
                "Rarity",
            ]
            .iter()
            .all(|label| html.contains(label))
        })
        .await;
        interact(&mut dom, "kr-add-menu-item-0", None);
        settle(&mut dom, "the asset picker", |html| {
            html.contains("Choose a model or add one.")
        })
        .await;
        interact(&mut dom, "kr-value2f6d6f64656c-remove", None);
        settle(&mut dom, "the plain item again", |html| {
            html.contains("uses the look of") && !html.contains("Choose a model or add one.")
        })
        .await;
        interact(&mut dom, "kr-add-trigger", None);
        interact(&mut dom, "kr-add-menu-item-2", None);
        settle(
            &mut dom,
            "the first property without a container step",
            |html| html.contains("Remove durability") && !html.contains("Remove item properties"),
        )
        .await;
        interact(&mut dom, "kr-edits-trigger", None);
        interact(&mut dom, "kr-edits-menu-item-0", None);
        settle(&mut dom, "undo the first property", |html| {
            !html.contains("Remove durability")
        })
        .await;
        interact(&mut dom, "kr-edits-trigger", None);
        interact(&mut dom, "kr-edits-menu-item-1", None);
        settle(&mut dom, "redo the first property", |html| {
            html.contains("Remove durability")
        })
        .await;
        drop(dom);
        let content = View::Explorer.route(Some(n), "dev").to_string();
        let mut dom = mount(&content);
        settle(&mut dom, "the new model in the content library", |html| {
            html.contains("Lantern")
                && html.contains("Publish 1 change")
                && html.contains("canvas")
                && html.contains("Changed, not published")
        })
        .await;
        interact(&mut dom, "kr-tools-trigger", None);
        settle(&mut dom, "the map shortcut", |html| {
            html.contains("Import map")
        })
        .await;
        interact(&mut dom, "kr-tools-menu-item-4", None);
        settle(&mut dom, "the world importer in Content", |html| {
            html.contains("World ZIP") && html.contains("Import world") && !html.contains("kr-new")
        })
        .await;
        drop(dom);
        let maps = Route::maps(Some(n)).to_string();
        let mut dom = mount(&maps);
        let gallery = settle(&mut dom, "the map gallery", |html| html.contains("New map")).await;
        assert!(!gallery.contains("World ZIP"));
        interact(&mut dom, "new-map", None);
        settle(&mut dom, "the map sources", |html| {
            html.contains("Upload a world")
        })
        .await;
        interact(&mut dom, "new-map-upload", None);
        settle(&mut dom, "the world importer", |html| {
            html.contains("World ZIP") && html.contains("Import world") && html.contains("Map name")
        })
        .await;
        server.abort();
    }
}

#[tokio::test]
async fn item_edits_save_by_themselves_and_a_restore_keeps_both_published_versions() {
    use crate::route_tests::{interact, settle};
    use dioxus::prelude::VirtualDom;
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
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
        json!({
            "name":"atelier","budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let n = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Compass"}),
    )
    .await;
    let add=change(&staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":0,"key":"port:compass","schema":"atoll.item","version":1,
        "payload":{"display_name":[{"text":"Compass"}],"material":"minecraft:compass"}
    })).await;
    let id = add["entry_id"].as_str().unwrap().to_owned();
    let publish = async |draft: &Value, expected: u64| {
        let submitted = change(
            &staff,
            "kraken.review.request",
            json!({"draft_id":draft,"expected":expected}),
        )
        .await;
        change(
            &staff,
            "kraken.release.publish",
            json!({"draft_id":draft,"candidate":submitted["candidate"]}),
        )
        .await;
    };
    publish(&draft["draft_id"], 1).await;

    let mount = |view: View| {
        let path = view.route(Some(n), "dev").to_string();
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(crate::App)
            .with_root_context(history.clone())
            .with_root_context(base.clone());
        dom.rebuild_in_place();
        (dom, history)
    };
    let saved_id = |history: &dyn History| {
        let Route::Kraken {
            draft: Some(draft), ..
        } = history.current_route().parse::<Route>().unwrap()
        else {
            panic!("saved draft link missing")
        };
        json!(draft)
    };
    let (mut dom, history) = mount(View::Entry {
        schema: "atoll.item".into(),
        version: 1,
        id: id.clone(),
        draft: String::new(),
    });
    let name = "kr-value2f646973706c61795f6e616d65";
    settle(&mut dom, "the editable name", |html| html.contains(name)).await;
    interact(&mut dom, name, Some("Night compass"));
    settle(&mut dom, "the automatic first save", |html| {
        html.contains("Night compass")
            && html.contains("Saved")
            && history.current_route().contains("draft=")
    })
    .await;
    let draft = saved_id(&*history);
    interact(&mut dom, "kr-edits-trigger", None);
    settle(&mut dom, "undo and redo in the editor menu", |html| {
        html.contains("Undo") && html.contains("Redo") && html.contains("Save now")
    })
    .await;
    interact(&mut dom, "kr-edits-menu-item-0", None);
    settle(&mut dom, "an undo saved to the same draft", |html| {
        html.contains("value=\"Compass\"") && html.contains("Saved")
    })
    .await;
    let read_name = async |draft: &Value| {
        read(&staff,"draft.entry",json!({"draft_id":draft,"id":id})).await["payload"]["display_name"][0]["text"].clone()
    };
    assert_eq!(read_name(&draft).await, "Compass");
    interact(&mut dom, "kr-edits-trigger", None);
    interact(&mut dom, "kr-edits-menu-item-1", None);
    settle(&mut dom, "a saved redo", |html| {
        html.contains("Night compass") && html.contains("Saved")
    })
    .await;
    assert_eq!(read_name(&draft).await, "Night compass");
    drop(dom);
    publish(&draft, 3).await;

    let (mut dom, history) = mount(View::History {
        id: id.clone(),
        draft: String::new(),
    });
    settle(&mut dom, "item history", |html| {
        html.contains("Version 1") && html.contains("Version 2 · Latest")
    })
    .await;
    interact(&mut dom, "kr-inspect-1", None);
    settle(&mut dom, "the older version", |html| {
        html.contains("Bring this version back")
    })
    .await;
    interact(&mut dom, "kr-restore-1", None);
    settle(&mut dom, "the restored change", |html| {
        html.contains("Saved") && history.current_route().contains("draft=")
    })
    .await;
    assert_eq!(read_name(&saved_id(&*history)).await, "Compass");
    let latest = read(&staff, "entry.get", json!({"id":id})).await;
    assert_eq!(latest["revision"], 2);
    assert_eq!(
        latest["payload"]["display_name"][0]["text"],
        "Night compass"
    );
    // Another tab requests review without advancing the edit number. The
    // editor must not invalidate that submission with an unattended save.
    let restored = saved_id(&*history);
    let submitted = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":restored, "expected":1}),
    )
    .await;
    interact(&mut dom, name, Some("Day compass"));
    settle(
        &mut dom,
        "a warning before reopening a concurrent review",
        |html| {
            html.contains("Somebody asked for a review while you were editing.")
                && html.contains("Day compass")
                && html.contains("Saving opens this review again.")
        },
    )
    .await;
    let still_reviewed = read(&staff, "draft.get", json!({"draft_id":restored})).await;
    assert_eq!(still_reviewed["candidate"], submitted["candidate"]);
    assert_eq!(still_reviewed["edit_version"], 1);
    assert_eq!(read_name(&restored).await, "Compass");
    interact(&mut dom, "kr-save", None);
    settle(
        &mut dom,
        "a deliberate save after the review warning",
        |html| {
            html.contains("Day compass")
                && html.contains("Saved")
                && !html.contains("Saving opens this review again.")
        },
    )
    .await;
    assert_eq!(read_name(&restored).await, "Day compass");
    let reopened = read(&staff, "draft.get", json!({"draft_id":restored})).await;
    assert!(reopened["candidate"].is_null());
    assert_eq!(reopened["edit_version"], 2);

    // Leave before autosave. History replaces the saved version only.
    interact(&mut dom, name, Some("Unsent compass"));
    drop(dom);
    let (mut dom, _) = mount(View::History {
        id: id.clone(),
        draft: restored.as_str().unwrap().into(),
    });
    settle(&mut dom, "item history again", |html| {
        html.contains("kr-inspect-1")
    })
    .await;
    interact(&mut dom, "kr-inspect-1", None);
    settle(&mut dom, "restore action", |html| {
        html.contains("kr-restore-1")
    })
    .await;
    interact(&mut dom, "kr-restore-1", None);
    settle(&mut dom, "local edits after restore", |html| {
        html.contains("Somebody changed the same thing") && html.contains("Unsent compass")
    })
    .await;
    assert_eq!(read_name(&restored).await, "Compass");
    server.abort();
}
