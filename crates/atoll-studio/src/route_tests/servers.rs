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
async fn saving_a_limit_cannot_replace_a_newer_idle_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let (network, _) = ready_lobby(&owner, &base, &store, false).await;
    let group = groups(&owner, network).await[0].id;
    let rules = |idle: u32| {
        json!({"network_id":network,"group_id":group,
            "policy":{"ready_buffer":{"ready":1,"max":2}},
            "counter":{"unit":"players","idle_seconds":idle}})
    };
    change(&owner, "group.scaling.set", rules(300)).await;
    let path = format!("/groups/{group}?network={network}&tab=settings");
    let mut dom = mount(owner.clone(), &path);
    settle(&mut dom, "limits", |s| ready(s, "server-maximum")).await;
    interact(&mut dom, "server-maximum", Some("3"));
    settle(&mut dom, "save", |s| ready(s, "server-save")).await;
    change(&owner, "group.scaling.set", rules(600)).await;
    interact(&mut dom, "server-save", None);
    let html = settle(&mut dom, "review", |s| {
        s.contains("Reload and review again") || s.contains("Save rules for pier")
    })
    .await;
    assert!(html.contains("Reload and review again"));
    service.abort();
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

/// A machine applies its own plan. Only the session of a person may say that
/// somebody looked at one.
async fn tell(node: &Client, operation: &str, input: &Value) {
    let plan = node.plan(operation, input).await.unwrap();
    node.apply::<Value>(operation, input, plan.plan_id, None)
        .await
        .unwrap();
}

/// A lobby with a place on a machine, and the identity of that machine.
struct Placed {
    network: NetworkId,
    machine: Value,
    node: Client,
    copy: Value,
}

impl Placed {
    /// What the machine says about the server, one step after the other.
    async fn report(&self, steps: &[(&str, &str)]) {
        for (phase, reason) in steps {
            let input = json!({"network_id":self.network,"node_id":self.machine,"instance_id":self.copy["id"],
                "generation":self.copy["generation"],"phase":phase,"reason":reason});
            tell(&self.node, "node.report", &input).await;
        }
    }

    async fn assignments(&self) -> Value {
        let reference = json!({"network_id":self.network,"node_id":self.machine});
        self.node
            .read("node.assignments", &reference)
            .await
            .unwrap()
            .output
    }
}

/// There is room for the original and its replacement.
async fn placed_lobby(owner: &Client, base: &str, store: &Store, production: bool) -> Placed {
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
    Placed {
        network,
        machine: machine["id"].clone(),
        node,
        copy: work["assignments"][0].clone(),
    }
}

/// Supply the same readiness and routing evidence as a live node, without
/// starting a game process.
async fn ready_lobby(
    owner: &Client,
    base: &str,
    store: &Store,
    production: bool,
) -> (NetworkId, Value) {
    let placed = placed_lobby(owner, base, store, production).await;
    let acknowledged = "node_acknowledged";
    placed
        .report(&[
            ("preparing", acknowledged),
            ("starting", acknowledged),
            ("ready", acknowledged),
        ])
        .await;
    let work = placed.assignments().await;
    let Placed {
        network,
        machine,
        node,
        copy,
    } = placed;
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
        "network_id":network,"node_id":machine,"generation":work["generation"],
        "architecture":"test","labels":[],"logical_cpus":4,"total_memory_bytes":4_294_967_296_u64,
        "available_memory_bytes":3_221_225_472_u64,"cpu_millis":100,"cached_digests":[],
        "instances":[instance]
    });
    tell(&node, "node.heartbeat", &input).await;
    (network, machine)
}

#[tokio::test]
async fn stopping_a_remembered_process_explains_why_its_replacement_was_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let placed = placed_lobby(&owner, &base, &store, false).await;
    let network = placed.network;
    let group = groups(&owner, network).await[0].id;
    let path = Route::group(Some(network), group).to_string();
    let mut dom = mount(owner.clone(), &path);
    settle(&mut dom, "the first copy", |s| {
        ready(s, "server-actions-trigger")
    })
    .await;
    interact(&mut dom, &Route::groups(Some(network)).to_string(), None);
    settle(&mut dom, "the server list", |s| s.contains(&path)).await;
    placed
        .report(&[
            ("preparing", "node_acknowledged"),
            ("starting", "node_acknowledged"),
            ("failed", "startup_timeout"),
        ])
        .await;
    change(
        &owner,
        "group.reconcile",
        json!({"network_id":network,"group_id":group}),
    )
    .await;
    let next = placed.assignments().await;
    interact(&mut dom, &path, None);
    interact(&mut dom, "server-actions-trigger", None);
    assert!(dioxus::ssr::render(&dom).contains("Stop now"));
    interact(&mut dom, "server-actions-menu-item-1", None);
    let html = settle(&mut dom, "the changed process", |s| {
        s.contains("This server restarted a moment ago.")
    })
    .await;
    assert!(!html.contains("role=\"dialog\""));
    assert_eq!(
        placed.assignments().await["assignments"],
        next["assignments"]
    );
    service.abort();
}

#[tokio::test]
async fn a_queue_receipt_does_not_confirm_execution() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let (network, _) = ready_lobby(&owner, &base, &store, false).await;
    let group = groups(&owner, network).await[0].id;
    let path = format!("/groups/{group}?network={network}&tab=console");
    let mut dom = mount(owner, &path);
    settle(&mut dom, "the prompt", |s| {
        s.contains("instance-console-input") && !s.contains("Commands paused")
    })
    .await;
    interact(&mut dom, "instance-console-input", Some("list"));
    press(&mut dom, "Run");
    let html = settle(&mut dom, "the receipt", |s| s.contains("Command queued.")).await;
    assert!(html.contains("data-level=\"Queued\""));
    assert!(!html.contains("data-level=\"Completed\""));
    service.abort();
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

/// The same host behind a line that loses the first answer to a confirmed
/// start. It keeps the mode of every request for one.
async fn on_a_bad_line(base: &str, token: &str) -> (Client, Seen, tokio::task::JoinHandle<()>) {
    use axum::{body::Bytes, extract::State, http, response::IntoResponse};
    let seen = Seen::default();
    let direct = Client::new(base).unwrap().cookie(token.to_owned());
    let state = (direct, seen.clone());
    let app = axum::Router::new()
        .route(
            "/v1/operations",
            axum::routing::get(|State((host, _)): State<(Client, Seen)>| async move {
                let items = host.discover().await.unwrap();
                axum::Json(json!({"items":items,"next_cursor":null}))
            }),
        )
        .route(
            "/v1/operations/{name}",
            axum::routing::post(
                |State((host, seen)): State<(Client, Seen)>,
                 axum::extract::Path(name): axum::extract::Path<String>,
                 headers: http::HeaderMap,
                 body: Bytes| async move {
                    let call: atoll_types::CallRequest = serde_json::from_slice(&body).unwrap();
                    let start = name == "group.reconcile";
                    // Dropping the selected network can turn a background
                    // read into a permission change and remount the page.
                    let host = match headers.get("x-atoll-scope") {
                        Some(scope) => {
                            host.with_scope(serde_json::from_slice(scope.as_bytes()).unwrap())
                        }
                        None => host,
                    };
                    let confirmed = headers
                        .get("x-atoll-confirm-plan")
                        .and_then(|digest| digest.to_str().ok());
                    let host = confirmed.map_or(host.clone(), |digest| host.confirm(digest));
                    let lost = {
                        let mut seen = seen.lock().unwrap();
                        if start {
                            seen.push(call.mode);
                        }
                        start
                            && call.mode == atoll_types::Mode::Apply
                            && seen
                                .iter()
                                .filter(|mode| **mode == atoll_types::Mode::Apply)
                                .count()
                                == 1
                    };
                    let answer = host.invoke::<Value>(&name, &call).await;
                    if lost {
                        assert!(answer.is_ok(), "the host refused the start");
                        return http::StatusCode::BAD_GATEWAY.into_response();
                    }
                    match answer {
                        Ok(done) => axum::Json(done).into_response(),
                        Err(error) => {
                            (http::StatusCode::CONFLICT, axum::Json(error)).into_response()
                        }
                    }
                },
            ),
        )
        .with_state(state);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let line = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Client::new(&line).unwrap(), seen, server)
}

type Seen = std::sync::Arc<std::sync::Mutex<Vec<atoll_types::Mode>>>;

#[tokio::test]
async fn a_server_that_did_not_start_says_why_and_starts_again_with_one_press() {
    use atoll_types::Mode::{Apply, Plan};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, token) = serve_raw(&store, Limits::default()).await;
    let placed = placed_lobby(&owner, &base, &store, false).await;
    let network = placed.network;
    placed
        .report(&[
            ("preparing", "node_acknowledged"),
            ("starting", "node_acknowledged"),
            ("failed", "startup_timeout"),
        ])
        .await;
    let group = groups(&owner, network).await[0].id;
    let path = format!("/groups/{group}?network={network}");

    // Somebody who may only look reads the reason and gets no button.
    let viewer = member(&owner, &store, &base, network, "viewer").await;
    let mut reader = mount(viewer, &path);
    let shown = settle(&mut reader, "the reason", |s| {
        s.contains("This server did not start.") && s.contains("It took too long to start.")
    })
    .await;
    assert!(!shown.contains("server-start-again") && !shown.contains("startup"));
    drop(reader);

    let (line, seen, proxy) = on_a_bad_line(&base, &token).await;
    let mut dom = mount(line, &path);
    settle(&mut dom, "the way out", |s| {
        ready(s, "server-start-again") && s.contains("See its console")
    })
    .await;
    interact(&mut dom, "server-start-again", None);
    // The button can also disappear during a refresh. Wait for a result
    // or an enabled retry, just as on the first visit.
    let starting = |s: &str| s.contains("Starting") && !s.contains("This server did not start.");
    let lost = settle(&mut dom, "the lost answer", |s| {
        starting(s) || (s.contains("Atoll did not answer") && ready(s, "server-start-again"))
    })
    .await;
    // The page may already have read that the server is starting.
    if !starting(&lost) {
        interact(&mut dom, "server-start-again", None);
    }
    settle(&mut dom, "the server getting ready", starting).await;
    let modes = seen.lock().unwrap().clone();
    assert!(modes == [Plan, Apply, Apply] || modes == [Plan, Apply]);
    let work = placed.assignments().await;
    assert_eq!(work["assignments"].as_array().unwrap().len(), 1);
    assert_ne!(
        (
            &work["assignments"][0]["id"],
            &work["assignments"][0]["generation"]
        ),
        (&placed.copy["id"], &placed.copy["generation"])
    );
    proxy.abort();
    service.abort();
}
