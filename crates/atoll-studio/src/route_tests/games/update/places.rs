//! One game seen from Servers and Content: one name, and a way to the game.
use super::*;

async fn visit(stage: &Stage, path: &str, what: &str, done: impl Fn(&str) -> bool) -> VirtualDom {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(stage.session.clone());
    dom.rebuild_in_place();
    reach(&mut dom, what, done).await;
    dom
}

/// As it stands in an attribute.
fn href(route: &Route) -> String {
    format!("href=\"{}\"", route.to_string().replace('&', "&#38;"))
}

#[tokio::test]
async fn a_game_has_one_name_on_servers_and_leads_back_to_its_page() {
    let stage = Stage::open().await;
    let network = Some(stage.network);
    let list = Route::groups(network).to_string();
    let list = visit(&stage, &list, "both servers", |html| {
        html.contains(">Sky Steps<") && html.contains(">lobby<")
    })
    .await;
    let html = dioxus::ssr::render(&list);
    let table = html.split_once("<tbody").unwrap().1;
    let table = table.split_once("</tbody>").unwrap().0;
    let rows = table.split("</tr>").collect::<Vec<_>>();
    let own = rows.iter().find(|row| row.contains("Sky Steps")).unwrap();
    let lobby = rows.iter().find(|row| row.contains(">lobby<")).unwrap();
    // The name of the lobby says what it is. A game needs the word.
    assert!(own.contains("servers-kind") && own.contains("Game"));
    assert!(!lobby.contains("servers-kind"));
    assert!(own.contains("Asleep") && !own.contains(" of "), "{own}");

    let game = stage.game().await;
    let group = game["live"]["group_id"].as_str().unwrap().parse().unwrap();
    let server = Route::group(network, group).to_string();
    let mut server = visit(&stage, &server, "the server of the game", |html| {
        html.contains("Server of the game Sky Steps")
    })
    .await;
    let html = dioxus::ssr::render(&server);
    assert!(html.contains(&href(&Route::games(network, Some(KEY.into())))));
    assert!(html.contains("Runs only while it is needed.") && !html.contains("up to 1"));
    interact(&mut server, "server-actions-trigger", None);
    assert!(dioxus::ssr::render(&server).contains("How many run?"));
}

#[tokio::test]
async fn the_rules_in_content_open_the_rules_of_the_game() {
    let stage = Stage::new().await;
    let rules = href(&Route::game_tab(stage.network, KEY, "rules"));
    let library = Route::kraken(Some(stage.network)).to_string();
    let mut library = visit(&stage, &library, "the rules of the game", |html| {
        html.contains(&rules) && html.contains("k-row-more")
    })
    .await;
    let html = dioxus::ssr::render(&library);
    assert!(html.contains("Other") && !html.contains("Save with"));
    interact(&mut library, "kr-filter", None);
    let open = dioxus::ssr::render(&library);
    assert!(open.contains("All states"));
    assert!(!open.contains("Save with") && !open.contains("Type version for new content"));
    // The general editor stays behind the menu of the row.
    let menu = html
        .split("id=\"")
        .filter_map(|part| part.split_once('"'))
        .find_map(|(id, _)| {
            id.strip_suffix("-trigger")
                .filter(|id| id.starts_with("kr-more-"))
        })
        .unwrap()
        .to_owned();
    interact(&mut library, &format!("{menu}-trigger"), None);
    assert!(dioxus::ssr::render(&library).contains("Open in the general editor"));
    interact(&mut library, &format!("{menu}-menu-item-0"), None);
    let html = reach(&mut library, "the general editor", |html| {
        !html.contains("kr-find")
            && html.contains("kr-entry-form")
            && html.contains("kr-game-rules")
    })
    .await;
    assert!(html.contains(&rules));
    assert!(!html.contains("Every field"));
    interact(&mut library, "kr-game-rules", None);
    reach(
        &mut library,
        "the editable rules of the same game",
        |html| ready(html, RUNS),
    )
    .await;
}

/// Four presses to install the remaining types, seven and a name to publish.
/// The game keys below are fixture inputs, never form inputs.
#[tokio::test]
async fn from_two_open_games_to_a_published_lobby_compass() {
    let stage = Stage::open().await;
    let owner = &stage.owner;
    let read = async |operation: &str, input: Value| {
        owner.read::<Value>(operation, &input).await.unwrap().output
    };
    let hill = json!({"key":"hill"});
    change(
        owner,
        "game.scaffold",
        json!({"template":"capture","key":"hill","name":"Hill"}),
    )
    .await;
    change(owner, "game.test", hill.clone()).await;
    timeout(Duration::from_secs(60), async {
        while read("game.get", hill.clone()).await["releasable"] != true {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    change(owner, "game.publish", hill.clone()).await;
    change(owner, "game.launch", json!({"key":"hill","replicas":0})).await;
    let hill = read("game.get", hill).await;
    let sky = stage.game().await;

    // Games install their own types and pack types. Use the same path a
    // person takes to add menus on this otherwise empty network.
    let library = Route::kraken(Some(stage.network));
    let path = library.to_string();
    let mut setup = visit(&stage, &path, "the content tools", |html| {
        html.contains("kr-tools-trigger")
    })
    .await;
    interact(&mut setup, "kr-tools-trigger", None);
    interact(&mut setup, "kr-tools-menu-item-2", None);
    reach(&mut setup, "the missing built-in types", |html| {
        html.contains("Own types") && ready(html, "kr-install")
    })
    .await;
    interact(&mut setup, "kr-install", None);
    let installed = reach(&mut setup, "menu type installed", |html| {
        html.contains("Built-in types installed.") && !html.contains("kr-install")
    })
    .await;
    assert!(installed.contains(&href(&library)));
    drop(setup);
    let mut dom = visit(&stage, &path, "Content", |html| html.contains("kr-new")).await;
    interact(&mut dom, "kr-new", None);
    interact(&mut dom, "kr-kind-menu", None);
    interact(&mut dom, "kr-new-name", Some("Pick a game"));
    reach(&mut dom, "the open games option", |html| {
        html.contains("Your open games")
    })
    .await;
    crate::route_tests::content::select(&mut dom, "kr-new-kind-option-games", "games");
    assert!(!dioxus::ssr::render(&dom).contains("First item in it"));
    interact(&mut dom, "kr-start", None);
    reach(
        &mut dom,
        "the menu, items and routes saved together",
        |html| {
            html.contains("kr-cell-12")
                && html.contains(">Saved<")
                && html.contains("Publish 5 changes")
        },
    )
    .await;
    let drafts = crate::kraken::collect(owner, "kraken.draft.list", json!({"environment":"dev"}))
        .await
        .unwrap();
    let changes = drafts
        .iter()
        .filter_map(|draft| draft["changes"].as_array())
        .filter(|rows| rows.iter().any(|row| row["schema"] == "atoll.menu"))
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].len(), 5);

    interact(&mut dom, "kr-publish", None);
    reach(&mut dom, "the review", |html| {
        html.contains("Review and publish")
            && !html.contains("Checking the changes")
            && !html.contains("Waiting for the comparison")
    })
    .await;
    interact(&mut dom, "kr-submit", None);
    reach(&mut dom, "the plan", |html| {
        html.contains("What will happen") && html.contains("Publish to Development")
    })
    .await;
    crate::route_tests::settings::press(&mut dom, "Publish to Development");
    reach(&mut dom, "the published version", |html| {
        html.contains("Published version") && html.contains("to Development")
    })
    .await;

    let env = read("kraken.environment.get", json!({"environment":"dev"})).await;
    let release = read("kraken.release.get", json!({"release_id":env["active"]})).await;
    let pins = release["content"].as_object().unwrap();
    let payload = async |pin: &Value| {
        read(
            "kraken.entry.get",
            json!({"id":pin["id"],"revision":pin["revision"]}),
        )
        .await["payload"]
            .clone()
    };
    let menu = payload(
        pins.values()
            .find(|row| row["key"] == "studio:pick_a_game")
            .unwrap(),
    )
    .await;
    let compass = payload(&pins[menu["opened_by"][0].as_str().unwrap()]).await;
    assert_eq!(compass["material"], "minecraft:compass");
    let slots = menu["pages"][0]["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["action"]["network"], slots[1]["action"]["network"]);
    let settings = payload(&pins[slots[0]["action"]["network"].as_str().unwrap()]).await;
    for (slot, game, material) in [
        (&slots[0], hill, "minecraft:red_banner"),
        (&slots[1], sky, "minecraft:leather_boots"),
    ] {
        assert_eq!(slot["label"]["packaged"], game["name"]);
        let item = payload(&pins[slot["item"].as_str().unwrap()]).await;
        assert_eq!(item["material"], material);
        assert_eq!(slot["action"]["kind"], "transfer");
        let route = slot["action"]["route"].as_str().unwrap();
        assert_eq!(settings["routes"][route], game["live"]["group_id"]);
    }
}
