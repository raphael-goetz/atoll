use super::*;

#[tokio::test]
async fn tab_shows_staff_first_and_keeps_the_footer_when_names_change() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "tab_list", "Harbor").await;
    for name in ["Sky", "Reef", "Vale"] {
        assert!(html.contains(name));
    }
    let original = desk.made("atoll.tab_list").await;
    interact(&mut dom, &format!("{}-pick", at("/name_format")), None);
    interact(
        &mut dom,
        &at("/name_format"),
        Some("<rank> <bold><player></bold>"),
    );
    for rank in ["guest", "staff"] {
        interact(&mut dom, "kr-next-rank", Some(rank));
        interact(&mut dom, "kr-add-rank", None);
    }
    interact(&mut dom, &format!("{}-up-1", at("/sorting_groups")), None);
    let html = saved(&mut dom, "staff above guests", |html| {
        html.contains("1. Staff")
    })
    .await;
    assert!(!html.contains("Refresh ticks"));
    let row = desk.made("atoll.tab_list").await;
    let mut expected = original["payload"].clone();
    expected["name_format"] = json!({"packaged":"<rank> <bold><player></bold>","translations":{"en":"<rank> <bold><player></bold>"}});
    expected["sorting_groups"] = json!(["staff", "guest"]);
    assert_eq!(row["payload"], expected);
    let draft = &desk.drafts().await[0];
    assert_eq!(draft["changes"].as_array().unwrap().len(), 1);
    let preview = desk
        .staff
        .read::<Value>(
            "kraken.draft.preview",
            &json!({
                "draft_id":draft["draft_id"],"id":row["id"],"locale":"en",
                "bindings":{"player":"Sky","rank":"staff","online":10}
            }),
        )
        .await
        .unwrap()
        .output;
    assert_eq!(preview["preview"]["sort_index"], 0);
    assert_eq!(preview["preview"]["name"]["plain"], "staff Sky");
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
