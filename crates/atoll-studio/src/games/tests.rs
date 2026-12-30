use super::{Route, game_route};

#[test]
fn a_new_game_starts_with_the_template_for_one_and_ends_with_the_example() {
    let mut names = ["ghost-house", "sumo", "ring", "capture", "arena", "parkour"];
    names.sort_by_key(|name| super::place(name));
    let order = ["parkour", "capture", "ring", "sumo", "arena", "ghost-house"];
    assert_eq!(names, order);
}

#[test]
fn an_address_says_who_can_use_it() {
    use super::reach;
    let local = Some("Only from this computer.");
    assert_eq!(reach("play.localhost:25566", true), local);
    assert_eq!(
        reach("192.168.1.20:25565", false),
        Some("Only from your own network.")
    );
    assert_eq!(reach("play.example:25566", false), None);
    assert_eq!(reach("play.example", false), None);
}

#[test]
fn public_and_private_games_copy_only_their_own_routable_proxy_addresses() {
    let public = atoll_types::GroupId::generate();
    let private = atoll_types::GroupId::generate();
    let closed = atoll_types::GroupId::generate();
    let join = serde_json::from_value(serde_json::json!({
        "address":"127.0.0.1:25566","local_only":true,
        "hosts":[
            {"group_id":public,"selection":"deny","address":"blocked.localhost:25566","room":true,"local_only":true},
            {"group_id":public,"selection":"game","address":"play-hill.localhost:25566","room":true,"local_only":true},
            {"group_id":private,"selection":"game","address":"game-hill.localhost:25566","room":true,"local_only":true},
            {"group_id":closed,"selection":"game","address":null,"room":true,"local_only":true}
        ]
    })).unwrap();
    let render = |group, private| {
        dioxus::ssr::render_element(super::join_field(Some(&join), group, private))
    };
    let live = render(public, false);
    assert!(live.contains("play-hill.localhost:25566") && live.contains("Straight into this game"));
    assert!(
        !live.contains("blocked") && !live.contains("game-hill") && !live.contains("127.0.0.1")
    );
    let test = render(private, true);
    assert!(
        test.contains("game-hill.localhost:25566") && test.contains("Address of your private copy")
    );
    assert!(!test.contains("play-hill"));
    assert!(!render(closed, false).contains("Straight into this game"));
    assert!(!render(atoll_types::GroupId::generate(), false).contains("Straight into this game"));
    assert!(
        !dioxus::ssr::render_element(super::join_field(None, public, false))
            .contains("Straight into this game")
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
