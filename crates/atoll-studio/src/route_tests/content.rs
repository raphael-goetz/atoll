//! Full-router checks for content. Shared fixtures live in the parent module.

use super::*;
use atoll_types::Scope;

pub(super) fn select(dom: &mut VirtualDom, id: &str, value: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedFormData, SerializedHtmlEventConverter, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = control(dom, dom.base_scope().root_node(), id)
        .unwrap_or_else(|| panic!("missing choice {id}"));
    let data = SerializedFormData::new(value.into(), vec![]);
    let event = Event::new(
        Rc::new(PlatformEventData::new(Box::new(data))) as Rc<dyn Any>,
        true,
    );
    dom.runtime().handle_event("change", event, target);
    dom.render_immediate(&mut NoOpMutations);
}

#[tokio::test]
async fn create_an_item_by_name_find_it_again_and_keep_it_unpublished() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(
        &store,
        Limits {
            requests_per_minute: 2000,
            ..Limits::default()
        },
    )
    .await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    let library = Route::kraken(Some(network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&library));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(client.clone());
    dom.rebuild_in_place();

    settle(&mut dom, "the install offer on an empty network", |html| {
        html.contains("Install built-in types")
    })
    .await;
    interact(&mut dom, "kr-install", None);
    settle(&mut dom, "the empty item collection", |html| {
        html.contains("kr-new")
            && html.contains("Nothing here yet")
            && !html.contains("More kinds")
            && html.contains("Built-in types installed.")
            && !html.contains("Install built-in types")
    })
    .await;
    interact(&mut dom, "kr-tools-trigger", None);
    settle(&mut dom, "the content tools in one menu", |html| {
        ["Versions", "Own types", "Resource pack", "Model editor"]
            .iter()
            .all(|label| html.contains(label))
    })
    .await;
    interact(&mut dom, "kr-tools-trigger", None);
    // The global palette arrives on the same form as the library button.
    let new_item = Route::new_item(network, 1).to_string();
    assert!(new_item.contains("screen=new"));
    open(
        &client,
        &new_item,
        &["New item", "Name", "Start with", "Create item"],
    )
    .await;
    interact(&mut dom, "kr-new", None);
    settle(&mut dom, "the things that can be made", |html| {
        html.contains("What do you want to make?")
            && html.contains("Block")
            && html.contains("Heads-up display")
            // These live elsewhere.
            && !html.contains("kr-kind-server_list")
            && !html.contains("kr-kind-network_settings")
    })
    .await;
    interact(&mut dom, "kr-kind-item", None);
    settle(&mut dom, "a name and starting point", |html| {
        html.contains("Start with")
            && html.contains("From the asset library")
            && html.contains("New item")
    })
    .await;
    interact(&mut dom, "kr-start", None);
    settle(&mut dom, "a correction beside the missing name", |html| {
        html.contains("Give it a name.")
    })
    .await;
    interact(&mut dom, "kr-new-name", Some("Moon sword"));
    interact(&mut dom, "kr-start", None);
    settle(&mut dom, "a saved item with an editor link", |html| {
        html.contains("Moon sword")
            && html.contains("Saved")
            && html.contains("Publish 1 change")
            && history.current_route().contains("draft=")
    })
    .await;
    assert!(!history.current_route().contains("Moon"));
    let looks = dioxus::ssr::render(&dom);
    assert!(looks.contains("Use a picture") && looks.contains("Use a model (.bbmodel or .json)"));
    interact(&mut dom, "kr-add-trigger", None);
    interact(&mut dom, "kr-add-menu-item-0", None);
    let picker = settle(
        &mut dom,
        "the empty model picker without a failed save",
        |html| html.contains("Choose a model or add one.") && html.contains("Saved"),
    )
    .await;
    assert!(!picker.contains("Save again") && !picker.contains("Still missing"));
    interact(&mut dom, "kr-base-kind", Some("minecraft:iron_sword"));
    settle(
        &mut dom,
        "the chosen sword saved in the same draft",
        |html| {
            html.contains("uses the look of the iron sword")
                && html.contains("Publish 1 change")
                && html.contains("Saved")
        },
    )
    .await;
    drop(dom);

    let changes = crate::kraken::collect(&staff, "kraken.draft.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(changes.len(), 1);
    let pin = &changes[0]["changes"][0];
    assert_eq!(pin["key"], "studio:moon_sword");
    assert_eq!(changes[0]["edit_version"], 2);
    let saved = staff
        .read::<Value>(
            "kraken.draft.entry",
            &json!({
                "draft_id":changes[0]["draft_id"],"id":pin["id"]
            }),
        )
        .await
        .unwrap()
        .output;
    assert!(saved["payload"]["model"].is_null());
    assert_eq!(saved["payload"]["material"], "minecraft:iron_sword");
    let live = staff
        .read::<Value>("kraken.environment.get", &json!({"environment":"dev"}))
        .await
        .unwrap()
        .output;
    assert!(live["active"].is_null());

    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&library));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    settle(&mut dom, "the saved item in the library", |html| {
        html.contains("Moon sword")
            && html.contains("Publish 1 change")
            && html.contains("Everything")
            && html.contains("Items and kits")
            && !html.contains("Sorted by name")
            && !html.contains("People and places")
            && html.contains("Filter")
            && !html.contains("Used in or status")
    })
    .await;
    interact(&mut dom, "kr-filter", None);
    let filtered = settle(&mut dom, "status and destination filters", |html| {
        html.contains("All states")
            && html.contains("View content in")
            && html.contains("Sorted by name")
            && html.contains("Last changed first")
    })
    .await;
    assert!(filtered.matches("Technical details").count() <= 1);
    select(&mut dom, "kr-sort", "changed");
    interact(&mut dom, "kr-filter", None);
    interact(&mut dom, "kr-find", Some("missing"));
    settle(&mut dom, "no results in this kind", |html| {
        html.contains("No matches")
    })
    .await;
    interact(&mut dom, "kr-find", Some("MOON"));
    settle(&mut dom, "a case-insensitive result", |html| {
        html.contains("Moon sword") && html.contains("Changed, not published")
    })
    .await;
    interact(&mut dom, "kr-new", None);
    interact(&mut dom, "kr-kind-item", None);
    settle(&mut dom, "a choice to copy the saved item", |html| {
        html.contains("Copy of Moon sword")
    })
    .await;
    select(&mut dom, "kr-new-kind-option-copy", "copy");
    settle(&mut dom, "the named source of the copy", |html| {
        html.contains("value=\"Copy of Moon sword\"")
    })
    .await;
    interact(&mut dom, "kr-new-name", Some("Sun sword"));
    interact(&mut dom, "kr-start", None);
    settle(
        &mut dom,
        "a copy that keeps the original base item",
        |html| {
            html.contains("Sun sword")
                && html.contains("Saved")
                && html.contains("uses the look of the iron sword")
        },
    )
    .await;
    let changes = crate::kraken::collect(&staff, "kraken.draft.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    // Both belong to the changes that this person has open, so that one can
    // lead to the other and one click publishes both.
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["edit_version"], 3);
    let mut keys = changes[0]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["key"].as_str().unwrap())
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(keys, ["studio:moon_sword", "studio:sun_sword"]);
    server.abort();
}

#[test]
fn the_content_sheet_includes_all_page_styles() {
    // Exercise the same expression that the Studio asset builder embeds.
    const SHEET: &str = include!("../kraken/style.rs");
    for region in [".k-shelf", ".ce-editor", ".kr-publication", ".k-packs"] {
        assert!(SHEET.contains(region));
    }
}

#[tokio::test]
async fn a_solo_copy_reaches_confirmation_without_a_second_submit() {
    copy_and_publish("dev", "Development").await;
}

#[tokio::test]
async fn a_copy_reaches_live_only_after_independent_review() {
    copy_and_publish("production", "Live").await;
}

async fn copy_and_publish(environment: &str, destination: &str) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server, base, _) = serve_raw(
        &store,
        Limits {
            requests_per_minute: 2000,
            ..Limits::default()
        },
    )
    .await;
    let network = sample_network(&owner, &store).await;
    let protected = environment == "production";
    let author = if protected {
        member(&owner, &store, &base, network, "admin").await
    } else {
        owner.clone()
    };
    let staff = author.clone().with_scope(Scope::Network(network));
    let publisher = owner.clone().with_scope(Scope::Network(network));
    // Build the source through the normal approval rules. It belongs to
    // version one, so only the copy should be waiting for publication.
    change(&publisher, "kraken.schema.install_builtins", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":environment,"name":"Moon sword"}),
    )
    .await;
    let source=change(&staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":0,"key":"dock:moon_sword","schema":"atoll.item","version":1,
        "payload":{"display_name":[{"text":"Moon sword"}],"material":"minecraft:iron_sword"}
    })).await;
    let submission = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft["draft_id"],"expected":1}),
    )
    .await;
    let pinned = json!({"draft_id":draft["draft_id"],"candidate":submission["candidate"]});
    if protected {
        change(&publisher, "kraken.review.approve", pinned.clone()).await;
    }
    let first = change(&publisher, "kraken.release.publish", pinned).await;

    let mut route = Route::kraken(Some(network));
    if let Route::Kraken {
        environment: place, ..
    } = &mut route
        && protected
    {
        *place = Some(environment.into());
    }
    let library = route.to_string();
    let mount = |client: &Client, path: &str| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history.clone())
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        (dom, history)
    };
    let (mut dom, history) = mount(&author, &library);
    let initial = settle(&mut dom, "the original sword in the library", |html| {
        html.contains("Moon sword") && html.contains("kr-new")
    })
    .await;
    assert!(!initial.contains("Publish 1 change"));
    interact(&mut dom, "kr-new", None);
    interact(&mut dom, "kr-kind-item", None);
    settle(&mut dom, "the one available copy", |html| {
        html.contains("Copy of Moon sword")
    })
    .await;
    select(&mut dom, "kr-new-kind-option-copy", "copy");
    interact(&mut dom, "kr-start", None);
    settle(&mut dom, "a saved copy", |html| {
        html.contains("Copy of Moon sword")
            && html.contains("Saved")
            && html.contains("Publish 1 change")
            && history.current_route().contains("draft=")
    })
    .await;
    interact(
        &mut dom,
        "kr-value2f646973706c61795f6e616d65",
        Some("Sun sword"),
    );
    settle(
        &mut dom,
        "the saved new name without a second change",
        |html| {
            html.contains("Sun sword")
                && html.contains("Saved")
                && html.contains("Publish 1 change")
                && !html.contains("Not saved yet")
        },
    )
    .await;
    interact(&mut dom, "kr-publish", None);
    let compared = |html: &str| {
        html.contains("Sun sword")
            && html.contains("What players will see")
            && html.contains("Rounds in progress keep the current version.")
            && !html.contains("Checking the changes")
            && !html.contains("Waiting for the comparison")
    };
    let review = settle(&mut dom, "the new item and its effect on players", |html| {
        compared(html)
            && html.contains(if protected {
                "Request review"
            } else {
                "Review and publish"
            })
    })
    .await;
    assert!(review.contains("Iron sword"));
    assert_eq!(review.contains("Who needs to review"), protected);
    interact(&mut dom, "kr-submit", None);
    if protected {
        let waiting = settle(&mut dom, "a separate reviewer", |html| {
            html.contains("Waiting for approval")
        })
        .await;
        assert!(!waiting.contains("kraken-release.publish"));
        let address = history.current_route();
        drop(dom);
        (dom, _) = mount(&owner, &address);
        settle(
            &mut dom,
            "the reviewed copy for a different account",
            |html| compared(html) && html.contains("kr-approve"),
        )
        .await;
        interact(&mut dom, "kr-approve", None);
        settle(&mut dom, "the approved submission", |html| {
            html.contains("kraken-release.publish") && html.contains("Publish to Live")
        })
        .await;
        interact(&mut dom, "kraken-release.publish", None);
    }
    let confirm = format!("Publish to {destination}");
    settle(&mut dom, "the final plan", |html| {
        html.contains("What will happen")
            && html.contains("Servers and proxies can switch")
            && html.contains(&confirm)
    })
    .await;
    let active = async || {
        publisher
            .read::<Value>(
                "kraken.environment.get",
                &json!({"environment":environment}),
            )
            .await
            .unwrap()
            .output["active"]
            .clone()
    };
    assert_eq!(active().await, first["release_id"]);
    super::settings::press(&mut dom, &confirm);
    let success = format!("Published version 2 to {destination}");
    settle(&mut dom, "the publication receipt", |html| {
        html.contains(&success)
    })
    .await;
    let release = publisher
        .read::<Value>("kraken.release.get", &json!({"release_id":active().await}))
        .await
        .unwrap()
        .output;
    let content = release["content"].as_object().unwrap();
    assert_eq!(content.len(), 2);
    let original = source["entry_id"].as_str().unwrap();
    assert_eq!(content[original]["revision"], 1);
    let copy = content.values().find(|row| row["id"] != original).unwrap();
    let item = publisher
        .read::<Value>(
            "kraken.entry.get",
            &json!({"id":copy["id"],"revision":copy["revision"]}),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(item["payload"]["display_name"][0]["text"], "Sun sword");
    assert_eq!(item["payload"]["material"], "minecraft:iron_sword");
    drop(dom);
    let (mut dom, _) = mount(&author, &library);
    let live = settle(&mut dom, "both swords in the published library", |html| {
        html.contains("Moon sword") && html.contains("Sun sword")
    })
    .await;
    assert!(!live.contains("Publish 1 change") && !live.contains("Changed, not published"));
    server.abort();
}

#[tokio::test]
async fn the_library_search_and_kit_never_draw_an_item_key_as_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Equipment"}),
    )
    .await;
    let item = change(
        &staff,
        "kraken.draft.add",
        json!({"draft_id":draft["draft_id"],"expected":0,
            "key":"studio:game_menu_2","schema":"atoll.item","version":1,
            "payload":{"display_name":[{"text":"Game menu"}],"material":"minecraft:paper"}
        }),
    )
    .await;
    let kit = change(
        &staff,
        "kraken.draft.add",
        json!({"draft_id":draft["draft_id"],"expected":1,
            "key":"studio:starter","schema":"atoll.kit","version":1,
            "payload":{"inventory_slots":9,"entries":[{"id":"kitentry_01J00000000000000000000001",
                "item":item["entry_id"],"slot":0,"quantity":3}]}
        }),
    )
    .await;
    let mount = |path: String| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        dom
    };
    let mut dom = mount(Route::kraken(Some(network)).to_string());
    settle(&mut dom, "the content search", |html| {
        assert!(!html.contains("Game menu 2"));
        html.contains("kr-find")
    })
    .await;
    interact(&mut dom, "kr-find", Some("menu"));
    settle(&mut dom, "the named item", |html| {
        assert!(!html.contains("Game menu 2") && !html.contains("No matches"));
        html.contains(">Game menu<")
    })
    .await;
    drop(dom);
    let mut dom = mount(format!(
        "/operations/kraken?network={network}&screen=entry&entry={}&draft={}",
        kit["entry_id"].as_str().unwrap(),
        draft["draft_id"].as_str().unwrap()
    ));
    settle(&mut dom, "the item in the kit", |html| {
        assert!(!html.contains("Game menu 2"));
        html.split_once("aria-label=\"Items in this kit\"")
            .is_some_and(|(_, table)| {
                table
                    .split_once("</table>")
                    .unwrap()
                    .0
                    .contains("Game menu × 3")
            })
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn searching_for_a_generated_stack_opens_the_kit_and_its_item_links() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Equipment"}),
    )
    .await;
    let item = change(&staff,"kraken.draft.add",json!({"draft_id":draft["draft_id"],"expected":0,
        "key":"games:manor/item/amethyst_shard","schema":"atoll.item","version":1,
        "payload":{"display_name":[{"text":"Amethyst shard"}],"material":"minecraft:amethyst_shard"}
    })).await;
    let kit = change(
        &staff,
        "kraken.draft.add",
        json!({"draft_id":draft["draft_id"],"expected":1,
            "key":"games:manor/kit/ghost","schema":"atoll.kit","version":1,
            "payload":{"inventory_slots":9,"entries":[{"id":"kitentry_01J00000000000000000000001",
                "item":item["entry_id"],"slot":0,"quantity":3}]}
        }),
    )
    .await;
    let path = Route::kraken(Some(network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the kit instead of an item card", |html| {
        html.contains("Ghost kit") && html.contains("1 thing")
    })
    .await;
    assert!(!html.contains("k-initial"));
    interact(&mut dom, "kr-find", Some("amethyst shard"));
    let html = settle(&mut dom, "the kit as a search result", |html| {
        html.contains("Ghost kit") && html.contains("amethyst shard")
    })
    .await;
    let kit_id = kit["entry_id"].as_str().unwrap();
    let item_id = item["entry_id"].as_str().unwrap();
    assert!(html.contains(&format!("entry={kit_id}")));
    let draft = draft["draft_id"].as_str().unwrap();
    let path =
        format!("/operations/kraken?network={network}&screen=entry&entry={kit_id}&draft={draft}");
    open(
        &client,
        &path,
        &[
            "Items in this kit",
            "Amethyst shard",
            "× 3",
            "Slot 1",
            &format!("entry={item_id}"),
        ],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn a_sound_links_to_its_unpublished_placement_in_the_same_environment() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Pier"}),
    )
    .await;
    let sound = change(&staff,"kraken.draft.add",json!({"draft_id":draft["draft_id"],"expected":0,
        "key":"harbor:sound/waves","schema":"atoll.sound","version":1,
        "payload":{"subtitle":"Waves","variants":[{"volume":0.5,"source":{"kind":"file",
            "stream":true,"attenuation_distance":32,"asset":{"path":"harbor:sounds/waves.ogg","hash":"a".repeat(64)}}}]}
    })).await;
    let placed = change(&staff,"kraken.draft.add",json!({"draft_id":draft["draft_id"],"expected":1,
        "key":"harbor:old_pier","schema":"atoll.sound_emitter","version":2,
        "payload":{"sound":sound["entry_id"],"place":{"kind":"map","map":"harbor"},"channel":"ambient","chance":0.5,
            "area":{"kind":"point","position":[8.5,64,8.5],"radius":24}}
    })).await;
    let sound = sound["entry_id"].as_str().unwrap();
    let placed = placed["entry_id"].as_str().unwrap();
    let draft = draft["draft_id"].as_str().unwrap();
    let path =
        format!("/operations/kraken?network={network}&screen=entry&entry={sound}&draft={draft}");
    open(
        &client,
        &path,
        &[
            "Where it plays",
            "Old pier",
            &format!("entry={placed}"),
            &format!("draft={draft}"),
        ],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn choosing_a_game_next_to_search_hides_other_items_and_repeated_place_names() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Tools"}),
    )
    .await;
    for (expected, game, name) in [(0, "harbor", "Brass compass"), (1, "manor", "Silver key")] {
        change(
            &staff,
            "kraken.draft.add",
            json!({"draft_id":draft["draft_id"],"expected":expected,
                "key":format!("games:{game}/tool"),"schema":"atoll.item","version":1,
                "payload":{"display_name":[{"text":name}],"material":"minecraft:paper"}
            }),
        )
        .await;
    }
    let route = Route::kraken(Some(network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&route));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let all = settle(&mut dom, "the game choice beside both items", |html| {
        html.contains("All games") && html.contains("Brass compass") && html.contains("Silver key")
    })
    .await;
    assert!(!all.contains("Sorted by name"));
    select(&mut dom, "kr-game", "harbor");
    let one = settle(&mut dom, "the chosen game only", |html| {
        html.contains("Brass compass") && !html.contains("Silver key")
    })
    .await;
    assert!(one.contains("Changed, not published"));
    assert!(!one.contains("Harbor · Changed"));
    select(&mut dom, "kr-game", "");
    settle(&mut dom, "both games again", |html| {
        html.contains("Silver key") && html.contains("Brass compass")
    })
    .await;
    interact(&mut dom, "kr-find", Some("compass"));
    interact(&mut dom, "kr-new", None);
    interact(&mut dom, "kr-kind-item", None);
    interact(&mut dom, "kr-new-name", Some("Deep sea compass"));
    server.abort();
    let _ = server.await;
    interact(&mut dom, "kr-tools-trigger", None);
    interact(&mut dom, "kr-tools-menu-item-5", None);
    let retained = settle(
        &mut dom,
        "the last good catalog after a failed refresh",
        |html| html.contains("Couldn’t refresh"),
    )
    .await;
    assert!(retained.contains("Deep sea compass") && retained.contains("Brass compass"));
    assert!(!retained.contains("Silver key"));
}

#[tokio::test]
async fn the_form_of_an_entry_names_the_part_that_its_fields_come_from() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    let part = r#"
format = 1
id = "test.doors"
version = "1.0.0"
host = "^1"
provide = [{id="test.door",kind="type",file="door.json"}]
"#;
    let door = json!({"version":1,"json_schema":{"type":"object","required":["word"],
        "properties":{"word":{"type":"string","description":"The word that opens this door."}}}});
    let files = std::collections::BTreeMap::from([
        ("part.toml".to_owned(), part.as_bytes().to_vec()),
        ("door.json".to_owned(), door.to_string().into_bytes()),
    ]);
    let bytes = atoll_part::encode_folder(&files).unwrap();
    let receipt = staff.upload::<Value>("part", None, bytes).await.unwrap();
    let input = json!({"upload":receipt["upload"]});
    crate::library::change(&staff, "part.install", input)
        .await
        .unwrap();
    let entry = atoll_kraken::Kraken::new(store.clone(), network)
        .create(
            "hub:door".parse().unwrap(),
            "test.door",
            1,
            json!({"word":"open"}),
        )
        .unwrap();
    let page = Route::content_entry(Some(network), "dev", "test.door", 1, &entry.id.to_string());
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(page.to_string()));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the door and its origin", |html| {
        html.contains("The word that opens this door.")
            && html.contains("These fields come from the part test.doors.")
    })
    .await;
    server.abort();
}
