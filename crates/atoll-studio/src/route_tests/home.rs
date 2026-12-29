use super::*;
#[tokio::test]
async fn fresh_loads_use_the_requested_route_and_exact_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let catalog = client.discover().await.unwrap();
    let topics = live::topics(&catalog);
    assert!(topics.iter().any(|name| name == "group.scale"));
    let jobs: Vec<_> = catalog
        .into_iter()
        .filter(|op| op.name == "job.cancel")
        .collect();
    assert!(live::topics(&jobs).is_empty());
    open(
        &client,
        "/operations/player.lookup",
        &["Developer console", "No networks yet", "Create a network"],
    )
    .await;
    open(
        &client,
        "/overview",
        &["Create a network", "No networks yet"],
    )
    .await;
    let id = sample_network(&client, &store).await;
    let lookup = "/operations/player.lookup".parse::<Route>().unwrap();
    assert_eq!(
        lookup.with_network(Some(id)),
        Route::operations(Some(id), "player.lookup".into())
    );
    for network in [None, Some(id)] {
        let query = network
            .map(|id| format!("?network={id}"))
            .unwrap_or_default();
        for path in ["/", "/index.html", "/overview"] {
            let path = format!("{path}{query}");
            open(
                &client,
                &path,
                &[
                    "lagoon",
                    "Network overview",
                    "aria-label=\"Find a page, a player or an action\"",
                ],
            )
            .await;
        }
        // The catalog can open without a preselected operation. A direct
        // operation link must still open its input and action in this scope.
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
            "/operations{query}"
        )));
        let mut catalog = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        catalog.rebuild_in_place();
        settle(&mut catalog, "the scoped operation search", |html| {
            html.contains("Developer console")
                && html.contains("lagoon")
                && (html.contains("Find an operation") || html.contains("Filter operations"))
        })
        .await;
        drop(catalog);
        open(
            &client,
            &format!("/operations/system.info{query}"),
            &["Developer console", "No input required.", "Run query"],
        )
        .await;
        open(
            &client,
            &format!("/operations/player.lookup{query}"),
            &["Developer console", "players.read", "Run query", "lagoon"],
        )
        .await;
        open(
            &client,
            &format!("/operations/unknown-name{query}"),
            &["Developer console", "Operation not found"],
        )
        .await;
    }
    open(
        &client,
        "/operations/player.lookup?network=invalid",
        &["Unknown network ID"],
    )
    .await;

    // Without a role in any network, only somebody who knows an ID gets on.
    let password = OperationId::generate().to_string();
    let account = change(
        &client,
        "account.create",
        json!({"handle":"scoped","display_name":"Scoped","password":password}),
    )
    .await;
    let auth = Authenticator::new(store.clone());
    auth.reset_password("scoped", &password).unwrap();
    let session = auth.login("scoped", &password, "fixture").unwrap();
    let restricted = client.clone().cookie(session.token);
    open(
        &restricted,
        "/operations/player.lookup",
        &["Choose a network", "Enter network ID"],
    )
    .await;
    change(
        &client,
        "role.assign",
        json!({"account_id":account,"role":"owner","scope":Scope::Network(id)}),
    )
    .await;
    for query in [String::new(), format!("?network={id}")] {
        open(
            &restricted,
            &format!("/operations/player.lookup{query}"),
            &["lagoon", "players.read", "Run query"],
        )
        .await;
    }
    server.abort();
}

#[tokio::test]
async fn closing_first_steps_shows_the_scoped_readings_without_installation_tiles() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&client, &store).await;
    change(
        &client.clone().with_scope(Scope::Network(network)),
        "template.create",
        json!({"network_id":network,"name":"standby"}),
    )
    .await;
    // A quiet dashboard can produce more than 200 successful reads between
    // two visits. Older hosts have only the bounded client-side fallback.
    use atoll_ops::{
        AuditSink, PrincipalKind,
        audit::{AuditQuery, AuditRow, Outcome},
    };
    if serde_json::from_value::<AuditQuery>(json!({"changes": true})).is_ok() {
        store
            .write(|tx| {
                for _ in 0..220 {
                    atoll_auth::AuditLog
                        .access(
                            tx,
                            AuditRow {
                                actor: "local".into(),
                                kind: PrincipalKind::Local,
                                delegation: None,
                                operation: "instance.list".into(),
                                scope: format!("network:{network}"),
                                target: "instances".into(),
                                request_id: OperationId::generate(),
                                timestamp: atoll_types::Timestamp::now(),
                                outcome: Outcome::Success,
                                metadata: Default::default(),
                            },
                        )
                        .unwrap();
                }
                Ok(())
            })
            .unwrap();
    }
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "first steps or refresh error", |html| {
        html.contains("First steps") || html.contains("Some information is missing")
    })
    .await;
    assert!(!html.contains("Some information is missing"), "{html}");
    assert!(html.contains("Give someone else access") && !html.contains("players online"));
    interact(&mut dom, "home-dismiss-steps", None);
    let html = settle(&mut dom, "Home readings", |html| {
        html.contains("players online") && html.contains("added a server template")
    })
    .await;
    assert!(html.contains("games open"), "{html}");
    // A network made today without an open game has nothing to back up yet.
    assert!(!html.contains("There is no backup"), "{html}");
    assert!(
        !html.contains("First steps")
            && !html.contains("Control uptime")
            && !html.contains("Authorized operations")
    );
    assert!(html.contains("Latest changes") && html.contains("Show all"));
    interact(&mut dom, "home-all-changes", None);
    let history = settle(&mut dom, "the network’s change history", |html| {
        html.matches("added a server template").count() == 2
    })
    .await;
    assert!(history.contains("home-history"));
    server.abort();
}

fn badge(html: &str) -> Option<&str> {
    let nav = html.split_once("aria-label=\"Primary\"")?.1;
    let home = nav.split_once(">Home<")?.1.split_once("</a>")?.0;
    home.split('>')
        .filter_map(|part| part.split('<').next())
        .find(|text| text.parse::<u32>().is_ok())
}

#[tokio::test]
async fn the_number_at_home_is_the_same_on_home_and_on_every_other_page() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let count = |path: &'static str| {
        let owner = owner.clone();
        async move {
            let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
                "{path}?network={network}"
            )));
            let mut dom = VirtualDom::new(App)
                .with_root_context(history)
                .with_root_context(owner);
            dom.rebuild_in_place();
            let html = settle(&mut dom, "the number at Home", |html| badge(html).is_some()).await;
            badge(&html).unwrap().to_owned()
        }
    };
    for _ in 0..2 {
        store
            .write(|tx| {
                atoll_moderation::cases::open(
                    tx,
                    network,
                    atoll_types::AccountId::generate(),
                    atoll_types::players::PlayerRef::generate(),
                    "Advertising".into(),
                    &[],
                    atoll_types::Timestamp::now(),
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
    }
    // An expiring token is known to Home alone, like a missing backup.
    change(
        &owner,
        "token.create",
        json!({"kind":"node","label":"build robot","scope":Scope::Network(network),
            "capabilities":["node.assignments","node.report"],
            "expires_at":atoll_types::Timestamp::now().checked_add(Duration::from_secs(3600))}),
    )
    .await;
    assert_eq!(count("/overview").await, "3");
    assert_eq!(count("/settings").await, "3");
    assert_eq!(count("/groups").await, "3");
    server.abort();
}

#[tokio::test]
async fn the_first_step_opens_the_new_game_dialog() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = super::games::with_templates(&store).await;
    let network = sample_network(&owner, &store).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner);
    dom.rebuild_in_place();
    settle(&mut dom, "the first steps", |html| {
        html.contains("home-step-game")
    })
    .await;
    interact(&mut dom, "home-step-game", None);
    settle(&mut dom, "the New game dialog", |html| {
        html.contains("What should it be like?")
    })
    .await;
    server.abort();
}

#[tokio::test]
async fn the_home_report_names_the_subject_and_opens_that_case() {
    use atoll_auth::players::Subject;
    use atoll_types::{
        InstanceId,
        players::{Destination, Profile},
    };

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server) = serve(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let auth = Authenticator::new(store.clone());
    let login = auth
        .player_login(
            Subject {
                network,
                player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
            },
            Profile {
                name: "Guest33".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap();
    let client = owner.clone().with_scope(Scope::Network(network));
    let player = client
        .read::<Value>("player.lookup", &json!({"name":"Guest33"}))
        .await
        .unwrap()
        .output;
    let report = change(
        &client,
        "moderation.case.open",
        json!({"subject":player,"reason":"Advertising in chat","evidence":[]}),
    )
    .await;
    let case = report["case_id"].as_str().unwrap();
    let reference = serde_json::from_value(player).unwrap();
    let ticket = store
        .write(|tx| {
            use atoll_moderation::support;
            let sent = support::send(
                tx,
                network,
                reference,
                OperationId::generate(),
                "My best time is missing",
                support::Via::Game,
                atoll_types::Timestamp::now(),
            )?;
            Ok(sent.ticket)
        })
        .unwrap();
    auth.player_disconnect(login.subject(), login.session().epoch)
        .unwrap();
    open(
        &owner,
        &format!("/overview?network={network}"),
        &[
            "Guest33 was reported",
            "Advertising in chat",
            &format!("case={case}"),
            "Guest33:",
            "My best time is missing",
            "Answer",
            &format!("case={ticket}"),
        ],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn the_open_report_list_used_by_home_follows_every_cursor() {
    use atoll_store::Storage;
    use atoll_types::{AccountId, Timestamp, insights::CaseRow, players::PlayerRef};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(
        &store,
        Limits {
            page_size: 25,
            ..Limits::default()
        },
    )
    .await;
    let network = sample_network(&owner, &store).await;
    store
        .write(|tx| {
            let staff = AccountId::generate();
            for _ in 0..101 {
                atoll_moderation::cases::open(
                    tx,
                    network,
                    staff,
                    PlayerRef::generate(),
                    "Private report".into(),
                    &[],
                    Timestamp::now(),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let rows = crate::control::list::<CaseRow>(
        &owner.with_scope(Scope::Network(network)),
        "insights.cases",
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(rows.len(), 101);
    server.abort();
}
