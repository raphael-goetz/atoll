use super::*;

async fn choose_picture(dom: &mut VirtualDom, id: &str) {
    let target = format!("id=\"{id}\"");
    settle(dom, "the library of pictures", |html| {
        html.split('<')
            .any(|tag| tag.contains(&target) && !tag.contains("aria-busy"))
    })
    .await;
    interact(dom, id, None);
    let option = format!("{id}-option-demo:textures/icon.png");
    settle(dom, "the picture to use", |html| html.contains(&option)).await;
    interact(dom, &option, None);
}

#[tokio::test]
async fn adding_a_picture_twice_keeps_the_first_sign_and_its_size() {
    let desk = desk().await;
    let bytes = skin();
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let receipt = send(&desk.staff, "asset", "icon.png", size, &source, |_| {})
        .await
        .unwrap();
    let asset = change(
        &desk.staff,
        "asset.register",
        json!({
            "upload":receipt["upload"],"path":"demo:textures/icon.png","used_as":"texture"
        }),
    )
    .await;
    let (mut dom, history) = desk.mount(&desk.library());
    settle(&mut dom, "the library", |html| html.contains("kr-new")).await;
    interact(&mut dom, "kr-new", None);
    interact(&mut dom, "kr-kind-font", None);
    interact(&mut dom, "kr-new-name", Some("Badges"));
    choose_picture(&mut dom, "kr-need-0").await;
    interact(&mut dom, "kr-start", None);
    saved(&mut dom, "the first sign", |html| {
        history.current_route().contains("draft=")
            && html.contains("Font signs")
            && html.contains("kr-add-picture")
    })
    .await;
    let original = desk.made("atoll.font").await;
    choose_picture(&mut dom, "kr-add-picture").await;
    let height = at("/glyphs/icon_2/height");
    settle(&mut dom, "a free second sign", |html| {
        html.contains(&height)
    })
    .await;
    interact(&mut dom, &height, Some("12"));
    interact(&mut dom, &at("/glyphs/icon_2/ascent"), Some("10"));
    interact(&mut dom, "kr-add-space", None);
    interact(&mut dom, &at("/glyphs/space/advance"), Some("-3"));
    saved(&mut dom, "two pictures and a negative space", |html| {
        html.contains("-3 px") && html.contains("icon_2")
    })
    .await;
    let row = desk.made("atoll.font").await;
    let signs = &row["payload"]["glyphs"];
    assert_eq!(signs["icon"], original["payload"]["glyphs"]["icon"]);
    assert_eq!(signs["icon_2"]["source"], signs["icon"]["source"]);
    assert_eq!(signs["icon_2"]["source"]["hash"], asset["hash"]);
    assert_eq!(signs["icon_2"]["height"], 12);
    assert_eq!(signs["icon_2"]["ascent"], 10);
    assert_eq!(signs["space"], json!({"kind":"space","advance":-3}));
    assert_eq!(
        desk.drafts().await[0]["changes"].as_array().unwrap().len(),
        1
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}
