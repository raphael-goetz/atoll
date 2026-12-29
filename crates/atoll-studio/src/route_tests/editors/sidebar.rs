use super::*;

#[tokio::test]
async fn a_sidebar_moves_a_spectator_line_with_its_translation_and_condition() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "sidebar", "Harbor").await;
    assert!(html.contains("Players online") && html.contains("42"));
    assert!(!html.contains("Refresh ticks"));
    interact(&mut dom, "kr-add-line", None);
    interact(&mut dom, &at("/lines/1/text"), Some("Watching"));
    select(&mut dom, &at("/lines/1/visible_if"), "spectator");
    select(&mut dom, "kr-add-language", "de");
    interact(&mut dom, &at("/lines/1/text"), Some("Zuschauer"));
    interact(&mut dom, "kr-line-up", None);
    let html = saved(&mut dom, "the translated first line", |html| {
        html.contains("Zuschauer") && html.contains("Only show line 1 when")
    })
    .await;
    assert_control_references(&html);
    interact(&mut dom, "kr-screen-compare", None);
    settle(&mut dom, "the comparison with example values", |html| {
        html.contains("Example values") && html.contains("Compare with")
    })
    .await;
    let row = desk.made("atoll.sidebar").await;
    let first = &row["payload"]["lines"][0];
    assert_eq!(
        first["visible_if"],
        json!({"binding":"spectator","equals":true})
    );
    assert_eq!(first["text"]["packaged"], "Watching");
    assert_eq!(first["text"]["translations"]["de"], "Zuschauer");
    let draft = &desk.drafts().await[0];
    assert_eq!(draft["changes"].as_array().unwrap().len(), 1);
    for spectator in [true, false] {
        let preview = desk
            .staff
            .read::<Value>(
                "kraken.draft.preview",
                &json!({
                    "draft_id":draft["draft_id"],"id":row["id"],"locale":"de",
                    "bindings":{"spectator":spectator,"online":9}
                }),
            )
            .await
            .unwrap()
            .output;
        let lines = preview["preview"]["lines"].as_array().unwrap();
        assert_eq!(lines.len(), if spectator { 2 } else { 1 });
        if spectator {
            assert_eq!(lines[0]["plain"], "Zuschauer");
        }
        assert_eq!(lines.last().unwrap()["plain"], "Players online: 9");
    }
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
