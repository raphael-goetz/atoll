use super::*;

/// Opening Joining uses the network's published list. The original draft
/// must not become the source of a live change just by following a link.
async fn follow(schema: &str) {
    let desk = desk().await;
    let draft = change(
        &desk.staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Next season"}),
    )
    .await;
    let line = |s: &str| json!({"packaged":s,"translations":{"en":s}});
    let lines = json!([line("Next season"), line("Come in")]);
    let mut payload =
        json!({"locales":{"network_default":"en","required":["en"]},"refresh_ticks":40});
    if schema == "atoll.motd" {
        payload["lines"] = lines;
    } else {
        payload["normal"] = json!({"lines":lines,"version":line("Harbor")});
    }
    let added=change(&desk.staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":0,"key":"dock:next","schema":schema,"version":1,"payload":payload
    })).await;
    let mut dom = desk.open(&draft["draft_id"], &added["entry_id"]);
    let html = saved(&mut dom, "the link to the published listing", |html| {
        html.contains("kr-open-joining")
    })
    .await;
    assert!(html.contains("Language preview"));
    let example = html
        .split_once("<figure")
        .unwrap()
        .1
        .split_once("</figure>")
        .unwrap()
        .0;
    assert!(example.contains("Next season") && example.contains("Come in"));
    assert_eq!(example.contains("7/20"), schema == "atoll.motd");
    assert!(!html.contains("Every field"));
    assert_eq!(html.contains("keeps the greeting"), schema == "atoll.motd");
    interact(&mut dom, "kr-open-joining", None);
    settle(&mut dom, "the live server list", |html| {
        html.contains("In the server list") && html.contains("listing-change")
    })
    .await;
    interact(&mut dom, "listing-change", None);
    settle(&mut dom, "both lines in Joining", |html| {
        html.contains("listing-name") && html.contains("listing-second")
    })
    .await;
    let original = desk.made(schema).await;
    assert_eq!(original["payload"], payload);
    assert_eq!(
        desk.drafts().await[0]["edit_version"],
        added["edit_version"]
    );
    desk.server.abort();
}

#[tokio::test]
async fn a_server_greeting_leads_to_joining_and_stays_a_greeting() {
    follow("atoll.motd").await;
}

#[tokio::test]
async fn a_server_listing_opens_joining_without_changing_the_draft() {
    follow("atoll.server_list").await;
}
