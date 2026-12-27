use super::{Route, game_route};

#[test]
fn public_and_private_games_copy_only_their_own_routable_proxy_addresses() {
    let public = atoll_types::GroupId::generate();
    let private = atoll_types::GroupId::generate();
    let closed = atoll_types::GroupId::generate();
    let join = serde_json::from_value(serde_json::json!({
        "address":"127.0.0.1:25566","local_only":true,
        "hosts":[
            {"group_id":public,"selection":"deny","address":"blocked.localhost:25566","room":true,"local_only":true},
            {"group_id":public,"selection":"group","address":"play-hill.localhost:25566","room":true,"local_only":true},
            {"group_id":private,"selection":"group","address":"game-hill.localhost:25566","room":true,"local_only":true},
            {"group_id":closed,"selection":"group","address":null,"room":true,"local_only":true}
        ]
    })).unwrap();
    let render = |group, private| {
        dioxus::ssr::render_element(super::join_field(Some(&join), group, private))
    };
    let live = render(public, false);
    assert!(live.contains("play-hill.localhost:25566") && live.contains("Players join at"));
    assert!(
        !live.contains("blocked") && !live.contains("game-hill") && !live.contains("127.0.0.1")
    );
    let test = render(private, true);
    assert!(test.contains("game-hill.localhost:25566") && test.contains("Test address"));
    assert!(!test.contains("play-hill"));
    assert!(!render(closed, false).contains("Players join at"));
    assert!(!render(atoll_types::GroupId::generate(), false).contains("Players join at"));
    assert!(
        !dioxus::ssr::render_element(super::join_field(None, public, false))
            .contains("Players join at")
    );
}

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
