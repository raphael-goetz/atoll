use super::{Route, game_route};

#[test]
fn game_links_keep_the_network_game_and_tab() {
    let id = atoll_types::NetworkId::generate();
    let route = game_route(Some(id), "hill", "versions");
    let url = route.to_string();
    assert!(url.starts_with("/games/hill?"));
    assert_eq!(url.parse::<Route>().unwrap(), route);
    assert_eq!(
        game_route(Some(id), "../other", "rules"),
        Route::games(Some(id), None)
    );
    assert_eq!(
        "/games/hill".parse::<Route>().unwrap(),
        Route::games(None, Some("hill".into()))
    );
}
