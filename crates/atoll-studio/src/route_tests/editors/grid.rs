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

    // The first route created the settings. Keep editing without reopening
    // the menu, so its real network reference has to validate immediately.
    interact(&mut dom, &at("/pages/0/slots/0/label"), Some("Explore"));
    saved(&mut dom, "the next edit after making a route", |html| {
        html.contains("Explore")
    })
    .await;
    let updated = desk.made("atoll.menu").await;
    assert_eq!(
        updated["payload"]["pages"][0]["slots"][0]["label"]["packaged"],
        "Explore"
    );
    interact(&mut dom, "kr-copy-cell", None);
    press_key(&mut dom, "kr-cell-13", Key::ArrowRight);
    interact(&mut dom, "kr-cell-14", None);
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-7", None);
    press_modified_key(
        &mut dom,
        "kr-cell-7",
        Key::ArrowRight,
        dioxus_html::Modifiers::SHIFT,
    );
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
    let original = page["slots"][0].clone();
    assert_eq!(original["index"], 13);
    assert_eq!(original["label"]["packaged"], "Explore");
    assert_eq!(original["item"], item["id"]);
    assert_eq!(original["action"]["kind"], "transfer");
    let mut copied = original.clone();
    copied["index"] = json!(8);
    assert_eq!(page["slots"][1], copied);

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
    interact(&mut dom, &format!("{}-up-1", at("/pages")), None);
    saved(&mut dom, "the current tab in its new position", |html| {
        html.contains(&at("/pages/0/title"))
    })
    .await;
    let menu = desk.made("atoll.menu").await;
    assert_eq!(menu["payload"]["pages"][0]["title"]["packaged"], "Extras");
    assert_eq!(menu["payload"]["pages"][1]["slots"][0], original);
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
    let draft = desk.drafts().await[0]["draft_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = menu["id"].as_str().unwrap();
    let link = format!("entry={}", npc["id"].as_str().unwrap());
    let (mut dom, _history) = desk.mount(&format!(
        "/operations/kraken?network={}&screen=entry&entry={id}&draft={draft}",
        desk.network
    ));
    settle(
        &mut dom,
        "the link back to the guide that opens this menu",
        |html| {
            html.contains("Players open it with") && html.contains(&link) && html.contains("Guide")
        },
    )
    .await;
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_kit_keeps_stack_identity_and_rejects_equipment_and_size_that_do_not_fit() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "kit", "Travel").await;
    assert_control_references(&html);
    assert!(html.contains("Armour and off hand") && html.contains("Hotbar"));
    assert_eq!(html.matches("ce-cell-art ce-cell-hint").count(), 5);
    assert!(html.contains("Head, Empty") && html.contains("Off hand, Empty"));
    assert!(!html.contains("kitentry_") && !html.contains("Cooldown seconds"));
    let first = desk.made("atoll.kit").await;
    let mut expected = first["payload"]["entries"][0].clone();
    let quantity = at("/entries/0/quantity");
    saved(&mut dom, "the limit of the first stack", |html| {
        html.contains("Up to 64 in one stack.")
    })
    .await;
    select(&mut dom, &quantity, "3");
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-36", None);
    assert!(dioxus::ssr::render(&dom).contains("Only one item fits here"));
    select(&mut dom, &quantity, "1");
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-40", None);
    assert!(dioxus::ssr::render(&dom).contains("Check its equipment slot"));
    select(&mut dom, &quantity, "3");
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-9", None);
    select(&mut dom, "kr-inventory-size", "9");
    assert!(dioxus::ssr::render(&dom).contains("kr-cell-9"));
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-2", None);
    select(&mut dom, "kr-inventory-size", "9");
    select(&mut dom, "kr-wait", "300");
    saved(
        &mut dom,
        "only nine carried slots and a five minute wait",
        |html| {
            html.contains("Hotbar slot 3")
                && !html.contains("kr-cell-9")
                && html.contains("clears it on restart")
        },
    )
    .await;
    let kit = desk.made("atoll.kit").await;
    expected["quantity"] = json!(3);
    expected["slot"] = json!(2);
    assert_eq!(kit["payload"]["inventory_slots"], 9);
    assert_eq!(kit["payload"]["entries"], json!([expected]));
    assert_eq!(kit["payload"]["cooldown_seconds"], 300);

    select(&mut dom, "kr-wait", "own");
    interact(&mut dom, &at("/cooldown_seconds"), Some("42"));
    saved(&mut dom, "a custom wait", |html| {
        html.contains("Waiting time")
    })
    .await;
    assert_eq!(
        desk.made("atoll.kit").await["payload"]["cooldown_seconds"],
        42
    );
    select(&mut dom, "kr-wait", "now");
    saved(&mut dom, "no waiting time", |html| {
        !html.contains("Waiting time")
    })
    .await;
    assert!(
        desk.made("atoll.kit").await["payload"]
            .get("cooldown_seconds")
            .is_none()
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn the_right_hat_and_shield_can_be_equipped_in_a_saved_kit() {
    let desk = desk().await;
    let staff = &desk.staff;
    let draft = change(
        staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Travel"}),
    )
    .await;
    let draft = draft["draft_id"].as_str().unwrap();
    let add = async |expected: u64, key: &str, schema: &str, payload: Value| {
        change(staff,"kraken.draft.add",json!({
            "draft_id":draft,"expected":expected,"key":key,"schema":schema,"version":1,"payload":payload
        })).await["entry_id"].as_str().unwrap().to_owned()
    };
    let hat = add(
        0,
        "travel:cap",
        "atoll.item",
        json!({
            "display_name":[{"text":"Cap"}],"material":"minecraft:leather_helmet",
            "components":{"equippable":{"slot":"head"}}
        }),
    )
    .await;
    let shield = add(
        1,
        "travel:buckler",
        "atoll.item",
        json!({
            "display_name":[{"text":"Buckler"}],"material":"minecraft:shield",
            "components":{"equippable":{"slot":"off_hand"}}
        }),
    )
    .await;
    let original =
        json!({"id":"kitentry_01J00000000000000000000001","item":hat,"slot":0,"quantity":1});
    let kit = add(
        2,
        "travel:kit",
        "atoll.kit",
        json!({"inventory_slots":1,"entries":[original]}),
    )
    .await;
    let (mut dom, _history) = desk.mount(&format!(
        "/operations/kraken?network={}&screen=entry&entry={kit}&draft={draft}",
        desk.network
    ));
    settle(&mut dom, "the hat and its stack limit", |html| {
        html.contains("One item per stack.")
    })
    .await;
    interact(&mut dom, "kr-move-cell", None);
    interact(&mut dom, "kr-cell-36", None);
    saved(&mut dom, "the hat equipped", |html| {
        html.contains("One item goes in this slot.")
    })
    .await;
    interact(&mut dom, "kr-cell-40", None);
    interact(&mut dom, "kr-stack-item", None);
    settle(&mut dom, "the shield first in the item picker", |html| {
        let Some((_, first)) = html.split_once("id=\"kr-stack-pick-0\"") else {
            return false;
        };
        assert!(first.split_once("</button>").unwrap().0.contains("Buckler"));
        true
    })
    .await;
    interact(&mut dom, "kr-stack-pick-0", None);
    saved(&mut dom, "the shield equipped", |html| {
        html.contains("One item goes in this slot.") && html.contains("Buckler")
    })
    .await;
    let kit = desk.made("atoll.kit").await;
    let rows = kit["payload"]["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], original["id"]);
    assert_eq!(rows[0]["slot"], "head");
    assert_eq!(rows[0]["item"], hat);
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    assert_eq!(rows[1]["slot"], "off_hand");
    assert_eq!(rows[1]["item"], shield);
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_reward_keeps_the_order_and_values_of_all_four_choices_without_promising_delivery() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "reward", "Weekend cup").await;
    assert_control_references(&html);
    assert!(html.contains("Atoll does not give out rewards yet."));
    assert!(!html.contains("game:coins") && !html.contains("Grants"));
    interact(&mut dom, &at("/grants/0/currency"), Some("Tokens"));
    interact(&mut dom, &at("/grants/0/amount"), Some("50"));
    interact(&mut dom, "kr-add-permission", None);
    interact(&mut dom, &at("/grants/1/permission"), Some("Podium"));
    select(
        &mut dom,
        &format!("{}-kind", at("/grants/1/duration_seconds")),
        "2",
    );
    interact(&mut dom, "kr-add-cosmetic", None);
    interact(&mut dom, &at("/grants/2/cosmetic"), Some("Gold trail"));
    interact(&mut dom, "kr-add-item", None);
    interact(&mut dom, "kr-reward-item-new", None);
    interact(&mut dom, "kr-reward-item-new-name", Some("Medal"));
    interact(&mut dom, "kr-reward-item-make", None);
    saved(&mut dom, "a new item in the reward draft", |html| {
        html.contains("Publish 2 changes") && html.contains("Up to 64 in one stack.")
    })
    .await;
    select(&mut dom, &at("/grants/3/quantity"), "2");
    interact(&mut dom, &format!("{}-up-3", at("/grants")), None);
    let html = saved(&mut dom, "the award before the trail", |html| {
        html.contains(&at("/grants/2/quantity"))
            && html.contains("Medal × 2")
            && html.contains("tokens × 50")
            && html.contains("podium · 7 days")
            && html.contains("gold trail")
    })
    .await;
    assert_control_references(&html);
    let medal = desk.made("atoll.item").await;
    let reward = desk.made("atoll.reward").await;
    assert_eq!(
        reward["payload"]["grants"],
        json!([
            {"kind":"currency","currency":"game:tokens","amount":50},
            {"kind":"permission","permission":"player:podium","duration_seconds":604800},
            {"kind":"item","item":medal["id"],"quantity":2,"places":null},
            {"kind":"cosmetic","cosmetic":"game:gold_trail"}
        ])
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_background_uses_a_bitmap_in_the_chosen_font_in_this_draft() {
    let desk = desk().await;
    let bytes = skin();
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let receipt = send(&desk.staff, "asset", "panel.png", size, &source, |_| {})
        .await
        .unwrap();
    let path = "demo:textures/font/panel.png";
    let asset = change(
        &desk.staff,
        "asset.register",
        json!({
            "upload":receipt["upload"],"path":path,"used_as":"font","grid":{"columns":1,"rows":1}
        }),
    )
    .await;
    let (mut dom, history) = desk.mount(&desk.library());
    create(&mut dom, &history, "menu", "Worlds").await;
    let address = history.current_route();
    drop(dom);
    let drafts = desk.drafts().await;
    let draft = &drafts[0];
    let bitmap =
        json!({"kind":"bitmap","source":{"path":path,"hash":asset["hash"]},"height":32,"ascent":8});
    let font=change(&desk.staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":draft["edit_version"],"schema":"atoll.font","version":1,"key":"demo:panels",
        "payload":{"glyphs":{"dark":bitmap,"light":bitmap,"padding":{"kind":"space","advance":4}}}
    })).await;
    let (mut dom, _history) = desk.mount(&address);
    settle(&mut dom, "the page options", |html| {
        html.contains("kr-font")
    })
    .await;
    interact(&mut dom, "kr-font", None);
    settle(&mut dom, "the named font", |html| {
        html.contains("kr-background-pick-0") && html.contains("Panels")
    })
    .await;
    interact(&mut dom, "kr-background-pick-0", None);
    let html = settle(&mut dom, "the two pictures in the font", |html| {
        html.contains("kr-glyph") && html.contains("value=\"light\"")
    })
    .await;
    assert!(!html.contains("value=\"padding\""));
    select(&mut dom, "kr-glyph", "light");
    saved(&mut dom, "the picture on the menu", |html| {
        html.contains("ce-bitmap")
    })
    .await;
    let menu = desk.made("atoll.menu").await;
    assert_eq!(
        menu["payload"]["pages"][0]["background"],
        json!({"font":font["entry_id"],"glyph":"light"})
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
