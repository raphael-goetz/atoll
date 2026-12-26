//! Exercise a fresh router, session gate and asynchronous reads for each URL.
//! The HTTP host tests separately verify that each path serves the bundle.
#![cfg(test)]

use std::{
    any::Any,
    net::{Ipv4Addr, SocketAddr},
    rc::Rc,
    time::Duration,
};

use atoll_api::{Api, Limits};
use atoll_auth::Authenticator;
use atoll_store::{Storage, Store};
use atoll_types::{OperationId, TokenId};
use dioxus::dioxus_core::{AttributeValue, DynamicNode, ElementId, Event, NoOpMutations, VNode};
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

// Find mounted elements by their public control IDs. Render order and
// the numeric IDs assigned during a particular render are incidental.
fn control(dom: &VirtualDom, node: &VNode, id: &str) -> Option<ElementId> {
    for (index, attrs) in node.dynamic_attrs.iter().enumerate() {
        if attrs
            .iter()
            .any(|a| a.name == "id" && matches!(&a.value, AttributeValue::Text(v) if v == id))
        {
            return node.mounted_dynamic_attribute(index, dom);
        }
    }
    node.dynamic_nodes
        .iter()
        .enumerate()
        .find_map(|(i, child)| match child {
            DynamicNode::Component(c) => {
                control(dom, c.mounted_scope(i, node, dom)?.try_root_node()?, id)
            }
            DynamicNode::Fragment(children) => {
                children.iter().find_map(|row| control(dom, row, id))
            }
            _ => None,
        })
}

/// Click a mounted control, or give a field the value a person entered.
pub(crate) fn interact(dom: &mut VirtualDom, id: &str, value: Option<&str>) {
    use dioxus_html::{
        PlatformEventData, SerializedFormData, SerializedHtmlEventConverter, SerializedMouseData,
        set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = control(dom, dom.base_scope().root_node(), id)
        .unwrap_or_else(|| panic!("missing control {id}"));
    let (name, data): (&str, Box<dyn Any>) = match value {
        Some(value) => (
            if ["-type", "-kind", "tern-model", "tern-draft"]
                .iter()
                .any(|end| id.ends_with(end))
                || ["ce-appearance", "ce-mob", "insights-group"].contains(&id)
            {
                "change"
            } else {
                "input"
            },
            Box::new(SerializedFormData::new(value.into(), vec![])),
        ),
        None => ("click", Box::<SerializedMouseData>::default()),
    };
    let event = Event::new(Rc::new(PlatformEventData::new(data)) as Rc<dyn Any>, true);
    dom.runtime().handle_event(name, event, target);
    dom.render_immediate(&mut NoOpMutations);
}

/// Activate a named control from the initial mount without a browser.
pub(crate) fn click(dom: &mut VirtualDom, mount: &dioxus::dioxus_core::Mutations, name: &str) {
    use dioxus::dioxus_core::Mutation;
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
        panic!("direct load of {path} did not render {missing:?}. The page was {html}");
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

/// A session for a new account holding one built-in role in `network`.
pub(crate) async fn member(
    owner: &Client,
    store: &Store,
    base: &str,
    network: NetworkId,
    role: &str,
) -> Client {
    let password = OperationId::generate().to_string();
    let account = change(
        owner,
        "account.create",
        json!({"handle":role,"display_name":role,"password":password}),
    )
    .await;
    change(
        owner,
        "role.assign",
        json!({"account_id":account,"scope":{"network":network},"role":role}),
    )
    .await;
    let token = Authenticator::new(store.clone())
        .login(role, &password, "fixture")
        .unwrap()
        .token;
    Client::new(base).unwrap().cookie(token)
}

/// Load `path`, press the header's Tern button and return the page once
/// `drawer` shows.
async fn open_tern(client: &Client, path: &str, drawer: &str) -> String {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, drawer, |html| html.contains(drawer)).await
}

#[tokio::test]
async fn the_off_state_links_admins_to_the_provider_form_and_tells_builders_to_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let path = format!("/overview?network={id}");
    let admin = member(&owner, &store, &base, id, "admin").await;
    let html = open_tern(&admin, &path, "studio-tern-setup").await;
    assert!(html.contains(&format!("/settings/tern?network={id}")));
    assert!(html.contains("tern-mode-option-draft"));
    assert!(!html.contains("assistant.configure"));
    // The form itself, from the navigation entry the shell lists for admins.
    open(
        &admin,
        &format!("/settings/tern?network={id}"),
        &[
            "Tern settings",
            "tern-settings-kind",
            "tern-settings-endpoint",
            "tern-settings-model",
            "tern-settings-tokens",
            "tern-settings-save",
            "Save first, then test the connection",
        ],
    )
    .await;

    let builder = member(&owner, &store, &base, id, "builder").await;
    let html = open_tern(&builder, &path, "Ask an admin").await;
    // Builders use Tern but may not create content drafts.
    assert!(html.contains("tern-mode-option-ask"));
    assert!(!html.contains("tern-mode-option-draft"));
    assert!(!html.contains("studio-tern-setup"));
    assert!(!html.contains("/settings/tern"));
    assert!(!html.contains("assistant.configure"));
    open(
        &builder,
        &format!("/settings/tern?network={id}"),
        &["Ask an admin of this network to set up Tern"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn integrations_show_destinations_and_take_the_discord_key_after_a_review() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let admin = member(&owner, &store, &base, id, "admin").await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let webhook = json!({
        "url":"https://discord.example.test/api/webhooks/1/STUDIO-TOKEN-MARKER",
        "description":"Moderation channel", "format":"discord", "events":["case.opened"],
    });
    let plan = scoped.plan("webhook.create", &webhook).await.unwrap();
    scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("webhook.create", &webhook, plan.plan_id, None)
        .await
        .unwrap();

    let path = format!("/settings/integrations?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(admin.clone());
    dom.rebuild_in_place();
    let html = settle(&mut dom, "destinations and the form", |html| {
        html.contains("Moderation channel") && html.contains("Linking is off")
    })
    .await;
    assert!(!html.contains("STUDIO-TOKEN-MARKER"));
    assert!(html.contains(&format!("/v1/discord/interactions/{id}")));

    interact(&mut dom, "integrations-discord-save", None);
    settle(&mut dom, "what is wrong with the key", |html| {
        html.contains("The public key has 64 characters")
    })
    .await;
    let key = "0123456789abcdef".repeat(4);
    interact(&mut dom, "integrations-discord-key", Some(&key));
    interact(&mut dom, "integrations-discord-save", None);
    settle(&mut dom, "the review", |html| {
        html.contains("Save Discord application") && html.contains(&id.to_string())
    })
    .await;
    let current = scoped
        .read::<Value>("discord.get", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(current["public_key"], Value::Null, "nothing is applied yet");

    let input = json!({"public_key": key});
    let plan = scoped.plan("discord.configure", &input).await.unwrap();
    scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("discord.configure", &input, plan.plan_id, None)
        .await
        .unwrap();
    open(
        &admin,
        &path,
        &["The key is saved", "integrations-discord-off"],
    )
    .await;

    let builder = member(&owner, &store, &base, id, "builder").await;
    open(
        &builder,
        &path,
        &["Ask an admin of this network about its integrations"],
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn a_saved_key_never_reaches_the_page_or_an_operation_output() {
    const MARKER: &str = "sk-SYNTHETIC-STUDIO-MARKER-41c9";
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    // Nothing listens on the discard port, so the test reports a wrong address.
    let input = json!({
        "provider":{"kind":"remote","endpoint":"http://127.0.0.1:9/v1","model":"fake-remote"},
        "api_key":MARKER,
        "limits":{"max_completion_tokens":64,"max_prompt_bytes":32768,"token_budget":1000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    });
    let plan = scoped.plan("assistant.configure", &input).await.unwrap();
    assert!(!serde_json::to_string(&plan).unwrap().contains(MARKER));
    let saved = scoped
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("assistant.configure", &input, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    assert_eq!(saved["key_configured"], true);
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap()
        .output;
    let test = scoped
        .read::<Value>("assistant.test", &json!({}))
        .await
        .unwrap()
        .output;
    // A private address never reveals what answered there.
    assert_eq!(test["outcome"], "not_usable", "{test}");
    assert!(
        test["message"]
            .as_str()
            .unwrap()
            .contains("Check the base address")
    );
    for output in [&saved, &status, &test] {
        assert!(!output.to_string().contains(MARKER), "{output}");
    }
    let page = format!("/settings/tern?network={id}");
    open(
        &owner,
        &page,
        &[
            "A key is saved",
            "tern-settings-key-replace",
            "tern-settings-key-remove",
            "tern-settings-test",
            "tern-settings-off",
        ],
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&page));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    timeout(Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains("A key is saved") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains(MARKER));
    // The password field is not even rendered until the person replaces the key.
    assert!(!html.contains("tern-settings-key\""));
    // Another address never gets the saved key, so the page asks for one.
    interact(
        &mut dom,
        "tern-settings-endpoint",
        Some("https://other.example.test/v1"),
    );
    settle(&mut dom, "the key field for the new address", |html| {
        html.contains("tern-settings-key\"") && html.contains("belongs to the old address")
    })
    .await;
    interact(&mut dom, "tern-settings-save", None);
    settle(&mut dom, "the request for a key", |html| {
        html.contains("Enter the key for the new address.") && html.contains("Not saved")
    })
    .await;
    server.abort();
}

/// Render until `done` holds for the page.
pub(crate) async fn settle(
    dom: &mut VirtualDom,
    what: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    timeout(Duration::from_secs(8), async {
        loop {
            let html = dioxus::ssr::render(dom);
            if done(&html) {
                assert_control_references(&html);
                return html;
            }
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the page never showed {what}"))
}

#[tokio::test]
async fn the_owner_turns_tern_on_tests_it_and_turns_it_off_in_the_form() {
    use atoll_ai::fake::{FakeProvider, Reply};
    const MARKER: &str = "sk-SYNTHETIC-FORM-MARKER-77ab";
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let admin = member(&owner, &store, &base, id, "admin").await;
    let fake = FakeProvider::start([Reply::Answer(r#"{"ok":true}"#.into()), Reply::Status(401)])
        .await
        .unwrap();
    let path = format!("/settings/tern?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(admin.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the empty form", |html| {
        html.contains("Save first, then test the connection")
    })
    .await;
    // An admin of the network cannot point the host at its own loopback.
    interact(&mut dom, "tern-settings-endpoint", Some(fake.endpoint()));
    interact(&mut dom, "tern-settings-model", Some("fake-local"));
    interact(&mut dom, "tern-settings-save", None);
    settle(&mut dom, "the refusal", |html| {
        html.contains("Not saved") && html.contains("Only an owner of the whole installation may")
    })
    .await;
    assert!(fake.requests().is_empty());

    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the empty form", |html| {
        html.contains("Save first, then test the connection")
    })
    .await;

    interact(&mut dom, "tern-settings-kind", Some("remote"));
    interact(&mut dom, "tern-settings-endpoint", Some(fake.endpoint()));
    interact(&mut dom, "tern-settings-model", Some("fake-remote"));
    interact(&mut dom, "tern-settings-key", Some(MARKER));
    interact(&mut dom, "tern-settings-cost", Some("5"));
    interact(&mut dom, "tern-settings-prompt-price", Some("2.5"));
    interact(&mut dom, "tern-settings-save", None);
    // The key is gone from the page before the answer arrives.
    assert!(!dioxus::ssr::render(&dom).contains(MARKER));
    let html = settle(&mut dom, "the effects before anything is saved", |html| {
        html.contains("tern-settings-apply")
    })
    .await;
    assert!(!html.contains(MARKER));
    for effect in [
        "will be sent to 127.0.0.1",
        "File names of the asset library are not sent",
        "AI moderation assist uses the same provider",
    ] {
        assert!(html.contains(effect), "{effect}");
    }
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap()
        .output;
    assert_eq!(status["provider"], Value::Null, "nothing is applied yet");
    interact(&mut dom, "tern-settings-apply", None);
    let html = settle(&mut dom, "the saved provider", |html| {
        html.contains("A key is saved") && html.contains("tern-settings-off")
    })
    .await;
    assert!(html.contains("Saved."), "the notice survives the reload");
    assert!(!html.contains(MARKER));
    // The form starts over from what was saved, not from the old status.
    for value in ["fake-remote", fake.endpoint(), "2.5"] {
        assert!(html.contains(&format!("value=\"{value}\"")), "{value}");
    }

    interact(&mut dom, "tern-settings-test", None);
    settle(&mut dom, "a working connection", |html| {
        html.contains("Connection works")
    })
    .await;
    interact(&mut dom, "tern-settings-test", None);
    let html = settle(&mut dom, "an unusable provider", |html| {
        html.contains("No usable provider answered")
    })
    .await;
    assert!(!html.contains(MARKER));
    assert_eq!(
        fake.requests()[0].authorization.as_deref(),
        Some(format!("Bearer {MARKER}").as_str())
    );

    interact(&mut dom, "tern-settings-off", None);
    settle(&mut dom, "the effects of turning it off", |html| {
        html.contains("tern-settings-apply") && html.contains("it stops as well")
    })
    .await;
    // Cancel keeps the provider.
    interact(&mut dom, "tern-settings-cancel", None);
    assert!(!dioxus::ssr::render(&dom).contains("tern-settings-apply"));
    interact(&mut dom, "tern-settings-off", None);
    settle(&mut dom, "the effects again", |html| {
        html.contains("tern-settings-apply")
    })
    .await;
    interact(&mut dom, "tern-settings-apply", None);
    let html = settle(&mut dom, "the off state", |html| {
        html.contains("Turned off.") && html.contains("Save first, then test the connection")
    })
    .await;
    assert!(!html.contains("tern-settings-off") && !html.contains("fake-remote"));
    server.abort();
}

/// The real identity service, the real job worker and the panel together.
#[tokio::test]
async fn a_case_shows_its_queued_assessment_and_then_the_result() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    let auth = Authenticator::new(store.clone());
    let subject = atoll_auth::players::Subject {
        network: id,
        player: "00000000-0000-4000-8000-000000000007".parse().unwrap(),
    };
    let profile = atoll_types::players::Profile {
        name: "Grimbert".into(),
        skin: None,
    };
    let destination = atoll_types::players::Destination {
        proxy: atoll_types::InstanceId::generate(),
        backend: atoll_types::InstanceId::generate(),
        world: "lobby".into(),
    };
    auth.player_login(subject, profile, destination).unwrap();
    let player = scoped
        .read::<Value>("player.lookup", &json!({"name":"Grimbert"}))
        .await
        .unwrap()
        .output;
    let filed = change(
        &scoped,
        "moderation.case.open",
        json!({"subject":player,"reason":"GRIMBERT insults everybody","evidence":[]}),
    )
    .await;
    let page = format!(
        "/support?network={id}&case={}",
        filed["case_id"].as_str().unwrap()
    );
    open(&owner, &page, &["Triage is off", "No annotations yet"]).await;

    let fake = FakeProvider::start([Reply::Answer(
        json!({"score":64,"labels":["harassment"],"summary":"Player A insults others.",
            "uncertainty":"medium","sources":[0]})
        .to_string(),
    )])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    change(
        &scoped,
        "moderation.assist.configure",
        json!({"enabled":true}),
    )
    .await;
    let case = json!({"id":filed["case_id"]});
    change(&scoped, "moderation.assist.triage", case.clone()).await;
    open(&owner, &page, &["Triage is on", "Assessment queued"]).await;

    let registry = std::sync::Arc::new(atoll_auth::registry().unwrap());
    let jobs = tokio::spawn(registry.run_jobs(store.clone(), move |who| auth.job_context(who)));
    timeout(Duration::from_secs(60), async {
        loop {
            let seen = scoped
                .read::<Value>("moderation.assist.get", &case)
                .await
                .unwrap()
                .output;
            if seen["request"]["state"] == "committed" {
                break;
            }
            assert_ne!(seen["request"]["state"], "failed", "{seen}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    open(
        &owner,
        &page,
        &["Score 64 of 100", "Player A insults others.", ">Accept<"],
    )
    .await;
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].body.to_string();
    assert!(body.contains("Player A insults everybody"), "{body}");
    assert!(!body.to_lowercase().contains("grimbert"), "{body}");
    jobs.abort();
    server.abort();
}

/// The whole inbox against the real registry: open, claim, answer, note, close.
#[tokio::test]
async fn staff_claim_answer_note_and_close_a_support_conversation() {
    use atoll_moderation::support;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let player = atoll_types::players::PlayerRef::generate();
    let ticket = store
        .write(|tx| {
            let (key, now) = (OperationId::generate(), atoll_types::Timestamp::now());
            let sent = support::send(
                tx,
                network,
                player,
                key,
                "I lost my items",
                support::Via::Game,
                now,
            )?;
            Ok(sent.ticket)
        })
        .unwrap();
    let path = format!("/support?network={network}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let entry = format!("open-{ticket}");
    settle(&mut dom, "the conversation in the list", |html| {
        html.contains(&entry) && !html.contains("I lost my items")
    })
    .await;
    interact(&mut dom, &entry, None);
    settle(&mut dom, "the thread before the claim", |html| {
        html.contains("I lost my items")
            && html.contains("Claim the conversation")
            && html.contains("Players never see these notes.")
    })
    .await;
    interact(&mut dom, "support-claim", None);
    settle(&mut dom, "the claimed thread", |html| {
        !html.contains("support-claim") && !html.contains("Claim the conversation")
    })
    .await;
    interact(&mut dom, "support-reply", Some("Which\nworld?"));
    interact(&mut dom, "support-reply-send", None);
    settle(&mut dom, "the queued answer", |html| {
        html.contains("Which world?") && html.contains("Waiting for the player")
    })
    .await;
    interact(&mut dom, "support-note", Some("Known problem"));
    interact(&mut dom, "support-note-add", None);
    settle(&mut dom, "the note", |html| !html.contains("No notes yet.")).await;
    interact(&mut dom, "support-close", None);
    settle(&mut dom, "the question before closing", |html| {
        html.contains("Close the conversation")
    })
    .await;
    let seen = store
        .read(|tx| {
            Ok(support::mine(
                tx,
                network,
                player,
                10,
                atoll_types::Timestamp::now(),
            )?)
        })
        .unwrap()
        .unwrap();
    assert_eq!(seen.state, support::PlayerState::WaitingForYou);
    let bodies: Vec<_> = seen.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies, ["I lost my items", "Which world?"]);
    server.abort();
}

#[tokio::test]
async fn the_drawer_applies_an_operate_plan_and_finishes_an_item_draft() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let operate = json!({"operation":"kraken.draft.create",
        "input":{"environment":"dev","name":"Operate check","brief":{"source":null}},
        "summary":"Open an empty draft"});
    let fake = FakeProvider::start([
        Reply::Answer(operate.to_string()),
        Reply::Answer(draft_reply().to_string()),
    ])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let path = format!("/overview?network={id}");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;

    // Operate: one plan, applied, done. It does not continue as a Draft turn.
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the operate plan", |html| {
        html.contains("Review plan · Change")
    })
    .await;
    let (review, raw) = html.split_once("Show raw input").unwrap();
    let review = review.split_once("Review plan").unwrap().1;
    assert!(review.contains("Operate check") && !review.contains("null"));
    assert!(raw.contains("null"), "the raw input stays complete");
    interact(&mut dom, "tern-apply", None);
    let html = settle(&mut dom, "the applied operate plan", |html| {
        html.contains("Applied.") || html.contains("could not finish")
    })
    .await;
    assert!(!html.contains("could not finish") && !html.contains("Review plan"));

    // Draft: the plan opens a draft, a second one stages the item.
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-prompt", Some("draft an item"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Review plan · Open draft")
    })
    .await;
    interact(&mut dom, "tern-apply", None);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Review plan · Stage entry") || html.contains("could not finish")
    })
    .await;
    interact(&mut dom, "tern-apply", None);
    let html = settle(&mut dom, "the staged item", |html| {
        html.contains("Open the staged item in the item editor")
            || html.contains("could not finish")
    })
    .await;
    assert!(html.contains("Content stays in its draft until a reviewer releases it"));
    assert!(!html.contains("could not finish") && !html.contains("Review plan"));
    server.abort();
}

#[tokio::test]
async fn the_drawer_says_what_a_menu_needs_and_then_finishes_it() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    // A released item for the icon, made with the operations a person has.
    let opened = change(
        &scoped,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Icon"}),
    )
    .await;
    let draft = &opened["draft_id"];
    let added = change(
        &scoped,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:icon",
            "schema":"atoll.item","version":1,"payload":draft_reply()["payload"]}),
    )
    .await;
    let current = scoped
        .read::<Value>("kraken.draft.get", &json!({"draft_id":draft}))
        .await
        .unwrap()
        .output;
    let request = change(
        &scoped,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":current["edit_version"]}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(&scoped, "kraken.review.approve", candidate.clone()).await;
    change(&scoped, "kraken.release.publish", candidate).await;

    let text = |words: &str| json!({"translations":{"en":words},"packaged":words});
    let menu = json!({"key":"demo:shop","name":"Shop","assumptions":[],"questions":[],
        "payload":{"locales":{"network_default":"en","required":["en"]},
            "pages":[{"title":text("Shop"),"rows":1,
                "slots":[{"index":4,"item":added["entry_id"],"label":text("Ember blade")}]}]}});
    let fake = FakeProvider::start([Reply::Answer(menu.to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-kind", Some("menu"));

    // The refusal names the button that helps, and costs nothing.
    interact(&mut dom, "tern-prompt", Some("draft a shop"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "what is missing", |html| {
        html.contains("Install built-in types")
    })
    .await;
    assert!(fake.requests().is_empty());
    change(&scoped, "kraken.schema.install_interactions", json!({})).await;

    interact(&mut dom, "tern-prompt", Some("draft a shop"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Review plan · Open draft")
    })
    .await;
    interact(&mut dom, "tern-apply", None);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Review plan · Stage entry")
    })
    .await;
    interact(&mut dom, "tern-apply", None);
    let html = settle(&mut dom, "the staged menu", |html| {
        html.contains("Open the staged menu in the entry editor")
    })
    .await;
    assert!(!html.contains("Review plan"));
    assert_eq!(fake.requests().len(), 1);
    // The link leads to an editor that can open a menu.
    let link = html
        .split("href=\"")
        .filter_map(|rest| rest.split_once('"'))
        .map(|(href, _)| href.replace("&#38;", "&").replace("&amp;", "&"))
        .find(|href| href.contains("screen=entry"))
        .unwrap();
    open(&owner, &link, &["demo:shop", "Save draft"]).await;
    server.abort();
}

#[tokio::test]
async fn the_drawer_drafts_a_mob_on_the_model_the_person_picks() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let mob = json!({"key":"demo:ash_wolf","name":"Ash wolf","assumptions":[],"questions":[],
        "payload":{"stats":{"max_health":30.0,"movement_speed":0.25,"attack_damage":3.0},
            "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4]}]}});
    let fake = FakeProvider::start([Reply::Answer(mob.to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let drawer = async |needs: &str| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
            "/overview?network={id}"
        )));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(owner.clone());
        dom.rebuild_in_place();
        settle(&mut dom, "the Tern button", |html| {
            html.contains("studio-assistant-open")
        })
        .await;
        interact(&mut dom, "studio-assistant-open", None);
        settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
        interact(&mut dom, "tern-mode-option-draft", None);
        interact(&mut dom, "tern-kind", Some("mob"));
        settle(&mut dom, needs, |html| html.contains(needs)).await;
        interact(&mut dom, "tern-prompt", Some("draft an ash wolf"));
        dom
    };

    // Without a rigged model the form and the host both say what to do.
    let mut dom = drawer("A mob needs a rigged model").await;
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "what is missing", |html| {
        html.contains("Upload the .bbmodel file")
    })
    .await;
    assert!(fake.requests().is_empty());

    let cms = atoll_kraken::Kraken::new(store.clone(), id);
    let [_, wolf] = ["demo:bear_rig", "demo:wolf_rig"].map(|key| {
        let model = json!({"model":{"path":"demo:rig.bbmodel","hash":"a".repeat(64)}});
        cms.create(key.parse().unwrap(), "atoll.rig", 1, model)
            .unwrap()
            .id
            .to_string()
    });
    let mut dom = drawer("demo:wolf_rig").await;
    // Tern does not guess between two models.
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the question for a model", |html| {
        html.contains("has several rigged models")
    })
    .await;
    assert!(fake.requests().is_empty());
    interact(&mut dom, "tern-model", Some(&wolf));
    interact(&mut dom, "tern-prompt", Some("draft an ash wolf"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the plan for the draft", |html| {
        html.contains("Review plan · Open draft")
    })
    .await;
    assert!(html.contains(&wolf), "the preview names the chosen model");
    interact(&mut dom, "tern-apply", None);
    settle(&mut dom, "the staging plan", |html| {
        html.contains("Review plan · Stage entry")
    })
    .await;
    interact(&mut dom, "tern-apply", None);
    let html = settle(&mut dom, "the staged mob", |html| {
        html.contains("Open the staged mob in the entry editor")
    })
    .await;
    let link = html
        .split("href=\"")
        .filter_map(|rest| rest.split_once('"'))
        .map(|(href, _)| href.replace("&#38;", "&").replace("&amp;", "&"))
        .find(|href| href.contains("screen=entry"))
        .unwrap();
    open(&owner, &link, &["demo:ash_wolf", "Save draft"]).await;
    server.abort();
}

#[tokio::test]
async fn a_turn_and_an_apply_never_overlap() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let operate = json!({"operation":"kraken.draft.create",
        "input":{"environment":"dev","name":"Overlap check","brief":{"source":null}},
        "summary":"Open an empty draft"});
    let fake = FakeProvider::start([
        Reply::Answer(operate.to_string()),
        Reply::Answer(json!({"answer":"First answer"}).to_string()),
        Reply::Answer(operate.to_string()),
    ])
    .await
    .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the first plan", |html| {
        html.contains("Nothing changes until you apply")
    })
    .await;

    // Apply does nothing while a turn is pending.
    interact(&mut dom, "tern-mode-option-ask", None);
    interact(&mut dom, "tern-prompt", Some("A question"));
    interact(&mut dom, "tern-prompt-send", None);
    assert!(dioxus::ssr::render(&dom).contains("You can apply after Tern has answered"));
    interact(&mut dom, "tern-apply", None);
    assert!(!dioxus::ssr::render(&dom).contains("Applying"));
    let html = settle(&mut dom, "the answer", |html| html.contains("First answer")).await;
    assert!(!html.contains("Applied.") && !html.contains("could not finish"));

    // Send does nothing while a plan is applying.
    interact(&mut dom, "tern-mode-option-operate", None);
    interact(&mut dom, "tern-prompt", Some("Open an empty draft"));
    interact(&mut dom, "tern-prompt-send", None);
    settle(&mut dom, "the second plan", |html| {
        html.contains("Nothing changes until you apply")
    })
    .await;
    interact(&mut dom, "tern-prompt", Some("Too early"));
    interact(&mut dom, "tern-apply", None);
    assert!(dioxus::ssr::render(&dom).contains("Wait until the plan is applied."));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the applied plan", |html| {
        html.contains("Applied.")
    })
    .await;
    assert!(!html.contains("Tern is working") && !html.contains("could not finish"));
    assert_eq!(fake.requests().len(), 3, "the early prompt was not sent");
    server.abort();
}

/// The model's reply in the Draft flow below; the manual browser check uses
/// the same object (see the step report).
fn draft_reply() -> Value {
    json!({
        "key":"demo:ember_blade","name":"Ember blade",
        "payload":{"material":"minecraft:iron_sword","display_name":[{"text":"Ember blade"}],
            "lore":[[{"text":"Warm to the touch"}]]},
        "assumptions":["Uses the iron sword look"],"questions":["Should it glow?"]
    })
}

#[tokio::test]
async fn tern_drafts_an_item_that_validates_and_publishes() {
    use crate::assistant::{Flow, Next, reply_view};
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = change(
        &owner,
        "network.create",
        json!({"name":"tern","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let fake = FakeProvider::start([Reply::Answer(draft_reply().to_string())])
        .await
        .unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    // The drawer's own sequence: turn, apply, stage, apply.
    let turn = scoped
        .read::<Value>(
            "assistant.turn",
            &json!({"mode":"draft","kind":"item","environment":"dev","prompt":"draft an item"}),
        )
        .await
        .unwrap()
        .output;
    assert!(matches!(
        reply_view(&turn),
        atoll_ui::AssistantReply::Draft(_)
    ));
    let mut flow = Flow::default();
    flow.turn(&turn);
    let apply = |planned: Value| {
        let scoped = scoped.clone();
        async move {
            let plan_id: atoll_types::PlanId =
                serde_json::from_value(planned["plan"]["plan_id"].clone()).unwrap();
            scoped
                .approval_token(planned["plan"]["approval_token"].as_str().unwrap())
                .apply::<Value>(
                    planned["operation"].as_str().unwrap(),
                    &planned["input"],
                    plan_id,
                    None,
                )
                .await
                .unwrap()
                .output
        }
    };
    let opened = apply(flow.planned.clone().unwrap()).await;
    let Next::Stage(stage) = flow.applied(&opened) else {
        panic!("a draft turn stages next");
    };
    let staged = scoped
        .read::<Value>("assistant.stage", &stage)
        .await
        .unwrap()
        .output;
    flow.stage_planned(staged);
    let added = apply(flow.planned.clone().unwrap()).await;
    assert!(matches!(flow.applied(&added), Next::Done(Some(_))));
    let draft = opened["draft_id"].as_str().unwrap();
    let entry = added["entry_id"].as_str().unwrap();
    // The entry is in the draft without a model, and the editor says so.
    let editor =
        format!("/operations/kraken?network={id}&screen=entry&entry={entry}&draft={draft}");
    open(
        &owner,
        &editor,
        &["demo:ember_blade", "uses the look of minecraft:iron_sword"],
    )
    .await;
    let check = scoped
        .read::<Value>("pack.check", &json!({"source":{"draft":draft}}))
        .await
        .unwrap()
        .output;
    assert!(
        check["diagnostics"].as_array().is_none_or(Vec::is_empty),
        "{check}"
    );
    let current = scoped
        .read::<Value>("kraken.draft.get", &json!({"draft_id":draft}))
        .await
        .unwrap()
        .output;
    let request = change(
        &scoped,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":current["edit_version"]}),
    )
    .await;
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    change(&scoped, "kraken.review.approve", candidate.clone()).await;
    let published = change(&scoped, "kraken.release.publish", candidate).await;
    assert!(published["release_id"].is_string(), "{published}");
    assert_eq!(fake.requests().len(), 1);
    server.abort();
}

#[tokio::test]
async fn the_drawer_checks_a_draft_and_leaves_it_alone() {
    use atoll_ai::fake::FakeProvider;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let fake = FakeProvider::start([]).await.unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let opened = change(
        &scoped,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Blades"}),
    )
    .await;
    // The file of this model was never uploaded.
    let mut payload = draft_reply()["payload"].clone();
    payload["model"] = json!({"path":"demo:blade.json","hash":"a".repeat(64)});
    change(
        &scoped,
        "kraken.draft.add",
        json!({"draft_id":opened["draft_id"],"expected":opened["edit_version"],
            "key":"demo:blade","schema":"atoll.item","version":1,"payload":payload}),
    )
    .await;
    let read = json!({"draft_id":opened["draft_id"]});
    let state = async || {
        let read = scoped.read::<Value>("kraken.draft.get", &read).await;
        read.unwrap().output
    };
    let before = state().await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-verify", None);
    settle(&mut dom, "the open drafts", |html| html.contains("Blades")).await;
    interact(&mut dom, "tern-draft", opened["draft_id"].as_str());
    interact(&mut dom, "tern-check", None);
    // Before the host was asked: the page says what it checks.
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("Verify · dev · Blades"), "{html}");
    let html = settle(&mut dom, "the findings", |html| {
        html.contains("problem in Blades") || html.contains("problems in Blades")
    })
    .await;
    assert!(html.contains("demo:blade, field /model"), "{html}");
    assert!(!html.contains("Review plan"));
    assert!(fake.requests().is_empty());
    assert_eq!(state().await, before);
    server.abort();
}

#[tokio::test]
async fn a_running_turn_shows_its_step_and_can_be_cancelled() {
    use atoll_ai::fake::{FakeProvider, Reply};
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let id = sample_network(&owner, &store).await;
    let scoped = owner.clone().with_scope(atoll_types::Scope::Network(id));
    change(&scoped, "kraken.schema.install_packs", json!({})).await;
    let answered = Reply::Answer(draft_reply().to_string());
    let fake = FakeProvider::start([Reply::Stall, answered]).await.unwrap();
    change(
        &scoped,
        "assistant.configure",
        json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}}),
    )
    .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/overview?network={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    settle(&mut dom, "the Tern button", |html| {
        html.contains("studio-assistant-open")
    })
    .await;
    interact(&mut dom, "studio-assistant-open", None);
    settle(&mut dom, "the provider", |html| html.contains("fake-local")).await;
    interact(&mut dom, "tern-mode-option-draft", None);
    interact(&mut dom, "tern-prompt", Some("draft a sword"));
    interact(&mut dom, "tern-prompt-send", None);
    let html = settle(&mut dom, "the running step", |html| {
        html.contains("Asking the provider")
    })
    .await;
    assert!(html.contains("tern-cancel") && html.contains("Draft · Item · dev"));
    // The form may change. The running request keeps its scope.
    interact(&mut dom, "tern-environment", Some("production"));
    let html = settle(&mut dom, "the edited form", |html| {
        html.contains("production")
    })
    .await;
    assert!(html.contains("Draft · Item · dev"));
    interact(&mut dom, "tern-cancel", None);
    let html = settle(&mut dom, "the end of the turn", |html| {
        html.contains("You cancelled this request")
    })
    .await;
    assert!(!html.contains("tern-cancel") && !html.contains("Review plan"));
    let drafts = scoped
        .read::<Value>("kraken.draft.list", &json!({"environment":"dev"}))
        .await
        .unwrap();
    assert_eq!(drafts.output["items"], json!([]));
    let status = scoped
        .read::<Value>("assistant.status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status.output["usage"]["tokens_reserved"], 0);

    // An answer that arrives after Cancel was pressed offers no plan either.
    interact(&mut dom, "tern-environment", Some("dev"));
    interact(&mut dom, "tern-prompt", Some("draft a sword"));
    interact(&mut dom, "tern-prompt-send", None);
    interact(&mut dom, "tern-cancel", None);
    let html = settle(&mut dom, "the end of the second turn", |html| {
        html.matches("You cancelled this request").count() == 2
    })
    .await;
    assert!(!html.contains("tern-cancel") && !html.contains("Review plan"));
    server.abort();
}

#[tokio::test]
async fn installation_retention_reviews_changes_and_hold_dates_before_apply() {
    use atoll_auth::privacy::Retention;
    use atoll_ops::privacy::{Grounds, Policy};
    use atoll_types::Timestamp;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let now = Timestamp::now();
    let date = |days: u64| now.checked_add(Duration::from_secs(days * 86400)).unwrap();
    let id = store
        .write(|tx| {
            Ok(Retention::current(tx)?.protect(
                tx,
                "cases",
                &1,
                Grounds::ActiveCase,
                date(2),
                None,
            )?)
        })
        .unwrap();
    let path = "/settings/retention";
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let view = settle(&mut dom, "the current policy and hold", |html| {
        html.contains("Active case") && html.contains("retention-review")
    })
    .await;
    for key in json!(Policy::default()).as_object().unwrap().keys() {
        assert!(
            view.contains(&format!("id=\"retention-{key}\"")),
            "missing {key}"
        );
    }
    assert!(view.contains(&date(2).to_string()));
    interact(&mut dom, "retention-export_hours", Some("169"));
    assert!(dioxus::ssr::render(&dom).contains("from 1 to 168"));
    interact(&mut dom, "retention-export_hours", Some("2"));
    interact(&mut dom, "retention-review", None);
    settle(&mut dom, "the archive deadline change", |html| {
        html.contains("24 → 2 hours") && !html.contains("Review paused")
    })
    .await;
    let policy = || async {
        owner
            .read::<Value>("privacy.retention.preview", &json!({}))
            .await
            .unwrap()
            .output
    };
    assert_eq!(policy().await["policy"]["export_hours"], 24);
    interact(&mut dom, "retention-apply", None);
    settle(&mut dom, "the new policy", |html| {
        html.contains("Retention settings saved.")
            && html.contains("retention-review")
            && !html.contains("retention-apply")
    })
    .await;
    assert_eq!(policy().await["policy"]["export_hours"], 2);

    let next = date(10).to_string()[..10].to_string();
    interact(
        &mut dom,
        &format!("retention-{id}-kind"),
        Some("legal_obligation"),
    );
    interact(&mut dom, &format!("retention-{id}-date"), Some(&next));
    interact(&mut dom, &format!("retention-{id}-renew"), None);
    settle(&mut dom, "the new grounds and date", |html| {
        html.contains("Renew hold") && html.contains(&format!("{next}T00:00:00Z"))
    })
    .await;
    interact(&mut dom, "retention-apply", None);
    settle(&mut dom, "the reviewed hold", |html| {
        !html.contains("retention-apply") && html.contains(&format!("{next}T00:00:00Z"))
    })
    .await;
    assert_eq!(policy().await["protected"][0]["reason"], "legal_obligation");
    interact(&mut dom, &format!("retention-{id}-release"), None);
    settle(&mut dom, "the release warning", |html| {
        html.contains("Release hold")
            && html.contains("permanently delete")
            && html.contains("Current grounds")
            && html.contains("Legal obligation")
            && html.contains(&format!("{next}T00:00:00Z"))
            && html.contains("When released")
    })
    .await;
    interact(&mut dom, "retention-apply", None);
    settle(&mut dom, "no remaining holds", |html| {
        html.contains("No records are on hold.")
    })
    .await;
    assert_eq!(policy().await["protected"], json!([]));
    let network = sample_network(&owner, &store).await;
    open(
        &owner,
        &format!("{path}?network={network}"),
        &["Open installation settings"],
    )
    .await;
    server.abort();
}
