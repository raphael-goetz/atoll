//! Full-router checks for content. Shared fixtures live in the parent module.

use super::*;
use atoll_types::Scope;

fn select(dom: &mut VirtualDom, id: &str, value: &str) {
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
    settle(&mut dom, "a name and starting point", |html| {
        html.contains("Start with")
            && html.contains("From the asset library")
            && html.contains("New item")
            && html.contains("Block")
            && html.contains("Heads-up display")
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
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .any(|r| r["changes"][0]["key"] == "studio:moon_sword" && r["edit_version"] == 2)
    );
    assert!(
        changes
            .iter()
            .any(|r| r["changes"][0]["key"] == "studio:sun_sword" && r["edit_version"] == 1)
    );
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
