use super::*;
mod addresses;
mod keys;
mod search;
mod styles;

#[test]
fn the_asset_builder_includes_the_shared_studio_styles() {
    let css = crate::style::STUDIO_CSS;
    assert!(css.contains(".studio-entry") && css.contains(".studio-keys"));
}

#[test]
fn game_and_operation_names_cannot_escape_their_path_segment() {
    for name in ["", ".", "..", "a/b", "a?tab", "a#frag", "a\n"] {
        assert!(name.parse::<RouteName>().is_err(), "{name:?}");
    }
    assert_eq!(
        "island.v2".parse::<RouteName>().unwrap().to_string(),
        "island.v2"
    );
}

#[test]
fn filling_an_omitted_network_keeps_the_record_and_tab() {
    let id = NetworkId::generate();
    for path in [
        "/games/harbor?tab=history",
        "/support?case=example",
        "/groups/lobby?tab=console",
        "/operations/player.lookup",
    ] {
        let original: Route = path.parse().unwrap();
        let scoped = original.clone().in_network(id);
        assert_eq!(scoped.network(), Ok(Some(id)));
        assert_eq!(scoped.to_string().parse::<Route>().unwrap(), scoped);
        let mut cleared = scoped.clone().in_network(NetworkId::generate());
        assert_eq!(cleared, scoped, "never replace an explicit network");
        *cleared.network_field() = None;
        assert_eq!(cleared, original);
    }
}

#[tokio::test]
async fn one_network_replaces_the_unscoped_address_and_two_offer_one_menu() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let path = "/operations/player.lookup";
    let mount = || {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history.clone())
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        (dom, history)
    };
    let (mut dom, history) = mount();
    let html = settle(&mut dom, "the only network", |html| {
        html.contains("lagoon") && html.contains("Run query")
    })
    .await;
    assert!(!html.contains("studio-networks-trigger"));
    assert!(!html.contains("Choose a network"));
    assert_eq!(history.current_route(), format!("{path}?network={network}"));
    assert!(!history.can_go_back());
    drop(dom);
    change(
        &client,
        "network.create",
        json!({
            "name":"pier", "budget":{"cpu_millis":1000,"memory_mib":1024}
        }),
    )
    .await;
    let (mut dom, history) = mount();
    let html = settle(&mut dom, "a network choice", |html| {
        html.contains("studio-networks-trigger") && html.contains("Choose a network")
    })
    .await;
    assert!(!html.contains("required-network"));
    // Dioxus can serialize an empty query with a trailing question mark.
    // Choosing between networks must leave both the route and history alone.
    assert_eq!(
        history.current_route().parse::<Route>().unwrap(),
        path.parse::<Route>().unwrap()
    );
    assert!(!history.can_go_back());
    interact(&mut dom, "studio-networks-trigger", None);
    let html = settle(&mut dom, "both visible networks", |html| {
        html.contains("lagoon") && html.contains("pier")
    })
    .await;
    assert!(html.contains(&format!("href=\"{path}?network={network}\"")));
    server.abort();
}
#[test]
fn shared_links_pass_studio_routes_to_the_shell() {
    use atoll_ui::{Button, DataTable, ReadState, ShellNavigation, TableRow};
    let mut dom = VirtualDom::new(|| {
        let mut path = use_signal(String::new);
        use_context_provider(|| ShellNavigation(EventHandler::new(move |url| path.set(url))));
        rsx! {
            Button { id: "overview-link", label: "Overview", href: "/overview", shell_link: true }
            DataTable { id: "explorer", title: "Content", primary: "Key", columns: vec![], shell_links: true,
                rows: ReadState::Ready(vec![TableRow { id: "entry".into(), label: "Greeting".into(),
                    href: "/entry".into(), cells: vec![], actions: vec![], selected: false }]), on_intent: |_| {} }
            output { "{path}" }
        }
    });
    let mount = dom.rebuild_to_vec();
    click(&mut dom, &mount, "overview-link");
    assert!(dioxus::ssr::render(&dom).contains("<output>/overview</output>"));
    click(&mut dom, &mount, "explorer-link-entry");
    assert!(dioxus::ssr::render(&dom).contains("<output>/entry</output>"));
}

#[tokio::test]
async fn request_limit_preserves_the_link_and_explains_the_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(
        &store,
        Limits {
            session_requests_per_minute: 0,
            ..Limits::default()
        },
    )
    .await;
    open(
        &client,
        "/operations/player.lookup",
        &["Waiting for a request slot", "retry automatically"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn the_header_offers_tern_only_to_sessions_that_may_use_it() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let path = format!("/overview?network={id}");
    // The bootstrap owner holds assistant.use through its built-in role.
    open(
        &owner,
        &path,
        &["Network overview", "studio-assistant-open"],
    )
    .await;

    let password = OperationId::generate().to_string();
    let account = change(
        &owner,
        "account.create",
        json!({"handle":"viewer","display_name":"Viewer","password":password}),
    )
    .await;
    change(
        &owner,
        "role.assign",
        json!({"account_id":account,"scope":{"network":id},"role":"viewer"}),
    )
    .await;
    let auth = Authenticator::new(store.clone());
    auth.reset_password("viewer", &password).unwrap();
    let token = auth.login("viewer", &password, "fixture").unwrap().token;
    let viewer = Client::new(&base).unwrap().cookie(token);
    open(
        &viewer,
        &path,
        &["Network overview", "studio-account-trigger"],
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(viewer);
    dom.rebuild_in_place();
    timeout(Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains("studio-account-trigger") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    assert!(!dioxus::ssr::render(&dom).contains("studio-assistant-open"));
    interact(&mut dom, "studio-account-trigger", None);
    let menu = settle(&mut dom, "the viewer’s account", |html| {
        html.contains("Sign out")
    })
    .await;
    assert!(menu.contains("Signed in as <strong>viewer</strong>"));
    assert!(!menu.contains("Signed in as <strong>owner</strong>"));
    server.abort();
}

#[tokio::test]
async fn a_role_in_one_network_opens_it_and_two_are_offered_by_name() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let mut others = Vec::new();
    for name in ["reef", "trench"] {
        let input = json!({"name":name,"budget":{"cpu_millis":1000,"memory_mib":1024}});
        others.push(change(&owner, "network.create", input).await["id"].clone());
    }
    let viewer = member(&owner, &store, &base, network, "viewer").await;
    let mount = |path: String| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history.clone())
            .with_root_context(viewer.clone());
        dom.rebuild_in_place();
        (dom, history)
    };
    let (mut dom, history) = mount("/".into());
    let html = settle(&mut dom, "the only network of this person", |html| {
        html.contains("lagoon") && html.contains(">Servers<")
    })
    .await;
    assert_eq!(
        history.current_route(),
        format!("/overview?network={network}")
    );
    assert!(!html.contains("Choose a network"));
    // Nobody learns that there are others.
    assert!(!html.contains("reef") && !html.contains("trench"));
    drop(dom);

    let accounts = owner.read::<Vec<Value>>("account.list", &json!({})).await;
    let accounts = accounts.unwrap().output;
    let id = &accounts.iter().find(|a| a["handle"] == "viewer").unwrap()["id"];
    let second = json!({"account_id":id,"scope":{"network":others[0]},"role":"viewer"});
    change(&owner, "role.assign", second).await;
    let (mut dom, _) = mount("/".into());
    settle(&mut dom, "a choice of networks", |html| {
        html.contains("studio-networks-trigger") && html.contains("Choose a network")
    })
    .await;
    interact(&mut dom, "studio-networks-trigger", None);
    let html = dioxus::ssr::render(&dom);
    for (id, name) in [(json!(network), "lagoon"), (others[0].clone(), "reef")] {
        assert!(html.contains(name) && html.contains(id.as_str().unwrap()));
    }
    assert!(!html.contains("trench"));
    drop(dom);
    // The open network is withdrawn. Its page offers the one that is left.
    let (mut dom, _) = mount(format!("/overview?network={network}"));
    settle(&mut dom, "the open network", |html| {
        html.contains("lagoon") && html.contains(">Servers<")
    })
    .await;
    change(
        &owner,
        "role.assign",
        json!({"account_id":id,"scope":{"network":network},"role":"viewer","remove":true}),
    )
    .await;
    settle(&mut dom, "that the open network is gone", |html| {
        html.contains("Current network")
    })
    .await;
    interact(&mut dom, "studio-networks-trigger", None);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("reef") && html.contains(others[0].as_str().unwrap()));
    assert!(!html.contains("trench"));
    drop(dom);
    // Keep the session and open the plain address again. A stale network
    // choice must not win over the live list.
    let (mut dom, history) = mount("/".into());
    let html = settle(&mut dom, "the remaining network", |html| {
        html.contains("reef") && html.contains(">Servers<")
    })
    .await;
    assert_eq!(
        history.current_route(),
        format!("/overview?network={}", others[0].as_str().unwrap())
    );
    assert!(!html.contains("lagoon") && !html.contains("trench"));
    assert!(!html.contains("studio-networks-trigger"));
    server.abort();
}

#[tokio::test]
async fn the_frame_keeps_account_controls_in_one_menu_and_names_the_current_place() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/groups?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the current network", |html| {
        html.contains("lagoon") && html.contains("studio-account-trigger")
    })
    .await;
    let header = html
        .split_once("<header")
        .unwrap()
        .1
        .split_once("</header>")
        .unwrap()
        .0;
    for absent in [
        "Breadcrumbs",
        "studio-notifications",
        "Connected",
        "Sign out",
        "Theme",
        "Switch network",
        "Current host",
    ] {
        assert!(!header.contains(absent), "{absent}");
    }
    let nav = html
        .split_once("aria-label=\"Primary\"")
        .unwrap()
        .1
        .split_once("</nav>")
        .unwrap()
        .0;
    assert_eq!(nav.matches("aria-current=\"page\"").count(), 1);
    let mut rest = nav;
    for place in [
        "Home", "Games", "Servers", "Players", "Content", "Maps", "Settings",
    ] {
        rest = rest
            .split_once(&format!(">{place}<"))
            .unwrap_or_else(|| panic!("missing {place}"))
            .1;
    }
    assert!(!nav.contains("Players join at"));
    interact(&mut dom, "ui-find", None);
    let results = settle(&mut dom, "the seven places", |html| {
        html.contains("ui-commands-option-place-settings")
    })
    .await;
    assert_eq!(results.matches("id=\"ui-commands-option-place-").count(), 7);
    assert!(!results.contains("ui-commands-option-page-chat"));
    assert!(!results.contains("ui-commands-option-group.scale"));
    interact(&mut dom, "ui-commands-search", Some("harbor"));
    settle(&mut dom, "a server by name", |html| {
        html.contains("Do, Open harbor")
    })
    .await;
    interact(&mut dom, "ui-commands-search", Some("group."));
    let results = settle(&mut dom, "technical search", |html| {
        html.contains("ui-commands-option-group.scale")
    })
    .await;
    assert!(!results.contains("ui-commands-option-page-chat"));
    interact(&mut dom, "ui-commands-search", Some("chat"));
    interact(&mut dom, "ui-commands-option-page-chat", None);
    settle(&mut dom, "Chat", |html| html.contains("Chat filters")).await;
    interact(&mut dom, "studio-account-trigger", None);
    let html = settle(&mut dom, "account options", |html| {
        html.contains("Sign out")
    })
    .await;
    for item in [
        "Signed in as <strong>owner</strong>",
        "Dark",
        "Light",
        "System",
        "Show technical details",
        "Keyboard shortcuts",
    ] {
        assert!(html.contains(item), "{item}");
    }
    interact(&mut dom, "studio-shortcuts", None);
    settle(&mut dom, "shortcut guide", |html| {
        html.contains("Choose a result")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn the_account_menu_opens_with_a_press_and_closes_with_escape() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/groups?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let trigger = |html: &str| {
        let (before, after) = html.split_once("id=\"studio-account-trigger\"").unwrap();
        let tag = before.rsplit_once('<').unwrap().1.to_owned();
        let (rest, content) = after.split_once('>').unwrap();
        let content = content.split_once("</button>").unwrap().0;
        (format!("{tag}{rest}"), content.to_owned())
    };
    // Nobody is called "A" while the name is on its way.
    let named = settle(&mut dom, "the initial of the owner", |html| {
        if !html.contains("studio-account-trigger") {
            return false;
        }
        let shown = trigger(html).1;
        let named = shown.contains(">O<");
        assert!(named || shown.contains("<svg"), "{shown}");
        named
    })
    .await;
    // A browser turns Enter and Space on this element into a click.
    let (tag, _) = trigger(&named);
    assert!(tag.starts_with("button") && tag.contains("type=\"button\""));
    assert!(!tag.contains("disabled") && tag.contains("aria-expanded=\"false\""));
    for key in [Key::Escape, Key::Character("x".into())] {
        interact(&mut dom, "studio-account-trigger", None);
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("studio-account-panel"));
        assert!(trigger(&html).0.contains("aria-expanded=\"true\""));
        press_key(&mut dom, "studio-account", key.clone());
        let open = dioxus::ssr::render(&dom).contains("studio-account-panel");
        assert_eq!(open, key != Key::Escape);
    }
    // The button is a switch: a second press closes the menu.
    interact(&mut dom, "studio-account-trigger", None);
    assert!(!dioxus::ssr::render(&dom).contains("studio-account-panel"));
    server.abort();
}

#[tokio::test]
async fn the_latest_changes_open_from_search_without_a_bell_or_default_action() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/groups?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    settle(&mut dom, "the connected network", |html| {
        html.contains("lagoon") && html.contains("ui-find")
    })
    .await;
    interact(&mut dom, "ui-find", None);
    let html = settle(&mut dom, "the palette", |html| {
        html.contains("ui-commands-search")
    })
    .await;
    assert!(!html.contains("ui-commands-option-latest-changes"));
    interact(&mut dom, "ui-commands-search", Some("notifications"));
    settle(&mut dom, "Latest changes", |html| {
        html.contains("ui-commands-option-latest-changes")
    })
    .await;
    interact(&mut dom, "ui-commands-option-latest-changes", None);
    let html = settle(&mut dom, "the changes panel", |html| {
        html.contains("studio-changes") && html.contains("Latest changes")
    })
    .await;
    assert!(!html.contains("ui-commands-search"));
    server.abort();
}
