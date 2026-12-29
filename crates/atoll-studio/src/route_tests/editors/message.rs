use super::*;

#[tokio::test]
async fn a_welcome_text_inserts_one_name_in_both_languages_and_links_back_to_maintenance() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "message", "Welcome").await;
    assert!(!html.contains("Placeholders"));
    interact(&mut dom, &at("/text"), Some("Welcome "));
    select(&mut dom, "kr-add-language", "de");
    interact(&mut dom, &at("/text"), Some("Willkommen "));
    interact(&mut dom, "kr-insert-player", None);
    saved(&mut dom, "a name in the chat line", |html| {
        html.contains("Willkommen") && html.contains("Alex")
    })
    .await;
    let row = desk.made("atoll.message").await;
    let payload = &row["payload"];
    assert_eq!(payload["placeholders"], json!({"player":"text"}));
    assert_eq!(payload["text"]["packaged"], "Welcome <player>");
    assert_eq!(payload["text"]["translations"]["en"], "Welcome <player>");
    assert_eq!(payload["text"]["translations"]["de"], "Willkommen <player>");
    let draft = &desk.drafts().await[0];
    assert_eq!(draft["changes"].as_array().unwrap().len(), 1);
    let sample=desk.staff.read::<Value>("kraken.draft.preview",&json!({
        "draft_id":draft["draft_id"],"id":row["id"],"locale":"de","bindings":{"player":"Sailor"}
    })).await.unwrap().output;
    assert_eq!(sample["preview"]["plain"], "Willkommen Sailor");
    drop(dom);
    let added=change(&desk.staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":draft["edit_version"],"key":"dock:weekend",
        "schema":"atoll.network_settings","version":1,"payload":{
            "routes":{},"maintenance":{"message":row["id"],"starts_at":"2027-01-02T09:00:00Z","ends_at":"2027-01-02T10:00:00Z"}
        }
    })).await;
    let mut reopened = desk.open(&draft["draft_id"], &row["id"]);
    let scene_version = format!("version={}", atoll_kraken::builtin::SCENE_VERSION);
    let html = saved(&mut reopened, "a link to the maintenance window", |html| {
        html.contains("Maintenance · Weekend")
            && html
                .split('<')
                .any(|tag| tag.contains("scene") && tag.contains(&scene_version))
    })
    .await;
    assert!(html.contains(added["entry_id"].as_str().unwrap()));
    drop(reopened);
    desk.publish().await;
    desk.server.abort();
}
