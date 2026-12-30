//! Full-router checks for maps. Shared fixtures live in the parent module.
use super::*;

#[tokio::test]
async fn choosing_a_template_does_not_create_a_map_without_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path("/maps"));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the New map button", |html| {
        ready(html, "new-map")
    })
    .await;
    interact(&mut dom, "new-map", None);
    let choices = settle(&mut dom, "the map sources after one press", |html| {
        html.contains("Upload a world")
    })
    .await;
    assert!(choices.contains("Start from a template") && choices.contains("Upload a world"));
    assert!(!choices.contains("Copy a map"));
    interact(&mut dom, "new-map-template-start", None);
    interact(&mut dom, "new-map-name", Some("Quiet terrain"));
    interact(&mut dom, "new-map-review", None);
    settle(&mut dom, "the template review", |html| {
        html.contains("What will happen")
            && html.contains("Create Quiet terrain")
            && html.contains("Cancel")
    })
    .await;
    let maps = crate::control::list::<Value>(&owner, "map.list", json!({"include_archived":true}))
        .await
        .unwrap();
    assert!(maps.is_empty());
    super::settings::press(&mut dom, "Create Quiet terrain");
    let html = settle(&mut dom, "the new map card", |html| {
        html.contains("Quiet terrain")
            && html.contains("href=\"/maps/")
            && !html.contains("What will happen")
    })
    .await;
    assert!(html.split("<h2>").skip(1).any(|heading| {
        heading
            .split_once("</h2>")
            .is_some_and(|(title, _)| title.contains("Quiet terrain"))
    }));
    let maps = crate::control::list::<Value>(&owner, "map.list", json!({"include_archived":true}))
        .await
        .unwrap();
    assert_eq!(maps.len(), 1);
    assert_eq!(maps[0]["name"], "Quiet terrain");
    interact(&mut dom, "new-map", None);
    assert!(dioxus::ssr::render(&dom).contains("Copy a map"));
    server.abort();
}
