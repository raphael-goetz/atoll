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
