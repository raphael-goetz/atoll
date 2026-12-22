//! Exercise a fresh router, session gate and asynchronous reads for each URL.
//! The HTTP host tests separately verify that each path serves the bundle.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    rc::Rc,
    time::Duration,
};

use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_store::{Storage, Store};
use atoll_types::{OperationId, TokenId};
use dioxus_history::{History, MemoryHistory};
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

use super::*;

// Check the shell and page together. Component-level tests cannot catch an
// inspector and a generated form accidentally claiming the same control ID.
fn assert_control_references(html: &str) {
    let tags = html
        .split('<')
        .filter_map(|s| s.split_once('>').map(|(tag, _)| tag));
    let values = |attribute: &str| {
        let needle = format!(" {attribute}=\"");
        tags.clone().filter_map(move |tag| {
            tag.split_once(&needle)?
                .1
                .split_once('"')
                .map(|(value, _)| value)
        })
    };
    let mut ids = std::collections::BTreeSet::new();
    for id in values("id") {
        assert!(ids.insert(id), "duplicate control ID {id}");
    }
    for key in [
        "for",
        "aria-labelledby",
        "aria-describedby",
        "aria-controls",
        "aria-activedescendant",
    ] {
        for id in values(key).flat_map(str::split_ascii_whitespace) {
            assert!(ids.contains(id), "missing {key} target {id}");
        }
    }
}

/// Activate a named control from the initial mount without a browser.
pub(crate) fn click(dom: &mut VirtualDom, mount: &dioxus::dioxus_core::Mutations, name: &str) {
    use dioxus::dioxus_core::{AttributeValue, Event, Mutation, NoOpMutations};
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    let target = mount
        .edits
        .iter()
        .find_map(|mutation| match mutation {
            Mutation::SetAttribute {
                name: "id",
                value: AttributeValue::Text(value),
                id,
                ..
            } if value == name => Some(*id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing control {name}"));
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    dom.runtime().handle_event(
        "click",
        Event::new(Rc::new(data) as Rc<dyn std::any::Any>, true),
        target,
    );
    dom.render_immediate(&mut NoOpMutations);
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

pub(crate) async fn open(client: &Client, path: &str, expected: &[&str]) {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    let loaded = timeout(Duration::from_secs(8), async {
        loop {
            let html = dioxus::ssr::render(&dom);
            if expected.iter().all(|text| html.contains(text)) {
                assert_control_references(&html);
                break;
            }
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await;
    if loaded.is_err() {
        let html = dioxus::ssr::render(&dom);
        let missing: Vec<_> = expected
            .iter()
            .filter(|text| !html.contains(**text))
            .collect();
        panic!("direct load of {path} did not render {missing:?}");
    }
}

pub(crate) async fn change(client: &Client, name: &str, input: Value) -> Value {
    let plan = client.plan(name, &input).await.unwrap();
    client
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>(name, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output
}

pub(crate) async fn sample_network(client: &Client, store: &Store) -> NetworkId {
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let network = change(
        client,
        "network.create",
        json!({"name":"lagoon","budget":capacity}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    change(
        client,
        "environment.create",
        json!({"network_id":id,"name":"preview"}),
    )
    .await;
    change(
        client,
        "node.register",
        json!({
            "network_id":id,"name":"local","credential_id":TokenId::generate(),
            "capacity":capacity,"ports":[{"first":27000,"last":27001}]
        }),
    )
    .await;
    let template = change(
        client,
        "template.create",
        json!({"network_id":id,"name":"hub"}),
    )
    .await;
    change(
        client,
        "template.publish",
        json!({
            "network_id":id, "template_id":template["id"],
            "manifest":{
                "runtime_digest":store.blobs().put(b"runtime").unwrap(),
                "configuration":store.blobs().put(b"config").unwrap(),
                "protocol":779,"distro":"lobby","capacity":{"players":20},
                "resources":{"steady":capacity,"startup":capacity}
            }
        }),
    )
    .await;
    change(
        client,
        "group.create",
        json!({
            "network_id":id,"name":"harbor","environment":"preview","kind":"lobby",
            "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":1}}
        }),
    )
    .await;
    id
}

async fn serve(store: &Store, limits: Limits) -> (Client, tokio::task::JoinHandle<()>) {
    let (client, server, _, _) = serve_raw(store, limits).await;
    (client, server)
}

pub(crate) async fn serve_raw(
    store: &Store,
    limits: Limits,
) -> (Client, tokio::task::JoinHandle<()>, String, String) {
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(base.clone())
        .with_limits(limits)
        .with_authenticator(auth);
    let svc = api
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, svc).await.unwrap() });
    let client = Client::new(&base).unwrap();
    open(
        &client,
        "/operations/player.lookup",
        &["Sign in", "auth bootstrap"],
    )
    .await;
    (client.cookie(token.clone()), server, base, token)
}

#[tokio::test]
async fn request_limit_preserves_the_link_and_explains_the_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, server) = serve(
        &store,
        Limits {
            requests_per_minute: 0,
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
    let token = Authenticator::new(store.clone())
        .login("viewer", &password, "fixture")
        .unwrap()
        .token;
    let viewer = Client::new(&base).unwrap().cookie(token);
    open(
        &viewer,
        &path,
        &["Network overview", "studio-notifications-trigger"],
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(viewer);
    dom.rebuild_in_place();
    timeout(Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains("studio-notifications-trigger") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    assert!(!dioxus::ssr::render(&dom).contains("studio-assistant-open"));
    server.abort();
}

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
