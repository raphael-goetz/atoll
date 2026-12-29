//! Make, save, reopen through the host and publish the authored definition.

use super::*;

async fn file(desk: &Desk, path: &str, kind: &str, bytes: Vec<u8>) -> Value {
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let upload = send(
        &desk.staff,
        "asset",
        crate::library::file_name(path),
        size,
        &source,
        |_| {},
    )
    .await
    .unwrap();
    let result = change(
        &desk.staff,
        "asset.register",
        json!({"upload":upload["upload"],"path":path,"used_as":kind}),
    )
    .await;
    json!({"path":path,"hash":result["hash"]})
}

async fn begin(dom: &mut VirtualDom, kind: &str, name: &str) {
    settle(dom, "the library", |html| html.contains("kr-new")).await;
    interact(dom, "kr-new", None);
    interact(dom, &format!("kr-kind-{kind}"), None);
    interact(dom, "kr-new-name", Some(name));
}

async fn choose_file(dom: &mut VirtualDom, field: &str, path: &str) {
    let button = format!("id=\"{field}\"");
    settle(dom, "the files", |html| {
        html.split('<')
            .any(|tag| tag.contains(&button) && !tag.contains("aria-busy"))
    })
    .await;
    interact(dom, field, None);
    let id = format!("{field}-option-{path}");
    settle(dom, "the chosen file in the list", |html| {
        html.contains(&id)
    })
    .await;
    interact(dom, &id, None);
}

async fn first_save(dom: &mut VirtualDom, history: &Rc<dyn History>, name: &str) -> String {
    interact(dom, "kr-start", None);
    let html = saved(dom, "the first save without repairs", |html| {
        history.current_route().contains("draft=") && html.contains(name)
    })
    .await;
    assert!(
        !html.contains("ui-field-error") && !html.contains("Still missing"),
        "{name}"
    );
    html
}

#[tokio::test]
async fn a_mob_from_a_project_attacks_and_drops_an_item_in_one_draft() {
    let desk = desk().await;
    let path = "demo:models/firefly.bbmodel";
    let project = file(
        &desk,
        path,
        "blockbench",
        crate::content::sample::project().unwrap(),
    )
    .await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "mob", "Firefly").await;
    choose_file(&mut dom, "kr-need-0-file", path).await;
    first_save(&mut dom, &history, "Firefly").await;
    let html = settle(&mut dom, "the bound model and its target", |html| {
        html.contains("Pink: 1 hitbox")
    })
    .await;
    assert!(html.contains("hearts") && html.contains("Behaviour") && !html.contains("Max health"));
    interact(&mut dom, &at("/stats/max_health"), Some("513"));
    settle(&mut dom, "the health limit in hearts", |html| {
        html.contains("at most 512 hearts")
    })
    .await;
    interact(&mut dom, &at("/stats/max_health"), Some("6.5"));
    interact(&mut dom, &at("/stats/attack_damage"), Some("1.5"));
    select(&mut dom, &at("/goals/0/kind"), "melee");
    select(&mut dom, &at("/animations/idle"), "nod");
    interact(&mut dom, &format!("{}-add", at("/spawn_rules")), None);
    interact(&mut dom, &format!("{}-add", at("/drops")), None);
    let drop = at("/drops/0/item");
    interact(&mut dom, &drop, None);
    interact(&mut dom, &format!("{drop}-new"), None);
    interact(&mut dom, &format!("{drop}-new-name"), Some("Spark"));
    interact(&mut dom, &format!("{drop}-make"), None);
    interact(&mut dom, &at("/drops/0/chance"), Some("25"));
    saved(&mut dom, "the mob, model and drop", |html| {
        html.contains("Publish 3 changes")
    })
    .await;
    std::mem::drop(dom);
    let rig = desk.made("atoll.rig").await;
    assert_eq!(rig["payload"]["model"], project);
    let item = desk.made("atoll.item").await;
    let value = &desk.made("atoll.mob").await["payload"];
    assert_eq!(value["model"], rig["id"]);
    assert_eq!(value["stats"]["max_health"].as_f64(), Some(13.));
    assert_eq!(value["stats"]["attack_damage"].as_f64(), Some(3.));
    assert_eq!(value["goals"][0]["kind"], "melee");
    assert_eq!(value["animations"]["idle"], "nod");
    assert_eq!(value["spawn_rules"][0]["biome"], "minecraft:plains");
    assert_eq!(value["drops"][0]["item"], item["id"]);
    assert_eq!(value["drops"][0]["chance"], 0.25);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_picture_becomes_a_lit_block_that_drops_its_placing_item() {
    let desk = desk().await;
    let path = "demo:textures/block/mosaic.png";
    let texture = file(&desk, path, "block_texture", skin()).await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "block", "Mosaic").await;
    choose_file(&mut dom, "kr-need-0", path).await;
    settle(&mut dom, "the registered cube", |html| {
        html.contains("mosaic.png") && !html.contains("Putting the picture")
    })
    .await;
    let html = first_save(&mut dom, &history, "Mosaic").await;
    assert!(html.contains("Breaks like") && html.contains("Itself"));
    select(&mut dom, &format!("{}-kind", at("/hardness")), "1");
    interact(&mut dom, &at("/light"), Some("14"));
    select(&mut dom, &at("/collision"), "true");
    saved(&mut dom, "a passable block and its placing item", |html| {
        html.contains("Like a torch") && html.contains("Publish 2 changes")
    })
    .await;
    drop(dom);
    let piece = desk.made("atoll.block").await;
    let item = desk.made("atoll.item").await;
    assert_ne!(piece["key"], item["key"]);
    let block = &piece["payload"];
    assert_eq!(block["item"], item["id"]);
    assert_eq!(block["drops"][0]["item"], item["id"]);
    assert_eq!(block["hardness"], 0.5);
    assert_eq!(block["light"], 14);
    assert_eq!(block["carrier"], "tripwire");
    assert_eq!(block["collision"], "none");
    assert_eq!(block["textures"]["all"], texture);
    let bytes = desk
        .staff
        .asset_bytes(block["model"]["hash"].as_str().unwrap())
        .await
        .unwrap();
    let model: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(model["parent"], "minecraft:block/cube_all");
    assert_eq!(model["textures"]["all"], "demo:block/mosaic");
    let draft = &desk.drafts().await[0]["draft_id"];
    let checked = desk
        .staff
        .read::<Value>("pack.check", &json!({"source":{"draft":draft}}))
        .await
        .unwrap()
        .output;
    assert!(
        checked["summary"]["bytes"].as_u64().is_some_and(|n| n > 0),
        "{checked}"
    );
    desk.publish().await;
    desk.server.abort();
}

const OGG: &[u8] = include_bytes!("../../../../atoll-pack/tests/fixtures/short.ogg");

#[tokio::test]
async fn a_sound_keeps_the_recording_and_the_mix_that_was_previewed() {
    let desk = desk().await;
    let path = "demo:sounds/bell.ogg";
    let audio = file(&desk, path, "sound", OGG.to_vec()).await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "sound", "Chime").await;
    choose_file(&mut dom, "kr-need-0", path).await;
    let html = first_save(&mut dom, &history, "Chime").await;
    assert!(html.contains("Play recording") && html.contains("Heard up to"));
    interact(&mut dom, &at("/variants/0/volume"), Some("50"));
    interact(&mut dom, &at("/variants/0/pitch"), Some("125"));
    interact(
        &mut dom,
        &at("/variants/0/source/attenuation_distance"),
        Some("24"),
    );
    interact(&mut dom, &at("/subtitle"), Some("demo.bell"));
    saved(&mut dom, "the custom mix", |html| {
        html.contains("demo.bell")
    })
    .await;
    drop(dom);
    let sound = &desk.made("atoll.sound").await["payload"];
    assert_eq!(sound["subtitle"], "demo.bell");
    let variant = &sound["variants"][0];
    assert_eq!(variant["source"]["asset"], audio);
    assert_eq!(variant["volume"], 0.5);
    assert_eq!(variant["pitch"], 1.25);
    assert_eq!(variant["source"]["attenuation_distance"], 24);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_sound_in_the_lobby_repeats_at_a_point_in_the_overworld() {
    let desk = desk().await;
    let path = "demo:sounds/pier.ogg";
    let audio = file(&desk, path, "sound", OGG.to_vec()).await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "sound_emitter", "Pier").await;
    choose_file(&mut dom, "kr-need-0-file", path).await;
    let template = desk.lobby["template_id"].as_str().unwrap();
    let choice = format!("template:{template}");
    settle(&mut dom, "the lobby in the place list", |html| {
        html.contains(&choice)
    })
    .await;
    select(&mut dom, "kr-need-1", &choice);
    let html = first_save(&mut dom, &history, "Pier").await;
    assert!(html.contains("Radius") && !html.contains("World and exact direction"));
    select(&mut dom, &at("/world"), "minecraft:overworld");
    interact(&mut dom, &at("/area/position/0"), Some("12.5"));
    interact(&mut dom, &at("/area/radius"), Some("24"));
    select(&mut dom, &at("/timed"), "true");
    interact(&mut dom, &at("/interval_ticks"), Some("4.51"));
    settle(&mut dom, "the time step in seconds", |html| {
        html.contains("Use steps of 0.05 seconds")
    })
    .await;
    interact(&mut dom, &at("/interval_ticks"), Some("4.5"));
    saved(&mut dom, "the lobby point and delay", |html| {
        html.contains("Within 24 blocks") && html.contains("Publish 2 changes")
    })
    .await;
    drop(dom);
    let sound = desk.made("atoll.sound").await;
    assert_eq!(sound["payload"]["variants"][0]["source"]["asset"], audio);
    let value = &desk.made("atoll.sound_emitter").await["payload"];
    assert_eq!(value["sound"], sound["id"]);
    assert_eq!(
        value["place"],
        json!({"kind":"template","template":template})
    );
    assert_eq!(value["world"], "minecraft:overworld");
    assert_eq!(
        value["area"],
        json!({"kind":"point","position":[12.5,64,0.5],"radius":24})
    );
    assert_eq!(value["interval_ticks"], 90);
    assert!(value.get("yaw").is_none());
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_chair_gets_its_own_item_a_seat_and_a_build_permission() {
    let desk = desk().await;
    let path = "demo:models/chair.bbmodel";
    let project = file(
        &desk,
        path,
        "blockbench",
        crate::content::sample::project().unwrap(),
    )
    .await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "furniture", "Chair").await;
    choose_file(&mut dom, "kr-need-1", path).await;
    let html = first_save(&mut dom, &history, "Chair").await;
    assert!(html.contains("Seats and boxes") && html.contains("How it turns"));
    assert!(!html.contains(&format!("{}-remove-0", at("/shape/interaction_boxes"))));
    select(&mut dom, &at("/shape/rotation"), "sixteen_way");
    interact(&mut dom, &format!("{}-add", at("/shape/seats")), None);
    interact(&mut dom, &at("/shape/seats/0/position/1"), Some("0.75"));
    interact(
        &mut dom,
        &format!("{}-add", at("/shape/collision_boxes")),
        None,
    );
    interact(&mut dom, &at("/shape/collision_boxes/0/max/1"), Some("0.5"));
    interact(&mut dom, &at("/permission"), Some("shop:place.chair"));
    saved(&mut dom, "the chair and item", |html| {
        html.contains("Seat 1") && html.contains("Publish 2 changes")
    })
    .await;
    drop(dom);
    let item = desk.made("atoll.item").await;
    let value = &desk.made("atoll.furniture").await["payload"];
    assert_eq!(value["item"], item["id"]);
    assert_eq!(value["permission"], "shop:place.chair");
    let shape = &value["shape"];
    assert_eq!(shape["model"], project);
    assert_eq!(shape["rotation"], "sixteen_way");
    assert_eq!(shape["seats"][0]["position"], json!([0, 0.75, 0]));
    assert_eq!(shape["interaction_boxes"][0]["max"][1], 1);
    assert_eq!(shape["collision_boxes"][0]["max"][1], 0.5);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_model_can_replace_one_embedded_picture_and_keep_its_clips() {
    let desk = desk().await;
    let path = "demo:models/lantern.bbmodel";
    let project = file(
        &desk,
        path,
        "blockbench",
        crate::content::sample::project().unwrap(),
    )
    .await;
    let pic = "demo:textures/glass.png";
    let texture = file(&desk, pic, "texture", skin()).await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "rig", "Lantern").await;
    choose_file(&mut dom, "kr-need-0", path).await;
    first_save(&mut dom, &history, "Lantern").await;
    let html = settle(&mut dom, "the model timeline", |html| {
        html.contains("ce-clip") && html.contains("Picture for")
    })
    .await;
    assert!(html.contains("Open model editor") && html.contains("spin"));
    select(&mut dom, "ce-clip", "nod");
    choose_file(&mut dom, &at("/textures/0"), pic).await;
    saved(&mut dom, "the project with a new picture", |html| {
        html.contains("Use the project’s picture") && html.contains("ce-clip")
    })
    .await;
    drop(dom);
    let value = &desk.made("atoll.rig").await["payload"];
    assert_eq!(value["model"], project);
    assert_eq!(value["textures"], json!({"0":texture}));
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn a_welcome_scene_adds_a_camera_move_and_starts_on_arrival() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "scene", "Welcome").await;
    let html = first_save(&mut dom, &history, "Welcome").await;
    assert!(html.contains("Who can skip it") && html.contains("Timeline"));
    assert!(!html.contains("Cancellation type") && !html.contains("Duration ticks"));
    interact(&mut dom, &at("/duration_ticks"), Some("6.5"));
    interact(
        &mut dom,
        &at("/tracks/0/cues/0/value/0/text"),
        Some("Welcome aboard!"),
    );
    select(&mut dom, "ce-scene-add", "camera");
    interact(&mut dom, "ce-cue-add", None);
    interact(&mut dom, &at("/tracks/1/cues/1/tick"), Some("3.25"));
    interact(&mut dom, &format!("{}-up-1", at("/tracks")), None);
    interact(
        &mut dom,
        &at("/tracks/0/cues/1/value/position/0"),
        Some("-3"),
    );
    interact(&mut dom, &format!("{}-down-0", at("/tracks")), None);
    interact(&mut dom, "ce-track-0", None);
    select(&mut dom, &at("/starts/arrival"), "always");
    saved(&mut dom, "the skippable arrival scene", |html| {
        html.contains("Welcome aboard!") && html.contains("6.5 seconds")
    })
    .await;
    drop(dom);
    let value = &desk.made("atoll.scene").await["payload"];
    assert_eq!(value["duration_ticks"], 130);
    assert_eq!(value["cancellation"], "skippable");
    assert_eq!(value["starts"], json!({"arrival":"always"}));
    assert_eq!(
        value["tracks"][0]["cues"][0]["value"],
        json!([{"text":"Welcome aboard!"}])
    );
    let camera = &value["tracks"][1];
    assert_eq!(camera["kind"], "camera");
    assert_eq!(camera["cues"][0]["value"]["position"], json!([2, 2, 0]));
    assert_eq!(camera["cues"][1]["tick"], 65);
    assert_eq!(camera["cues"][1]["value"]["position"], json!([-3, 2, 0]));
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn changing_one_volume_keeps_the_rest_of_a_hand_written_sound() {
    let desk = desk().await;
    let asset = file(&desk, "demo:sounds/rain.ogg", "sound", OGG.to_vec()).await;
    let draft = change(
        &desk.staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Rain"}),
    )
    .await;
    let id = draft["draft_id"].as_str().unwrap();
    let payload = json!({
        "subtitle":"demo.rain",
        "variants":[
            {"weight":7,"volume":0.65,"pitch":0.89,
             "source":{"kind":"file","stream":true,"attenuation_distance":35,"asset":asset}},
            {"weight":3,"pitch":1.1,
             "source":{"kind":"file","preload":true,"asset":asset}}
        ]
    });
    let added = change(&desk.staff, "kraken.draft.add", json!({
        "draft_id":id,"expected":0,"key":"demo:rain","schema":"atoll.sound","version":1,"payload":payload
    })).await;
    let entry = added["entry_id"].as_str().unwrap();
    let mut expected = desk.made("atoll.sound").await["payload"].clone();
    let path = format!(
        "/operations/kraken?network={}&screen=entry&entry={entry}&draft={id}",
        desk.network
    );
    let (mut dom, _) = desk.mount(&path);
    saved(&mut dom, "the first recording", |html| {
        html.contains("Recording 1 of 2")
    })
    .await;
    interact(&mut dom, &at("/variants/0/volume"), Some("29"));
    settle(&mut dom, "an unsaved volume", |html| {
        !html.contains(">Saved<")
    })
    .await;
    saved(&mut dom, "the new volume", |html| {
        html.contains("Recording 1 of 2")
    })
    .await;
    expected["variants"][0]["volume"] = json!(0.29);
    assert_eq!(desk.made("atoll.sound").await["payload"], expected);
    let drafts = desk.drafts().await;
    assert_eq!(drafts[0]["changes"].as_array().unwrap().len(), 1);
    assert_eq!(drafts[0]["edit_version"], 2);
    interact(&mut dom, &format!("{}-down-0", at("/variants")), None);
    saved(&mut dom, "the same recording in second place", |html| {
        html.contains("Recording 2 of 2") && html.contains(&at("/variants/1/volume"))
    })
    .await;
    drop(dom);
    expected["variants"].as_array_mut().unwrap().swap(0, 1);
    assert_eq!(desk.made("atoll.sound").await["payload"], expected);
    desk.server.abort();
}

#[tokio::test]
async fn the_game_bell_can_play_in_a_place_without_a_library_recording() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    begin(&mut dom, "sound_emitter", "Gate").await;
    let choice = format!("template:{}", desk.lobby["template_id"].as_str().unwrap());
    settle(&mut dom, "the game sounds and the lobby", |html| {
        html.contains("Bell (in the game)") && html.contains(&choice)
    })
    .await;
    select(&mut dom, "kr-need-0", "minecraft:block.bell.use");
    select(&mut dom, "kr-need-1", &choice);
    let html = first_save(&mut dom, &history, "Gate").await;
    assert!(html.contains("Longest recording"));
    drop(dom);
    let emitter = desk.made("atoll.sound_emitter").await;
    assert_eq!(
        emitter["payload"]["sound"],
        json!({
            "event":"minecraft:block.bell.use","duration_ticks":60
        })
    );
    assert_eq!(
        desk.drafts().await[0]["changes"].as_array().unwrap().len(),
        1
    );
    desk.publish().await;
    desk.server.abort();
}
