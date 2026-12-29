//! Author and publish real Kraken documents through the mounted controls.
use super::*;
use dioxus::prelude::Key;

#[tokio::test]
async fn chest_edits_keep_the_item_and_action_in_a_single_draft() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "menu", "Pick a world").await;
    assert_control_references(&html);
    assert!(html.contains("Row 2, cell 5") && html.contains("Players open it with"));
    assert!(!html.contains("Zero-based") && !html.contains("Opened by"));
    assert_eq!(html.matches("class=\"ce-cell\"").count(), 27);
    select(&mut dom, "kr-rows", "1");
    assert!(dioxus::ssr::render(&dom).contains("kr-cell-13"));
    interact(&mut dom, "kr-cell-13", None);
    interact(&mut dom, &at("/pages/0/slots/0/label"), Some("Survival"));
    select(
        &mut dom,
        &format!("{}-kind", at("/pages/0/slots/0/action")),
        "transfer",
    );
    let server = desk.survival["id"].as_str().unwrap();
    settle(&mut dom, "server choices", |html| {
        html.contains("Where to") && html.contains("Lobby")
    })
    .await;
    select(&mut dom, &at("/pages/0/slots/0/action/route"), server);
    saved(&mut dom, "the route and icon", |html| {
        html.contains("Publish 3 changes")
    })
    .await;

    interact(&mut dom, "kr-copy-cell", None);
    press_key(&mut dom, "kr-cell-13", Key::ArrowRight);
    interact(&mut dom, "kr-cell-14", None);
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-8", None);
    press_key(&mut dom, "kr-cell-8", Key::Escape);
    assert!(dioxus::ssr::render(&dom).contains("Page title"));
    interact(&mut dom, "kr-add-opener", None);
    interact(&mut dom, "kr-opener-pick-0", None);
    saved(&mut dom, "the copied action and opener", |html| {
        html.contains("inventory") && html.contains("Publish 3 changes")
    })
    .await;
    let item = desk.made("atoll.item").await;
    let menu = desk.made("atoll.menu").await;
    assert_eq!(menu["payload"]["opened_by"], json!([item["id"]]));
    let page = &menu["payload"]["pages"][0];
    assert_eq!(page["rows"], 3);
    let mut expected = page["slots"][0].clone();
    assert_eq!(expected["index"], 13);
    assert_eq!(expected["label"]["packaged"], "Survival");
    assert_eq!(expected["item"], item["id"]);
    assert_eq!(expected["action"]["kind"], "transfer");
    expected["index"] = json!(8);
    assert_eq!(page["slots"][1], expected);

    press_key(&mut dom, "kr-cell-8", Key::Delete);
    interact(&mut dom, "kr-add-page", None);
    interact(&mut dom, "kr-page-item-pick-0", None);
    interact(&mut dom, &at("/pages/1/title"), Some("Extras"));
    saved(&mut dom, "the second tab", |html| {
        html.contains("Extras") && html.contains("kr-pages-tab-1")
    })
    .await;
    let menu = desk.made("atoll.menu").await;
    assert_eq!(
        menu["payload"]["pages"][0]["slots"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(menu["payload"]["pages"][1]["title"]["packaged"], "Extras");
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_new_guide_opens_the_chosen_menu_without_a_pasted_id() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    create(&mut dom, &history, "menu", "Worlds").await;
    interact(&mut dom, "kr-add-npc", None);
    interact(&mut dom, "kr-opener-new", None);
    interact(&mut dom, "kr-opener-new-name", Some("Guide"));
    interact(&mut dom, "kr-opener-make", None);
    saved(&mut dom, "the guide and the menu", |html| {
        html.contains("Which menu") && html.contains("Publish 3 changes")
    })
    .await;
    interact(&mut dom, &format!("{}-add", at("/placements")), None);
    settle(&mut dom, "the lobby", |html| {
        html.contains("Lobby") && html.contains(&at("/placements/0/place"))
    })
    .await;
    let template = desk.lobby["template_id"].as_str().unwrap();
    select(
        &mut dom,
        &at("/placements/0/place"),
        &format!("template:{template}"),
    );
    saved(&mut dom, "the guide in the lobby", |html| {
        html.contains("Lobby") && html.contains("Which menu")
    })
    .await;
    let npc = desk.made("atoll.npc").await;
    let menu = desk.made("atoll.menu").await;
    assert_eq!(
        npc["payload"]["on_click"],
        json!({"kind":"open_menu","menu":menu["id"]})
    );
    assert_eq!(
        npc["payload"]["placements"][0]["place"]["template"],
        desk.lobby["template_id"]
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
