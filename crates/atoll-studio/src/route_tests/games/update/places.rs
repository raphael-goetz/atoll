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
