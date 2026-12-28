//! Full-router checks for servers. Shared fixtures live in the parent module.
use super::*;
use crate::{instances::GroupInfo, machines::tests::press};

fn mount(client: Client, path: &str) -> VirtualDom {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    dom
}

async fn groups(client: &Client, network: NetworkId) -> Vec<GroupInfo> {
    control::list(client, "group.list", json!({"network_id":network}))
        .await
        .unwrap()
}

#[tokio::test]
async fn the_directory_and_server_tabs_keep_the_network_and_the_viewers_rights() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let viewer = member(&owner, &store, &base, network, "viewer").await;
    let group = groups(&owner, network).await[0].id;
    let path = format!("/groups/{group}?network={network}");
    let mut dom = mount(viewer, &format!("/groups?network={network}"));
    let html = settle(&mut dom, "the server list", |s| {
        s.contains("harbor") && s.contains(&path)
    })
    .await;
    assert!(!html.contains("Add servers"));
    drop(dom);
    let mut directory = mount(owner.clone(), &format!("/groups?network={network}"));
    let joined = settle(
        &mut directory,
        "machines, servers and the menu of the page",
        |s| s.contains("machine=") && s.contains("servers-more-trigger") && s.contains(&path),
    )
    .await;
    // An empty line of players is no news. Its rules stay in the menu.
    assert!(!joined.contains("Nobody is waiting") && !joined.contains("waiting-players"));
    interact(&mut directory, "servers-more-trigger", None);
    assert!(dioxus::ssr::render(&directory).contains("Rules for waiting"));
    assert!(!joined.contains("Technical details"));
    drop(directory);
    open(
        &owner,
        &path,
        &["harbor", "Overview", "Console", "Files", "What happened"],
    )
    .await;
    let mut edit = mount(owner.clone(), &path);
    let overview = settle(&mut edit, "the server", |s| {
        s.contains("server-actions-trigger")
    })
    .await;
    // One server that always runs is ordinary. How many run stays in the menu.
    assert!(!overview.contains("Atoll keeps") && !overview.contains("server-rules"));
    assert!(!overview.contains("server-usual") && !overview.contains("tab=settings"));
    interact(&mut edit, "server-actions-trigger", None);
    assert!(dioxus::ssr::render(&edit).contains("How many run?"));
    interact(&mut edit, "server-actions-menu-item-0", None);
    let form = settle(&mut edit, "the scaling panel", |s| {
        s.contains("server-save")
    })
    .await;
    let disabled = |s: &str| {
        s.split('<').any(|tag| {
            tag.contains("id=\"server-save\"")
                && tag
                    .split('>')
                    .next()
                    .is_some_and(|attrs| attrs.contains("disabled"))
        })
    };
    assert!(disabled(&form));
    interact(&mut edit, "server-usual", Some("0"));
    settle(&mut edit, "a changed policy", |s| {
        s.contains("server-save") && !disabled(s)
    })
    .await;
    interact(&mut edit, "server-usual", Some("1"));
    assert!(disabled(&dioxus::ssr::render(&edit)));
    drop(edit);
    open(
        &owner,
        &format!("{path}&tab=settings"),
        &[
            "20 seats per copy",
            "How many run?",
            "Let Atoll decide",
            "Save",
        ],
    )
    .await;
    open(
        &owner,
        &format!("{path}&tab=history"),
        &[
            "What happened",
            "got a place on a machine.",
            "was requested.",
        ],
    )
    .await;
    let copies = control::list::<instances::Replica>(
        &owner,
        "instance.list",
        json!({"network_id":network,"group_id":group}),
    )
    .await
    .unwrap();
    let copy = copies[0].base.id;
    let scoped =
        Route::instance(Some(network), group, copy, Some("history"), None, None).to_string();
    open(
        &owner,
        &scoped,
        &[
            "harbor",
            "got a place on a machine.",
            "Console",
            "Files",
            "What happened",
        ],
    )
    .await;
    service.abort();
}

#[tokio::test]
async fn add_servers_requires_three_distinct_confirmations_and_opens_the_created_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service) = serve(&store, Limits::default()).await;
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let created = change(
        &owner,
        "network.create",
        json!({"name":"lagoon","budget":capacity}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(created["id"].clone()).unwrap();
    change(
        &owner,
        "environment.create",
        json!({"network_id":network,"name":"preview"}),
    )
    .await;
    change(
        &owner,
        "node.register",
        json!({"network_id":network,"name":"local","credential_id":TokenId::generate(),
        "capacity":capacity,"ports":[{"first":27000,"last":27001}]}),
    )
    .await;
    let starter = change(
        &owner,
        "template.create",
        json!({"network_id":network,"name":"lobby"}),
    )
    .await;
    let resources = json!({"cpu_millis":500,"memory_mib":512});
    change(&owner,"template.publish",json!({"network_id":network,"template_id":starter["id"],
        "manifest":{"runtime_digest":store.blobs().put(b"atoll:local-server:v1").unwrap(),
        "configuration":store.blobs().put(b"flat").unwrap(),"protocol":779,"distro":"lobby","capacity":{"players":20},
        "resources":{"steady":resources,"startup":resources}}})).await;
    let mut dom = mount(owner.clone(), &format!("/groups?network={network}"));
    settle(&mut dom, "the list", |s| {
        s.contains("Add a server to give players") && s.contains("add-servers")
    })
    .await;
    interact(&mut dom, "add-servers", None);
    press(&mut dom, "Name it");
    settle(&mut dom, "the name and available environments", |s| {
        s.contains("server-name")
            && !s.contains("Loading Server settings")
            && !s.contains("aria-busy=\"true\"")
    })
    .await;
    interact(&mut dom, "server-name", Some("Night road"));
    press(&mut dom, "Choose how many players");
    interact(&mut dom, "server-seats", Some("12"));
    press(&mut dom, "What will happen");
    for action in [
        "Reserve night-road",
        "Save settings for night-road",
        "Add night-road",
    ] {
        settle(&mut dom, action, |s| {
            s.contains(action) && !s.contains("Reconnect before confirming")
        })
        .await;
        assert!(groups(&owner, network).await.is_empty());
        press(&mut dom, action);
    }
    settle(&mut dom, "the newly created server", |s| {
        s.contains("night-road") && s.contains("Overview") && s.contains("server-actions-trigger")
    })
    .await;
    let saved = groups(&owner, network)
        .await
        .into_iter()
        .find(|g| g.name == "night-road")
        .unwrap();
    assert_eq!(saved.capacity.players, 12);
    assert_eq!(saved.kind.as_deref(), Some("lobby"));
    service.abort();
}

/// Supply the same readiness and routing evidence as a live node, without
/// starting a game process. There is room for the original and its replacement.
async fn ready_lobby(
    owner: &Client,
    base: &str,
    store: &Store,
    production: bool,
) -> (NetworkId, Value) {
    use atoll_types::{Scope, Timestamp};
    let room = json!({"cpu_millis":2000,"memory_mib":2048});
    let network = change(
        owner,
        "network.create",
        json!({"name":"coast","budget":room}),
    )
    .await;
    let network: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    change(
        owner,
        "environment.create",
        json!({"network_id":network,"name":"preview","production":production}),
    )
    .await;
    let identity = change(
        owner,
        "token.create",
        json!({
            "kind":"node","scope":Scope::Network(network),"label":"coast",
            "capabilities":["node.assignments","node.report"],
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(600))
        }),
    )
    .await;
    let machine = change(
        owner,
        "node.register",
        json!({
            "network_id":network,"name":"local","credential_id":identity["id"],
            "capacity":room,"ports":[{"first":27000,"last":27002}]
        }),
    )
    .await;
    let template = change(
        owner,
        "template.create",
        json!({"network_id":network,"name":"lobby"}),
    )
    .await;
    let size = json!({"cpu_millis":500,"memory_mib":512});
    change(owner,"template.publish",json!({"network_id":network,"template_id":template["id"],
        "manifest":{"runtime_digest":store.blobs().put(b"runtime").unwrap(),
        "configuration":store.blobs().put(b"config").unwrap(),"protocol":779,"distro":"lobby","capacity":{"players":20},
        "resources":{"steady":size,"startup":size}}})).await;
    change(
        owner,
        "group.create",
        json!({"network_id":network,"environment":"preview","kind":"lobby",
        "name":"pier","template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}}),
    )
    .await;
    let node = Client::new(base)
        .unwrap()
        .with_scope(Scope::Network(network))
        .bearer(identity["token"].as_str().unwrap());
    let reference = json!({"network_id":network,"node_id":machine["id"]});
    let work: Value = node
        .read("node.assignments", &reference)
        .await
        .unwrap()
        .output;
    let copy = &work["assignments"][0];
    for phase in ["preparing", "starting", "ready"] {
        let input = json!({"network_id":network,"node_id":machine["id"],"instance_id":copy["id"],
            "generation":copy["generation"],"phase":phase,"reason":"node_acknowledged"});
        let plan = node.plan("node.report", &input).await.unwrap();
        node.apply::<Value>("node.report", &input, plan.plan_id, None)
            .await
            .unwrap();
    }
    let work: Value = node
        .read("node.assignments", &reference)
        .await
        .unwrap()
        .output;
    let metrics = json!({
        "tick_count":5,"tps_milli":20000,"tick_ns":100000,"command_ns":0,"content_ns":0,
        "simulation_ns":0,"end_event_ns":0,"scheduling_delay_ns":0,"missed_deadlines":0,
        "command_queue_depth":0,"players":0,"participants":0,"entities":0,"loaded_chunks":0,
        "outbound_queue_bytes":0,"rss_bytes":512,"cpu_time_ms":0
    });
    let instance = json!({
        "instance_id":copy["id"],"generation":copy["generation"],"live":true,
        "ready":true,"cpu_millis":100,"rss_bytes":512,"attempts":1,"limits_enforced":false,
        "runtime":{"phase":"ready","capabilities":["java","velocity"],"connection_limit":20,
            "participant_limit":20,"connections":0,"participants":0,"metrics":metrics}
    });
    let input = json!({
        "network_id":network,"node_id":machine["id"],"generation":work["generation"],
        "architecture":"test","labels":[],"logical_cpus":4,"total_memory_bytes":4_294_967_296_u64,
        "available_memory_bytes":3_221_225_472_u64,"cpu_millis":100,"cached_digests":[],
        "instances":[instance]
    });
    let plan = node.plan("node.heartbeat", &input).await.unwrap();
    node.apply::<Value>("node.heartbeat", &input, plan.plan_id, None)
        .await
        .unwrap();
    (network, machine["id"].clone())
}

#[tokio::test]
async fn one_restart_confirmation_and_a_placement_retry_publish_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let (network, machine) = ready_lobby(&owner, &base, &store, false).await;
    let group = groups(&owner, network).await[0].id;
    let placement =
        |cordoned: bool| json!({"network_id":network,"node_id":machine,"cordoned":cordoned});
    change(&owner, "node.cordon", placement(true)).await;
    let mut dom = mount(owner.clone(), &format!("/groups/{group}?network={network}"));
    settle(&mut dom, "the running lobby", |s| {
        s.contains("0 of 20 players") && s.contains("Restart")
    })
    .await;
    press(&mut dom, "Restart");
    let review = settle(&mut dom, "one restart question", |s| {
        s.contains("Restart pier?")
            && s.contains("Nobody is on it.")
            && !s.contains("Reconnect before confirming")
    })
    .await;
    assert!(!review.contains("Prepare to restart"));
    press(&mut dom, "Restart");
    settle(&mut dom, "a saved version with no room to restart", |s| {
        s.contains("Version 2 was saved.") && s.contains("restart-retry")
    })
    .await;
    assert!(groups(&owner, network).await[0].rollout.is_none());
    change(&owner, "node.cordon", placement(false)).await;
    press(&mut dom, "Try again");
    settle(&mut dom, "the accepted restart", |s| s.contains("Updating")).await;
    let result: Value = owner
        .read("group.get", &json!({"network_id":network,"group_id":group}))
        .await
        .unwrap()
        .output;
    assert_eq!(result["rollout"]["from"], 1);
    assert_eq!(result["rollout"]["to"], 2);
    service.abort();
}

#[tokio::test]
async fn a_production_restart_waits_for_the_extra_approval_after_saving() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let (network, _) = ready_lobby(&owner, &base, &store, true).await;
    let group = groups(&owner, network).await[0].id;
    let mut dom = mount(owner.clone(), &format!("/groups/{group}?network={network}"));
    settle(&mut dom, "the running lobby", |s| {
        s.contains("0 of 20 players") && s.contains("Restart")
    })
    .await;
    press(&mut dom, "Restart");
    settle(&mut dom, "the first decision", |s| {
        s.contains("Nobody is on it.") && !s.contains("Reconnect before confirming")
    })
    .await;
    press(&mut dom, "Restart");
    settle(&mut dom, "the new approval requirement", |s| {
        s.contains("Version 2 was saved.") && s.contains("permission to make live changes")
    })
    .await;
    assert!(groups(&owner, network).await[0].rollout.is_none());
    press(&mut dom, "Cancel");
    assert!(groups(&owner, network).await[0].rollout.is_none());
    service.abort();
}
