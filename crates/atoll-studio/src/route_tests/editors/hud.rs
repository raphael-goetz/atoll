use super::*;

#[tokio::test]
async fn choosing_a_font_keeps_a_display_local_until_the_sign_is_chosen() {
    let desk = desk().await;
    let draft = change(
        &desk.staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Counters"}),
    )
    .await;
    let mut ids = Vec::new();
    for (index, name) in ["before", "later"].into_iter().enumerate() {
        let added = change(
            &desk.staff,
            "kraken.draft.add",
            json!({
                "draft_id":draft["draft_id"], "expected":index, "key":format!("dock:{name}"),
                "schema":"atoll.font", "version":1,
                "payload":{"glyphs":{(name):{"kind":"space","advance":4}}}
            }),
        )
        .await;
        ids.push(added["entry_id"].clone());
    }
    let original = json!({"elements":[{"parts":[
        {"kind":"icon","glyph":{"font":ids[0],"glyph":"before"}},
        {"kind":"number","value":12}
    ]}]});
    let added = change(
        &desk.staff,
        "kraken.draft.add",
        json!({
            "draft_id":draft["draft_id"], "expected":2, "key":"dock:counter",
            "schema":"atoll.hud", "version":1, "payload":original
        }),
    )
    .await;
    let mut dom = desk.open(&draft["draft_id"], &added["entry_id"]);
    let font = at("/elements/0/parts/0/glyph/font");
    saved(&mut dom, "the display and its font", |html| {
        html.contains(&font)
    })
    .await;
    interact(&mut dom, &font, None);
    let pick = format!("{font}-pick-1");
    settle(&mut dom, "both fonts", |html| {
        html.contains(&pick) && html.contains("Later")
    })
    .await;
    interact(&mut dom, &pick, None);
    settle(&mut dom, "a sign still to choose", |html| {
        html.contains("Still missing") && html.contains(">later<")
    })
    .await;
    assert_eq!(desk.made("atoll.hud").await["payload"], original);
    select(&mut dom, &at("/elements/0/parts/0/glyph/glyph"), "later");
    saved(&mut dom, "the sign of the new font", |html| {
        !html.contains("Still missing")
    })
    .await;
    let mut expected = original;
    expected["elements"][0]["parts"][0]["glyph"] = json!({"font":ids[1],"glyph":"later"});
    assert_eq!(desk.made("atoll.hud").await["payload"], expected);
    assert_eq!(
        desk.drafts().await[0]["edit_version"],
        4,
        "one save for both fields"
    );
    desk.server.abort();
}

#[tokio::test]
async fn move_a_temporary_notice_and_add_a_number_from_the_game() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "hud", "Coins").await;
    assert!(html.contains("Display preview"));
    let first = at("/elements/0");
    let run = format!("{first}-run-0");
    settle(&mut dom, "the measured first line", |html| {
        html.contains(&run)
    })
    .await;
    press_key(&mut dom, &run, dioxus::prelude::Key::ArrowRight);
    select(&mut dom, &at("/surface"), "notice");
    interact(&mut dom, &at("/duration_ticks"), Some("80"));
    select(&mut dom, "kr-hud-append", "number");
    let number = at("/elements/0/parts/1/value");
    select(&mut dom, &format!("{number}-source"), "game");
    interact(&mut dom, &number, Some("score"));
    saved(&mut dom, "a notice with a score", |html| {
        html.contains("score") && html.contains(&format!("{first}-run-1"))
    })
    .await;
    let row = desk.made("atoll.hud").await;
    let stored = &row["payload"];
    assert_eq!(stored["surface"], "notice");
    assert_eq!(stored["duration_ticks"], 80);
    let group = &stored["elements"][0];
    assert_eq!(group["x"], 1);
    assert_eq!(group["anchor"], "center");
    assert_eq!(group["parts"][0]["packaged"], "Coins");
    assert_eq!(group["parts"][1], json!({"kind":"number","value":"score"}));
    assert_eq!(
        desk.drafts().await[0]["changes"].as_array().unwrap().len(),
        1
    );
    select(&mut dom, &at("/surface"), "boss_bar");
    saved(&mut dom, "a persistent display", |html| {
        !html.contains("How long it stays")
    })
    .await;
    let row = desk.made("atoll.hud").await;
    assert_eq!(row["payload"]["surface"], "boss_bar");
    assert!(row["payload"].get("duration_ticks").is_none());
    assert_eq!(row["payload"]["elements"][0], *group);
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
