//! Exercise the public steps through the router and a real template catalog.
use super::*;
use atoll_ops::games::{GameLab, GuestManifest, Lab, Progress, Runtime, Template, Trial};
use atoll_types::ApiError;

mod update;

// Use the real registry, storage and game operations. No game worker is
// started, so a successful automatic test must be visible as a queued job.
struct Templates(atoll_store::BlobId);

impl GameLab for Templates {
    fn runtime(&self) -> Runtime {
        Runtime {
            pin: self.0,
            version: "studio-test".into(),
        }
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        Ok(template.name().as_bytes().to_vec())
    }

    fn check(&self, _: &GuestManifest, _: Vec<u8>) -> Result<Vec<String>, ApiError> {
        Ok(vec![])
    }

    fn start(&self, _: OperationId, _: Trial) -> Result<(), ApiError> {
        unreachable!("this fixture has no worker")
    }

    fn poll(&self, _: OperationId) -> Option<Progress> {
        None
    }
    fn cancel(&self, _: OperationId) {}
}

pub(super) async fn with_templates(store: &Store) -> (Client, tokio::task::JoinHandle<()>) {
    let lab = Templates(store.blobs().put(b"studio test runtime").unwrap());
    let (client, server, _) = with_lab(store, Lab(std::sync::Arc::new(lab))).await;
    (client, server)
}

async fn with_lab(store: &Store, lab: Lab) -> (Client, tokio::task::JoinHandle<()>, String) {
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let session = auth.login("owner", &password, "fixture").unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(base.clone())
        .with_authenticator(auth)
        .with_games(lab);
    let service = api
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let client = Client::new(&base).unwrap().cookie(session.token);
    (client, server, base)
}

/// Find the mounted button or link by its title, destination or card text.
fn action(dom: &VirtualDom, title: &str) -> ElementId {
    fn find(
        dom: &VirtualDom,
        node: &VNode,
        title: &str,
        parent: Option<ElementId>,
    ) -> Option<ElementId> {
        let button = node
            .dynamic_attrs
            .iter()
            .enumerate()
            .find_map(|(i, attrs)| {
                if attrs.iter().any(|a| a.name == "onclick") {
                    node.mounted_dynamic_attribute(i, dom)
                } else {
                    None
                }
            })
            .or(parent);
        for attrs in node.dynamic_attrs.iter() {
            if attrs.iter().any(|a| {
                matches!(a.name, "title" | "href")
                    && matches!(&a.value,AttributeValue::Text(v) if v==title)
            }) {
                return button;
            }
        }
        node.dynamic_nodes
            .iter()
            .enumerate()
            .find_map(|(i, child)| match child {
                DynamicNode::Component(c) => find(
                    dom,
                    c.mounted_scope(i, node, dom)?.try_root_node()?,
                    title,
                    button,
                ),
                DynamicNode::Fragment(children) => children
                    .iter()
                    .find_map(|child| find(dom, child, title, button)),
                DynamicNode::Text(text) if text.value == title => button,
                _ => None,
            })
    }
    find(dom, dom.base_scope().root_node(), title, None)
        .unwrap_or_else(|| panic!("missing {title}"))
}

fn press(dom: &mut VirtualDom, title: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    let id = action(dom, title);
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    dom.runtime()
        .handle_event("click", Event::new(Rc::new(data) as Rc<dyn Any>, true), id);
    dom.render_immediate(&mut NoOpMutations);
}

/// Dispatch only a keyboard event, with no synthetic click afterwards.
fn enter(dom: &mut VirtualDom, title: &str) {
    use dioxus_html::{
        Code, Location, Modifiers, PlatformEventData, SerializedHtmlEventConverter,
        SerializedKeyboardData, set_event_converter,
    };
    let id = action(dom, title);
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let data = SerializedKeyboardData::new(
        Key::Enter,
        Code::Enter,
        Location::Standard,
        false,
        Modifiers::empty(),
        false,
    );
    let event = Event::new(
        Rc::new(PlatformEventData::new(Box::new(data))) as Rc<dyn Any>,
        true,
    );
    dom.runtime().handle_event("keydown", event, id);
    dom.render_immediate(&mut NoOpMutations);
}

#[tokio::test]
async fn the_gallery_leads_to_three_decisions_and_keeps_the_name_when_going_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = with_templates(&store).await;
    let network = change(
        &client,
        "network.create",
        json!({
            "name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let path = Route::games(Some(network), None).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the empty gallery with templates ready", |html| {
        html.contains("make your first game")
            && html
                .split('<')
                .filter_map(|s| s.split_once('>'))
                .any(|(tag, _)| tag.contains("id=\"game-new\"") && !tag.contains("disabled"))
    })
    .await;
    assert!(!html.contains("game-name") && !html.contains("game-key"));
    interact(&mut dom, "game-new", None);
    let html = settle(&mut dom, "the template choices", |html| {
        html.contains("Step 1 of 3")
    })
    .await;
    for choice in ["1 to 16 players", "2 to 16 players"] {
        assert!(html.contains(choice), "missing {choice}");
    }
    let choices = html.split("ui-choice\"").skip(1).map(|choice| {
        let (button, rest) = choice.split_once("<strong>").unwrap();
        let title = rest.split('<').next().unwrap();
        (title, button.contains("aria-pressed=\"true\""))
    });
    assert_eq!(
        choices.collect::<Vec<_>>(),
        [
            ("Parkour", true),
            ("Capture", false),
            ("Ring", false),
            ("Ghost House", false),
        ]
    );
    press(&mut dom, "Ghost House");
    press(&mut dom, "Next: name it");
    settle(&mut dom, "the name step", |html| {
        html.contains("Step 2 of 3")
    })
    .await;
    interact(&mut dom, "game-name", Some("Night Watch"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("More options") && html.contains("night-watch"));
    press(&mut dom, "Next: who plays");
    interact(&mut dom, "game-needed", Some("8"));
    interact(&mut dom, "game-places", Some("7"));
    press(&mut dom, "Make the game");
    assert!(dioxus::ssr::render(&dom).contains("no more than the number of places"));
    press(&mut dom, "Back");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Step 2 of 3") && html.contains("Night Watch"));
    press(&mut dom, "Next: who plays");
    interact(&mut dom, "game-needed", Some("2"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("bots play it privately") && html.contains("until you open it"));
    assert!(html.contains("Night Watch") && !html.contains("pier · Development"));
    let scoped = client.clone().with_scope(Scope::Network(network));
    assert_eq!(
        scoped
            .read::<Value>("game.list", &json!({}))
            .await
            .unwrap()
            .output,
        json!([])
    );
    press(&mut dom, "Make the game");
    // Applying a scaffold stages a world and validates its entries before
    // the separate test can be admitted. Allow for a slow two-core host.
    let result = timeout(Duration::from_secs(60), async {
        loop {
            let html = dioxus::ssr::render(&dom);
            if html.contains("Waiting for a test server") && html.contains("Tested by bots") {
                break html;
            }
            if html.contains("games-error")
                || html.contains("Check the test again")
                || html.contains("Game unavailable")
                || html.contains("Check the report here")
            {
                break html;
            }
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await;
    let html = result.unwrap_or_else(|_| dioxus::ssr::render(&dom));
    if !html.contains("Waiting for a test server") {
        let visible = html
            .rsplit("<main")
            .next()
            .unwrap_or_default()
            .split("</main>")
            .next()
            .unwrap_or_default()
            .split("<pre")
            .next()
            .unwrap_or_default()
            .split('<')
            .filter_map(|s| s.split_once('>').map(|(_, text)| text.trim()))
            .filter(|text| !text.is_empty())
            .take(55)
            .collect::<Vec<_>>();
        panic!("creation did not reach the queued test: {visible:?}");
    }
    assert_control_references(&html);
    assert!(html.contains("Night Watch") && html.contains("Tested by bots"));
    for label in [
        "Made",
        "Published",
        "Open to players",
        "Overview",
        "Rules",
        "Last rounds",
        "Versions",
    ] {
        assert!(html.contains(label), "{label}");
    }
    let tabs = html
        .split_once("class=\"ui-page-tabs\"")
        .unwrap()
        .1
        .split_once("</nav>")
        .unwrap()
        .0;
    assert!(!tabs.contains("tab=map") && !tabs.contains("tab=rounds"));
    let path_for = |tab: &str| {
        Route::Game {
            network: Some(network.to_string()),
            game_key: "night-watch".parse().unwrap(),
            tab: Some(tab.into()),
        }
        .to_string()
    };
    for (tab, ready) in [
        ("map", "Open map"),
        ("rounds", "No player rounds yet"),
        ("versions", "For players"),
    ] {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path_for(tab)));
        let mut page = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        page.rebuild_in_place();
        let html = settle(&mut page, ready, |html| html.contains(ready)).await;
        assert!(html.contains("Night Watch") && html.contains("game-more-trigger"));
        let trigger = html
            .split_once("id=\"game-more-trigger\"")
            .unwrap()
            .1
            .split_once("</button>")
            .unwrap()
            .0;
        assert!(html.contains("More actions for Night Watch"));
        assert_eq!(trigger.matches("<svg").count(), 1);
        assert!(!trigger.contains("ui-btn-text"));
        assert!(!html.contains(">Change rules<"));
        if tab == "map" {
            assert!(!html.contains("No spawn or marker problems reported"));
            assert!(html.contains("The picture of this map is being made."));
            assert!(!html.contains("0 0 64 34"));
            assert!(html.contains("Last rounds"));
        } else if tab == "rounds" {
            assert!(
                html.contains("All rounds") && html.contains("Show rounds in your private copy")
            );
            interact(&mut page, "game-more-rounds", None);
            assert!(dioxus::ssr::render(&page).contains("Last rounds"));
        } else if tab == "versions" {
            assert!(html.contains("Test with bots"));
            assert!(!html.contains("Tested by bots"));
            assert!(html.contains("Your private copy") && html.contains("Try it yourself"));
            assert!(!html.contains("Deploy to development"));
            interact(&mut page, "game-more-trigger", None);
            let menu = dioxus::ssr::render(&page);
            assert!(menu.contains("game-more-menu") && menu.contains(">Try it yourself<"));
            assert!(!menu.contains(">Close for players<"));
        }
    }
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut gallery = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    gallery.rebuild_in_place();
    let html = settle(&mut gallery, "the new game card and its picture", |html| {
        let Some((_, gallery)) = html.split_once("class=\"games-gallery\"") else {
            return false;
        };
        let card = gallery.split_once("</article>").unwrap().0;
        assert_eq!(card.matches("class=\"ui-thing-picture\"").count(), 1);
        assert_eq!(card.matches("class=\"games-card-state\"").count(), 1);
        assert_eq!(card.contains("Night Watch"), card.contains("Not open yet"));
        card.contains("Night Watch") && card.contains("map-picture")
    })
    .await;
    let card = html
        .split_once("<article")
        .unwrap()
        .1
        .split_once("</article>")
        .unwrap()
        .0;
    assert!(card.contains("href=\"/games/night-watch") && card.contains("Night Watch"));
    assert!(card.contains("<h2") && !card.contains("<h3"));
    assert!(!card.contains("<button"));
    assert!(card.contains("data-fade=\"true\""));
    let sheet: &str = include!("../games/style.rs");
    assert!(sheet.contains("animation:ui-show-loading var(--motion-base)"));
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path_for("rules")));
    let mut editor = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    editor.rebuild_in_place();
    let html = settle(&mut editor, "the saved rules", |html| {
        html.contains("More rules")
    })
    .await;
    assert!(!html.contains("Unsaved changes"));
    assert!(!html.contains("Tested by bots"));
    let (main_rules, _) = html.split_once("More rules").unwrap();
    assert!(main_rules.contains("How long") && !html.contains("id=\"game-name\""));
    assert!(html.contains("Atoll decides") && !html.contains("Ghosts (0 picks"));
    assert!(html.contains("Keys per haunted player") && html.contains("Darkness"));
    assert!(html.contains("game-values-numbers-night_minutes"));
    assert!(!html.contains("Where keys start"));
    interact(
        &mut editor,
        "game-values-numbers-hide_seconds",
        Some("1 min 0 s"),
    );
    let changed = dioxus::ssr::render(&editor);
    assert_control_references(&changed);
    assert!(changed.contains("Unsaved changes") && changed.contains("Default is 20 s"));
    assert!(!changed.contains("id=\"game-test\""));
    interact(
        &mut editor,
        "game-values-numbers-hide_seconds-default",
        None,
    );
    assert!(!dioxus::ssr::render(&editor).contains("Unsaved changes"));
    // Ghost House already uses the map's light. Re-selecting it isn't an edit.
    interact(&mut editor, "game-light-kind", Some("map"));
    assert!(!dioxus::ssr::render(&editor).contains("Unsaved changes"));
    interact(&mut editor, "game-light-kind", Some("bright"));
    assert!(dioxus::ssr::render(&editor).contains("Unsaved changes"));
    interact(&mut editor, "game-reset", None);
    assert!(!dioxus::ssr::render(&editor).contains("Unsaved changes"));
    interact(&mut editor, "game-seed", Some("invalid"));
    update::leave(&mut editor, "game-seed");
    let html = dioxus::ssr::render(&editor);
    assert!(html.contains("1 rule needs a look"));
    assert_eq!(html.matches("Use a whole number").count(), 1);
    server.abort();
}

#[tokio::test]
async fn new_game_checks_the_chosen_branch_in_a_narrow_keyboard_form() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = with_templates(&store).await;
    let network = change(
        &client,
        "network.create",
        json!({
            "name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = client.clone().with_scope(Scope::Network(network));
    use atoll_store::Storage;
    use atoll_world::{Cuboid, MapStore, Platform};
    let maps = MapStore::new(store.clone());
    let world = maps
        .stage_platform(&Platform {
            blocks: vec![Cuboid {
                min: [-1, 63, -1],
                max: [13, 63, 21],
                block: "minecraft:stone",
            }],
            spawn: [0, 64, 0],
            metadata: Default::default(),
        })
        .unwrap();
    let map = store
        .write(|tx| {
            Ok(maps.create(
                tx,
                &format!("network:{network}"),
                "Night hall",
                None,
                &world,
            )?)
        })
        .unwrap();
    let map = json!({"id":map.id});
    change(
        &scoped,
        "map.branch",
        json!({"map":map["id"],"branch":"main","name":"unfinished"}),
    )
    .await;
    let branch = json!({"map":map["id"],"branch":"main"});
    let mut edit = scoped
        .read::<Value>("map.metadata", &branch)
        .await
        .unwrap()
        .output;
    edit["map"] = map["id"].clone();
    edit["branch"] = json!("main");
    let metadata = &mut edit["metadata"];
    metadata["players"]["max"] = json!(5);
    let point = |x: i32, z: i32| json!({"dimension":"minecraft:overworld","xyz":[x,64,z]});
    for (group, count, z) in [("haunted", 4, 1), ("ghost", 3, 20)] {
        for i in 1..=count {
            metadata["spawns"][format!("{group}_{i}")] =
                json!({"position":point(i,z),"purpose":"start","yaw":0,"pitch":0});
        }
    }
    for i in 1..=12 {
        let id = format!("lock_{i}");
        metadata["objectives"][&id] = json!({"position":point(i,4),"kind":"lock"});
        metadata["markers"][&id] =
            json!({"position":point(i,3),"label":"Stand here","public":false});
    }
    metadata["objectives"]["lamp_1"] = json!({"position":point(1,8),"kind":"lamp"});
    let saved = change(&scoped, "map.metadata.update", edit.clone()).await;

    let path = Route::games(Some(network), None).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(|| rsx! { div { width:"390px", App {} } })
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    settle(&mut dom, "the New game button", |html| {
        html.split('<')
            .any(|tag| tag.contains("id=\"game-new\"") && !tag.contains("disabled"))
    })
    .await;
    interact(&mut dom, "game-new", None);
    // The gallery accepts the first press while the catalog is still loading.
    settle(&mut dom, "the template choices", |html| {
        html.contains("Step 1 of 3")
    })
    .await;
    press(&mut dom, "Next: name it");
    assert!(!dioxus::ssr::render(&dom).contains("Which map?"));
    press(&mut dom, "Back");
    press(&mut dom, "Ghost House");
    press(&mut dom, "Next: name it");
    let html = dioxus::ssr::render(&dom);
    let picker = html.split_once("Which map?").unwrap().1;
    assert!(picker.contains("games-choices") && picker.contains("Template map"));
    // Both choices stay in the natural tab order.
    let buttons: Vec<_> = picker
        .split("<button ")
        .skip(1)
        .take(2)
        .map(|s| s.split_once('>').unwrap().0)
        .collect();
    assert_eq!(buttons.len(), 2);
    for button in &buttons {
        assert!(button.contains("type=\"button\"") && !button.contains("disabled"));
    }
    assert!(buttons[0].contains("aria-pressed=\"true\""));
    assert!(buttons[1].contains("aria-pressed=\"false\""));
    enter(&mut dom, "One of my maps");
    let html = settle(&mut dom, "both map previews", |html| {
        html.contains("Places complete") && html.contains("Places incomplete")
    })
    .await;
    assert_eq!(html.matches("map-thumb-").count(), 2);
    enter(&mut dom, "Night hall · unfinished");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("12 key blocks") && html.contains("1 lamp"));
    enter(&mut dom, "Night hall");
    // A different editor saves the same branch. The refreshed card is
    // still complete, but the next step requires a deliberate new choice.
    edit["revision"] = saved["revision"].clone();
    edit["metadata"]["players"]["max"] = json!(4);
    change(&scoped, "map.metadata.update", edit).await;
    press(&mut dom, "Refresh maps");
    settle(
        &mut dom,
        "a request to choose the changed map again",
        |html| html.contains("Choose a map again") && html.contains("Up to 4 players"),
    )
    .await;
    press(&mut dom, "Next: who plays");
    assert!(dioxus::ssr::render(&dom).contains("Step 2 of 3"));
    enter(&mut dom, "Night hall");
    press(&mut dom, "Next: who plays");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Night hall") && html.contains("Up to 4"));
    press(&mut dom, "Back");
    enter(&mut dom, "Template map");
    press(&mut dom, "Next: who plays");
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("Night hall") && html.contains("Up to 16"));
    press(&mut dom, "Back");
    press_key(&mut dom, "game-name", Key::Escape);
    assert!(!dioxus::ssr::render(&dom).contains("Which map?"));
    server.abort();
}

#[tokio::test]
async fn the_rules_offer_a_newer_map_and_wait_for_an_explicit_save() {
    use atoll_world::{MapStore, manor};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = with_templates(&store).await;
    let network = change(
        &client,
        "network.create",
        json!({
            "name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = client.clone().with_scope(Scope::Network(network));
    let maps = MapStore::new(store.clone());
    let mut platform = manor::generate(1);
    for place in Template::GhostHouse.map_places() {
        let prefix = format!("{}_", place.name);
        let keep = |id: &str| {
            !id.strip_prefix(&prefix)
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| n > place.max)
        };
        platform.metadata.objectives.retain(|id, _| keep(id));
        platform.metadata.markers.retain(|id, _| keep(id));
    }
    let world = maps.stage_platform(&platform).unwrap();
    let map = store
        .write(|tx| {
            Ok(maps.create(
                tx,
                &format!("network:{network}"),
                "Lantern wing",
                None,
                &world,
            )?)
        })
        .unwrap();
    let key = json!({"key":"lantern"});
    change(
        &scoped,
        "game.scaffold",
        json!({"key":"lantern","name":"Lantern","template":"ghost-house",
        "map":{"map":map.id,"branch":"main"}}),
    )
    .await;
    platform.metadata.markers.get_mut("lock_1").unwrap().label = "Study".into();
    let newer = change(
        &scoped,
        "map.metadata.update",
        json!({
            "map":map.id,"branch":"main","revision":world.id(),"metadata":platform.metadata
        }),
    )
    .await;
    let path = Route::Game {
        network: Some(network.to_string()),
        game_key: "lantern".parse().unwrap(),
        tab: Some("rules".into()),
    }
    .to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(|| rsx! {div {width:"390px",App {}}})
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let html = settle_within(60, &mut dom, "the newer map", |html| {
        html.contains("Use newer version")
    })
    .await;
    assert!(!html.contains("Unsaved changes"));
    press(&mut dom, "Lantern wing");
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Unsaved changes"));
    press(&mut dom, "Keep the saved version");
    assert!(!dioxus::ssr::render(&dom).contains("Unsaved changes"));
    press(&mut dom, "Template map");
    assert!(dioxus::ssr::render(&dom).contains("Unsaved changes"));
    interact(&mut dom, "game-reset", None);
    settle_within(60, &mut dom, "the original selection", |html| {
        html.contains("Use newer version")
    })
    .await;
    let saved = scoped.read::<Value>("game.get", &key).await.unwrap().output;
    assert_eq!(saved["source_map"]["revision"], json!(world.id()));
    press(&mut dom, "Lantern wing");
    loop {
        interact(&mut dom, "game-save", None);
        if !dioxus::ssr::render(&dom).contains("Reconnect and check") {
            break;
        }
        timeout(Duration::from_secs(60), dom.wait_for_work())
            .await
            .unwrap();
        dom.render_immediate(&mut NoOpMutations);
    }
    settle_within(90, &mut dom, "the chosen version", |html| {
        html.contains("Lantern wing")
            && !html.contains("Unsaved changes")
            && !html.contains("Use newer version")
    })
    .await;
    let saved = scoped.read::<Value>("game.get", &key).await.unwrap().output;
    assert_eq!(saved["source_map"]["revision"], newer["revision"]);
    assert_eq!(saved["source_map"]["newer"], false);
    server.abort();
}
