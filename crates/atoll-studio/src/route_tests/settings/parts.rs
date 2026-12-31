//! Exercise the real network client and review through a mounted file picker.
use super::{backups::mount, *};
use std::collections::BTreeMap;

fn choose(dom: &mut VirtualDom, files: BTreeMap<String, Vec<u8>>) {
    choose_at(dom, "part-folder", files);
}

fn choose_at(dom: &mut VirtualDom, id: &str, files: BTreeMap<String, Vec<u8>>) {
    use dioxus_html::{
        PlatformEventData, SerializedFileData, SerializedFormData, SerializedFormObject,
        SerializedHtmlEventConverter, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let input = control(dom, dom.base_scope().root_node(), id).unwrap();
    let files = files
        .into_iter()
        .map(|(name, bytes)| SerializedFormObject {
            key: id.into(),
            text: None,
            file: Some(SerializedFileData {
                path: format!("local-folder/{name}").into(),
                size: bytes.len() as u64,
                last_modified: 0,
                content_type: None,
                contents: Some(bytes.into()),
            }),
        })
        .collect();
    let data = PlatformEventData::new(Box::new(SerializedFormData::new(String::new(), files)));
    let event = Event::new(Rc::new(data) as Rc<dyn Any>, true);
    dom.runtime().handle_event("change", event, input);
    dom.render_immediate(&mut NoOpMutations);
}

pub(super) async fn review(dom: &mut VirtualDom, button: &str, action: &str) -> String {
    settle(dom, button, |html| ready(html, button)).await;
    interact(dom, button, None);
    let confirm = |html: &str| {
        html.split("id=\"")
            .filter_map(|text| text.split_once('"').map(|(id, _)| id))
            .find(|id| {
                id.starts_with("plan-review-") && id.ends_with("-confirm") && ready(html, id)
            })
            .map(str::to_owned)
    };
    let html = settle_within(30, dom, action, |html| {
        html.contains("What will happen") && html.contains(action) && confirm(html).is_some()
    })
    .await;
    confirm(&html).unwrap()
}

#[tokio::test]
async fn beacon_quests_folder_needs_review_for_install_update_switch_and_removal() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    let list = format!("/settings/parts?network={network}");
    let history: Rc<dyn History> =
        Rc::new(MemoryHistory::with_initial_path(format!("{list}&part=add")));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the folder picker", |html| {
        html.contains("webkitdirectory") && html.contains("part-folder")
    })
    .await;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/parts/beacon-quests")
        .canonicalize()
        .unwrap();
    let mut files = atoll_part::read_folder(&root).unwrap();
    files.insert(".git/config".into(), b"local-only".to_vec());
    choose(&mut dom, files.clone());
    let approve = review(&mut dom, "part-review", "Install").await;
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("trail.quest") && html.contains("rewards.settle"));
    let before = client.read::<Value>("part.list", &json!({})).await.unwrap();
    assert_eq!(before.output["items"], json!([]));
    interact(&mut dom, &approve, None);
    settle(&mut dom, "the installed part", |html| {
        html.contains("Beacon quests · 1.0.0")
            && html.contains("part-add")
            && html.contains("Installed the part.")
            && html.contains("title=\"Open\"")
    })
    .await;
    let drafts = crate::kraken::collect(&client, "kraken.draft.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(drafts.len(), 1);
    let expected = crate::Route::content_review(
        Some(network),
        "dev",
        drafts[0]["draft_id"].as_str().unwrap(),
    );
    press(&mut dom, "Open");
    settle(&mut dom, "the receipt's exact content review", |html| {
        history.current_route() == expected.to_string() && html.contains("kr-publication")
    })
    .await;
    drop(dom);

    store
        .write(|tx| {
            use atoll_control::settlement::failures;
            failures::record(tx, network, "trail.beacon_quests", 1, Some(1))
        })
        .unwrap();
    let mut dom = mount(&owner, &format!("{list}&part=trail.beacon_quests"));
    settle(&mut dom, "the part after reload", |html| {
        html.contains("trail.quest")
            && html.contains("rewards.settle")
            && html.contains("part-folder")
            && html.contains("This part has a problem")
            && html.contains("could not finish a delivery")
    })
    .await;
    let mut page = mount(&owner, &format!("/parts/quests?network={network}"));
    settle(&mut page, "the page with its origin", |html| {
        html.contains("Beacon quests")
            && html.contains("This page comes from the part trail.beacon_quests.")
    })
    .await;
    drop(page);
    files.remove("part.lock");
    let manifest = String::from_utf8(files.remove("part.toml").unwrap()).unwrap();
    files.insert(
        "part.toml".into(),
        manifest.replacen("1.0.0", "1.1.0", 1).into_bytes(),
    );
    choose(&mut dom, files);
    let approve = review(&mut dom, "part-review", "Update").await;
    interact(&mut dom, &approve, None);
    settle(&mut dom, "the new version", |html| {
        html.contains("Version 1.1.0")
    })
    .await;

    let approve = review(&mut dom, "part-toggle", "Turn off").await;
    interact(&mut dom, &approve, None);
    settle(&mut dom, "the part switched off", |html| {
        html.contains("Turn on")
    })
    .await;
    assert!(!ready(&dioxus::ssr::render(&dom), "part-remove"));
    interact(&mut dom, "part-keep", Some("true"));
    let approve = review(&mut dom, "part-remove", "Remove").await;
    assert!(dioxus::ssr::render(&dom).contains("saved progress stay"));
    interact(&mut dom, &approve, None);
    settle(&mut dom, "no parts", |html| {
        html.contains("This network has no parts yet.")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn a_problem_that_is_over_goes_away_when_somebody_has_seen_it() {
    use atoll_control::settlement::failures;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    let id = "test.words";
    let manifest = r#"
format = 1
id = "test.words"
version = "1.0.0"
host = "^1"
provide = [{id="test.words_text",kind="texts",file="en.json"}]
"#;
    let files = BTreeMap::from([
        ("part.toml".into(), manifest.into()),
        ("en.json".into(), br#"{"hello":"Hello"}"#.to_vec()),
    ]);
    let bytes = atoll_part::encode_folder(&files).unwrap();
    let receipt = client.upload::<Value>("part", None, bytes).await.unwrap();
    crate::library::change(&client, "part.install", json!({"upload":receipt["upload"]}))
        .await
        .unwrap();
    let page = format!("/settings/parts?network={network}&part={id}");
    let note = |change: &dyn Fn(&mut atoll_store::WriteTx) -> atoll_store::Result<()>| {
        store.write(change).unwrap();
        mount(&owner, &page)
    };
    // This one is not over. Atoll tries it again, so there is no button.
    let mut dom = note(&|tx| failures::record(tx, network, id, 1, Some(1)));
    let html = settle(&mut dom, "the waiting delivery", |html| {
        html.contains("could not finish a delivery")
    })
    .await;
    assert!(!html.contains("part-seen"));
    drop(dom);

    let mut dom = note(&|tx| failures::lose(tx, &(network, id.to_owned())));
    let approve = review(&mut dom, "part-seen", "I have seen this").await;
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Take this away from test.words."));
    assert!(html.contains("Atoll gave up a delivery"));
    interact(&mut dom, &approve, None);
    settle(&mut dom, "only what still waits", |html| {
        html.contains("Took the problem away.")
            && html.contains("could not finish a delivery")
            && !html.contains("gave up")
            && !html.contains("part-seen")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn one_review_updates_the_provider_and_the_remaining_dependent_folder() {
    fn folder(name: &str, major: u32) -> BTreeMap<String, Vec<u8>> {
        let mut manifest = format!(
            r#"
format = 1
id = "test.{name}"
version = "{major}.0.0"
host = "^1"
provide = [{{id="test.{name}_text",kind="texts",file="en.json"}}]
"#
        );
        if name == "client" {
            manifest.push_str(&format!(
                r#"require = [{{id="test.base",version="^{major}"}}]"#
            ));
        }
        BTreeMap::from([
            ("part.toml".into(), manifest.into_bytes()),
            ("en.json".into(), br#"{"hello":"Hello"}"#.to_vec()),
        ])
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    for name in ["base", "client"] {
        let bytes = atoll_part::encode_folder(&folder(name, 1)).unwrap();
        let receipt = client.upload::<Value>("part", None, bytes).await.unwrap();
        crate::library::change(&client, "part.install", json!({"upload":receipt["upload"]}))
            .await
            .unwrap();
    }
    let mut dom = mount(
        &owner,
        &format!("/settings/parts?network={network}&part=test.base"),
    );
    settle(&mut dom, "the dependent picker", |html| {
        ready(html, "part-include")
    })
    .await;
    choose(&mut dom, folder("base", 2));
    interact(&mut dom, "part-include", None);
    interact(&mut dom, "part-include", None);
    settle(&mut dom, "two distinct pickers", |html| {
        html.contains("part-folder-1")
            && html.contains("part-folder-2")
            && !ready(html, "part-review")
    })
    .await;
    choose_at(&mut dom, "part-folder-2", folder("client", 2));
    interact(&mut dom, "part-exclude-1", None);
    let approve = review(&mut dom, "part-review", "Update").await;
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Update test.client from 1.0.0 to 2.0.0"));
    let before = client.read::<Value>("part.list", &json!({})).await.unwrap();
    assert_eq!(before.output["generation"], 2);
    interact(&mut dom, &approve, None);
    settle(&mut dom, "the upgraded provider", |html| {
        html.contains("Version 2.0.0")
    })
    .await;
    let after = client.read::<Value>("part.list", &json!({})).await.unwrap();
    assert_eq!(after.output["generation"], 3);
    let items = after.output["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item["enabled"] == true && item["version"] == "2.0.0")
    );
    server.abort();
}

async fn install_quests(client: &Client) {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let bytes = atoll_part::encode_folder(&atoll_part::read_folder(&root).unwrap()).unwrap();
    let receipt = client.upload::<Value>("part", None, bytes).await.unwrap();
    crate::library::change(client, "part.install", json!({"upload":receipt["upload"]}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_page_of_a_part_finds_one_player_by_the_beginning_of_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let client = owner.clone().with_scope(Scope::Network(network));
    let auth = Authenticator::new(store.clone());
    for (number, name) in ["Visitor", "Vision", "Grimbert"].into_iter().enumerate() {
        let subject = atoll_auth::players::Subject {
            network,
            player: format!("00000000-0000-4000-8000-00000000000{number}")
                .parse()
                .unwrap(),
        };
        let profile = atoll_types::players::Profile {
            name: name.into(),
            skin: None,
        };
        let lobby = atoll_types::players::Destination {
            proxy: atoll_types::InstanceId::generate(),
            backend: atoll_types::InstanceId::generate(),
            world: "lobby".into(),
        };
        auth.player_login(subject, profile, lobby).unwrap();
    }
    install_quests(&client).await;
    let mut dom = mount(&owner, &format!("/parts/quest_help?network={network}"));
    let field = format!("part-field-who-{}", blake3::hash(b"/player").to_hex());
    settle(&mut dom, "the empty form", |html| {
        ready(html, &field) && html.contains("Fill in Player first.")
    })
    .await;
    interact(&mut dom, &field, Some("nob"));
    settle(&mut dom, "nobody", |html| {
        html.contains("Nobody with this name has been on this network.")
    })
    .await;
    interact(&mut dom, &field, Some("Vis"));
    let html = settle(&mut dom, "both names", |html| {
        html.contains("Visitor") && html.contains("Vision")
    })
    .await;
    assert!(!html.contains("Grimbert"));
    let player = client
        .read::<Value>("player.lookup", &json!({"name":"Visitor"}))
        .await
        .unwrap()
        .output;
    let choice = format!("{field}-{}", player.as_str().unwrap());
    interact(&mut dom, &choice, None);
    // The name takes the place of the search, and the next question is open.
    settle(&mut dom, "the chosen player", |html| {
        html.contains("value=\"Visitor\"")
            && !html.contains("Vision")
            && html.contains("Fill in Quest first.")
    })
    .await;
    interact(&mut dom, &field, Some("Visi"));
    settle(&mut dom, "another choice", |html| {
        html.contains("Vision") && html.contains("Fill in Player first.")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn an_older_network_gets_the_types_for_a_list_where_it_makes_the_menu() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    // All types, but the menu as it was before it could show a list.
    let cms = atoll_kraken::Kraken::new(store.clone(), network);
    let mut version = 0;
    for mut schema in atoll_kraken::builtin::BindingCatalog::default().schemas() {
        if schema.id == "atoll.menu" {
            version = schema.version - 1;
            schema.version = version;
            schema.migrations.retain(|from, _| *from < version);
            let fields = schema.json_schema["properties"].as_object_mut().unwrap();
            fields.remove("list").unwrap();
        }
        cms.register_schema(schema).unwrap();
    }
    let make = |key: &str, schema: &str, version: u32, payload: Value| {
        let entry = cms.create(key.parse().unwrap(), schema, version, payload);
        entry.unwrap().id.to_string()
    };
    let apple = json!({"material":"minecraft:apple","display_name":[{"text":"Apple"}]});
    let apple = make("hub:apple", "atoll.item", 1, apple);
    let words = json!({"translations":{},"packaged":"Shop"});
    let pages = json!({
        "locales":{"network_default":"en","required":[]},
        "pages":[{"title":words,"rows":1,"slots":[{"index":4,"item":apple,"label":words}]}],
    });
    let shop = make("hub:shop", "atoll.menu", version, pages);
    install_quests(&owner.clone().with_scope(Scope::Network(network))).await;

    let content = crate::Route::kraken(Some(network));
    let mut types = content.clone();
    if let crate::Route::Kraken { screen, .. } = &mut types {
        *screen = Some("types".into());
    }
    let mut dom = mount(&owner, &types.to_string());
    settle(&mut dom, "the types", |html| ready(html, "kr-install")).await;
    drop(dom);
    let mut dom = mount(&owner, &content.to_string());
    settle(&mut dom, "the content", |html| ready(html, "kr-new")).await;
    interact(&mut dom, "kr-new", None);
    settle(&mut dom, "the kinds", |html| html.contains("kr-kind-menu")).await;
    interact(&mut dom, "kr-kind-menu", None);
    let html = settle(&mut dom, "the offer", |html| {
        html.contains("needs the current built-in types") && ready(html, "kr-install")
    })
    .await;
    assert!(!html.contains("for each player"));
    interact(&mut dom, "kr-install", None);
    let html = settle(&mut dom, "the list of the part", |html| {
        html.contains("Quests · for each player") && html.contains("Built-in types installed.")
    })
    .await;
    assert!(!html.contains("kr-install"));
    drop(dom);

    // A menu from before the update opens as it was.
    let page = crate::Route::content_entry(Some(network), "dev", "atoll.menu", version, &shop);
    let mut dom = mount(&owner, &page.to_string());
    let html = settle(&mut dom, "the older menu", |html| {
        html.contains("This menu is older than the lists of installed parts.")
    })
    .await;
    assert!(html.contains("ce-cell") && !html.contains("kr-shows"));
    server.abort();
}
