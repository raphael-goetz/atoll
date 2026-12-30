//! The search box, from the typed text to the page or panel it opens.
use super::*;

/// Open the search box and type.
async fn search(dom: &mut VirtualDom, text: &str) {
    interact(dom, "ui-find", None);
    settle(dom, "the search box", |html| {
        html.contains("ui-commands-search")
    })
    .await;
    interact(dom, "ui-commands-search", Some(text));
}

async fn mount(client: &Client, path: &str) -> (VirtualDom, Rc<dyn History>) {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, path, |html| {
        html.contains("ui-find") && html.contains("lagoon")
    })
    .await;
    (dom, history)
}

#[tokio::test]
async fn a_name_opens_the_panel_from_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, reference, server) = crate::staff::tests::player_pages(&store).await;
    for page in ["/groups", "/settings/appearance", "/chat"] {
        let path = format!("{page}?network={network}");
        let (mut dom, history) = mount(&owner, &path).await;
        search(&mut dom, "dive").await;
        settle(&mut dom, "the player who is online", |html| {
            html.contains("ui-commands-option-online-0")
        })
        .await;
        interact(&mut dom, "ui-commands-option-online-0", None);
        let html = settle(&mut dom, &format!("the panel from {page}"), |html| {
            html.contains("class=\"players-profile\"") && html.contains("First seen")
        })
        .await;
        assert!(!html.contains("ui-commands-search"));
        let address = history.current_route();
        assert!(address.contains(&reference.to_string()) && !address.contains("Diver"));
        // Chat stays behind the panel. Another page gives way to Players.
        assert_eq!(address.starts_with(&path), page == "/chat", "{address}");
    }
    server.abort();
}

#[tokio::test]
async fn search_checks_beyond_the_first_500_before_offering_an_online_player() {
    use atoll_auth::players::Subject;
    use atoll_types::{
        InstanceId, Scope,
        players::{Destination, PlayerRef, Profile},
    };

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let auth = Authenticator::new(store.clone());
    let destination = Destination {
        proxy: InstanceId::generate(),
        backend: InstanceId::generate(),
        world: "beach".into(),
    };
    // The two waves straddle the directory limit. Even a search for
    // "Reef" is capped, but "ReefWave" should find both.
    let names = (0..499)
        .map(|i| format!("Reef{i:03}"))
        .chain(["ReefWaveEast", "ReefWaveWest", "Zenith"].map(String::from));
    for (i, name) in names.enumerate() {
        auth.player_login(
            Subject {
                network,
                player: format!("00000000-0000-4000-8000-{i:012}").parse().unwrap(),
            },
            Profile { name, skin: None },
            destination.clone(),
        )
        .unwrap();
    }
    let target = owner
        .clone()
        .with_scope(Scope::Network(network))
        .read::<PlayerRef>("player.lookup", &json!({"name":"Zenith"}))
        .await
        .unwrap()
        .output;
    let (mut dom, history) = mount(&owner, &format!("/groups?network={network}")).await;
    search(&mut dom, "reef").await;
    let html = settle(&mut dom, "more matches than fit", |html| {
        html.contains("More players may match") && html.contains("Players, ReefWaveEast, Online")
    })
    .await;
    assert!(!html.contains("earlier-players"));
    interact(&mut dom, "ui-commands-search", Some("ReefWav"));
    let checking = dioxus::ssr::render(&dom);
    assert!(
        !checking.contains("Players, ReefWaveEast, Online")
            || checking.contains("Players, ReefWaveWest, Online")
    );
    let html = settle(&mut dom, "both matches", |html| {
        html.contains("Players, ReefWaveEast, Online")
            && html.contains("Players, ReefWaveWest, Online")
    })
    .await;
    assert!(!html.contains("More players may match"));
    interact(&mut dom, "ui-commands-search", Some("Missing"));
    settle(&mut dom, "a complete miss", |html| {
        html.contains("Look for “Missing” among earlier players")
    })
    .await;
    interact(&mut dom, "ui-commands-search", Some("Zen"));
    assert!(!dioxus::ssr::render(&dom).contains("earlier-players"));
    let html = settle(&mut dom, "the last name", |html| {
        html.contains("Players, Zenith, Online")
    })
    .await;
    assert!(!html.contains("earlier-players") && !html.contains("ReefWave"));
    interact(&mut dom, "ui-commands-option-online-0", None);
    settle(&mut dom, "the selected player", |html| {
        html.contains("class=\"players-profile\"")
    })
    .await;
    let address = history.current_route();
    assert!(address.contains(&target.to_string()) && !address.contains("Zen"));
    server.abort();
}

#[tokio::test]
async fn an_earlier_player_and_the_player_actions_lead_to_the_search_on_players() {
    use atoll_auth::players::Subject;
    use atoll_types::{
        InstanceId,
        players::{Destination, Profile},
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let subject = Subject {
        network,
        player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
    };
    let auth = Authenticator::new(store.clone());
    let login = auth
        .player_login(
            subject,
            Profile {
                name: "Windward".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "beach".into(),
            },
        )
        .unwrap();
    auth.player_disconnect(subject, login.session().epoch)
        .unwrap();

    let start = format!("/groups?network={network}");
    let (mut dom, history) = mount(&owner, &start).await;
    search(&mut dom, "Windw").await;
    let html = settle(&mut dom, "the way to earlier players", |html| {
        html.contains("Look for “Windw” among earlier players")
    })
    .await;
    // It is the last line, whatever else the text finds.
    let last = html.rsplit_once("role=\"option\"").unwrap().1;
    assert!(last.contains("among earlier players"));
    interact(&mut dom, "ui-commands-option-earlier-players", None);
    let html = settle(&mut dom, "the earlier player in the list", |html| {
        html.contains("player-directory") && html.contains("Windward")
    })
    .await;
    assert!(html.contains("value=\"Windw\""), "{html}");
    let players = history.current_route();
    assert!(players.contains("/players") && !players.contains("Windw"));

    // Both actions empty the field and never open a form with raw fields.
    for (text, option) in [
        ("find a player", "ui-commands-option-find-player"),
        ("ban", "ui-commands-option-restrict-player"),
    ] {
        let (mut dom, history) = mount(&owner, &start).await;
        search(&mut dom, text).await;
        settle(&mut dom, text, |html| html.contains(option)).await;
        interact(&mut dom, option, None);
        settle(&mut dom, "the search on Players", |html| {
            html.contains("id=\"player-name\"") && html.contains("Windward")
        })
        .await;
        assert_eq!(history.current_route(), players);
    }

    // Somebody who may not kick or ban is not offered it.
    let builder = member(&owner, &store, &base, network, "builder").await;
    let (mut dom, _) = mount(&builder, &start).await;
    search(&mut dom, "ban").await;
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("restrict-player") && !html.contains("Kick, mute or ban"));
    server.abort();
}

#[tokio::test]
async fn the_machine_has_one_page_and_two_ways_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let start = format!("/overview?network={network}");
    for (text, option, label) in [
        (
            "how full",
            "ui-commands-option-how-full",
            "Do, See how full the machine is",
        ),
        // The only machine gives its place the name, and the old name finds it.
        (
            "machines",
            "ui-commands-option-page-machines",
            "Go to, local",
        ),
    ] {
        let (mut dom, history) = mount(&client, &start).await;
        search(&mut dom, text).await;
        settle(&mut dom, label, |html| {
            assert!(!html.contains("Go to, Machines"));
            html.contains(option) && html.contains(label)
        })
        .await;
        interact(&mut dom, option, None);
        settle(&mut dom, "the machine beside its servers", |html| {
            html.contains(">Servers</h1>")
                && html.contains("ui-side-panel")
                && html.contains(">local</h2>")
                && html.contains("Atoll may use")
        })
        .await;
        assert!(history.current_route().starts_with("/machines?"));
    }
    server.abort();
}

#[tokio::test]
async fn backups_and_joining_are_found_by_name_and_only_by_who_may_see_them() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let start = format!("/groups?network={network}");
    let option = "ui-commands-option-page-backups";
    let (mut dom, history) = mount(&owner, &start).await;
    search(&mut dom, "backup").await;
    settle(&mut dom, "Backups", |html| html.contains(option)).await;
    interact(&mut dom, option, None);
    settle(&mut dom, "the page with the backups", |html| {
        html.contains(">This installation</h1>") && html.contains("ackups")
    })
    .await;
    assert!(history.current_route().starts_with("/settings/networks?"));

    for (text, option) in [
        ("friends", "ui-commands-option-let-friends-join"),
        ("whitelist", "ui-commands-option-page-who-can-join"),
    ] {
        let (mut dom, history) = mount(&owner, &start).await;
        search(&mut dom, text).await;
        settle(&mut dom, text, |html| html.contains(option)).await;
        interact(&mut dom, option, None);
        settle(&mut dom, "the page about joining", |html| {
            html.contains(">Joining</h1>") && html.contains("Who can join")
        })
        .await;
        assert!(history.current_route().starts_with("/settings/joining?"));
    }

    let moderator = member(&owner, &store, &base, network, "moderator").await;
    let (mut dom, _) = mount(&moderator, &start).await;
    search(&mut dom, "ban").await;
    settle(&mut dom, "the moderator’s own action", |html| {
        html.contains("Kick, mute or ban a player")
    })
    .await;
    interact(&mut dom, "ui-commands-search", Some("backup"));
    assert!(!dioxus::ssr::render(&dom).contains(option));
    server.abort();
}
