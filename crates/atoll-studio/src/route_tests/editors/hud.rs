use super::*;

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
