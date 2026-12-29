use super::*;

#[tokio::test]
async fn retarget_an_event_schedule_maintenance_and_check_the_host_warning() {
    let desk = desk().await;
    let draft = change(
        &desk.staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Weekend"}),
    )
    .await;
    let original = json!({
        "routes":{"play":desk.lobby["id"]},
        "events":{"cup":{"route":"play","starts_at":"2027-01-02T10:00:00Z","ends_at":"2027-01-02T18:00:00Z"}},
        "flags":{"preview":{"starts_at":"2027-01-02T10:00:00Z","rule":{"kind":"percentage","percent":17}}}
    });
    let added = change(
        &desk.staff,
        "kraken.draft.add",
        json!({
            "draft_id":draft["draft_id"],"expected":0,"key":"dock:weekend",
            "schema":"atoll.network_settings","version":1,"payload":original
        }),
    )
    .await;
    let mut dom = desk.open(&draft["draft_id"], &added["entry_id"]);
    saved(&mut dom, "the destination picker", |html| {
        html.contains("Where players can go") && html.contains("Survival")
    })
    .await;
    select(
        &mut dom,
        &at("/routes/play"),
        desk.survival["id"].as_str().unwrap(),
    );
    interact(
        &mut dom,
        &at("/events/cup/starts_at"),
        Some("2027-01-02T11:30"),
    );
    interact(&mut dom, "kr-schedule", None);
    let picker = at("/maintenance/message");
    interact(&mut dom, &picker, None);
    interact(&mut dom, &format!("{picker}-new"), None);
    interact(&mut dom, &format!("{picker}-new-name"), Some("Back soon"));
    interact(&mut dom, &format!("{picker}-make"), None);
    let roles = at("/maintenance/allowed_roles");
    interact(&mut dom, &roles, Some("builder"));
    interact(&mut dom, &format!("{roles}-add"), None);
    let html = saved(&mut dom, "two saved changes with the route plan", |html| {
        html.contains("Publish 2 changes") && html.contains("Only servers in the environment dev")
    })
    .await;
    assert!(html.contains("Settings → Joining"));
    let message = desk.made("atoll.message").await;
    let policy = desk.made("atoll.network_settings").await;
    let stored = &policy["payload"];
    assert_eq!(stored["routes"]["play"], desk.survival["id"]);
    assert_eq!(stored["maintenance"]["message"], message["id"]);
    assert_eq!(stored["maintenance"]["allowed_roles"], json!(["builder"]));
    assert_eq!(stored["flags"], original["flags"]);
    assert_eq!(stored["events"]["cup"]["starts_at"], "2027-01-02T11:30:00Z");
    assert_eq!(
        stored["events"]["cup"]["ends_at"],
        original["events"]["cup"]["ends_at"]
    );
    assert_eq!(
        desk.drafts().await[0]["changes"].as_array().unwrap().len(),
        2
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
