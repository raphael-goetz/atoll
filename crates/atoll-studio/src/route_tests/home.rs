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
        &["Operations console", "No networks yet", "Create a network"],
    )
    .await;
    open(&client, "/overview", &["Server groups", "No networks yet"]).await;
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
            open(
                &client,
                &format!("{path}{query}"),
                &[
                    "Network overview",
                    "harbor",
                    "1 Assigned",
                    "lagoon",
                    "aria-label=\"Search commands and groups\"",
                    "aria-label=\"Switch network, ",
                    "id=\"studio-notifications-trigger\"",
                    "id=\"server-topology\"",
                    "class=\"ui-instance-card\"",
                ],
            )
            .await;
        }
        for path in ["/operations", "/operations/system.info"] {
            open(
                &client,
                &format!("{path}{query}"),
                &["Operations console", "No input required.", "Run query"],
            )
            .await;
        }
        let lookup = if network.is_some() {
            ["Operations console", "players.read", "Run query", "lagoon"]
        } else {
            [
                "Operations console",
                "Choose a network",
                "required-network",
                "lagoon",
            ]
        };
        open(
            &client,
            &format!("/operations/player.lookup{query}"),
            &lookup,
        )
        .await;
        open(
            &client,
            &format!("/operations/unknown-name{query}"),
            &["Operations console", "Operation not found"],
        )
        .await;
    }
    open(
        &client,
        "/operations/player.lookup?network=invalid",
        &["Unknown network ID"],
    )
    .await;

    // A grant for just one network is invisible to installation discovery.
    // An operator can still enter the ID and see its authorized name.
    let password = OperationId::generate().to_string();
    let account = change(
        &client,
        "account.create",
        json!({"handle":"scoped","display_name":"Scoped","password":password}),
    )
    .await;
    change(
        &client,
        "role.assign",
        json!({"account_id":account,"role":"owner","scope":Scope::Network(id)}),
    )
    .await;
    let session = Authenticator::new(store.clone())
        .login("scoped", &password, "fixture")
        .unwrap();
    let restricted = client.cookie(session.token);
    open(
        &restricted,
        "/operations/player.lookup",
        &["Choose a network", "Enter network ID"],
    )
    .await;
    open(
        &restricted,
        &format!("/operations/player.lookup?network={id}"),
        &["lagoon", "players.read", "Run query"],
    )
    .await;
    server.abort();
}
