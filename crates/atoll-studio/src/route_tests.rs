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
use futures_util::FutureExt;
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

use super::*;

mod content;
mod editors;
mod flow;
mod frame;
mod games;
mod home;
mod maps;
pub(crate) mod players;
mod servers;
mod settings;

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

// Literal IDs live in the template. The event handler on the same element
// supplies the mounted attribute index used by the virtual DOM.
fn literal_control(nodes: &[dioxus::dioxus_core::TemplateNode], id: &str) -> Option<usize> {
    use dioxus::dioxus_core::{TemplateAttribute, TemplateNode};
    nodes.iter().find_map(|node| {
        let TemplateNode::Element {
            attrs, children, ..
        } = node
        else {
            return None;
        };
        if attrs.iter().any(|attr| {
            matches!(attr, TemplateAttribute::Static { name: "id", value, .. } if *value == id)
        }) {
            return attrs.iter().find_map(|a| match a {
                TemplateAttribute::Dynamic { id } => Some(*id),
                _ => None,
            });
        }
        literal_control(children, id)
    })
}

// Find mounted elements by their public control IDs or link paths. Render order and
// the numeric IDs assigned during a particular render are incidental.
fn control(dom: &VirtualDom, node: &VNode, id: &str) -> Option<ElementId> {
    let name = if id.starts_with('/') { "href" } else { "id" };
    for (index, attrs) in node.dynamic_attrs.iter().enumerate() {
        if attrs
            .iter()
            .any(|a| a.name == name && matches!(&a.value, AttributeValue::Text(v) if v == id))
        {
            return node.mounted_dynamic_attribute(index, dom);
        }
    }
    if let Some(index) = literal_control(node.template.roots, id) {
        return node.mounted_dynamic_attribute(index, dom);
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
            if id.starts_with("role-where-")
                || ["-type", "-kind", "tern-model", "tern-draft"]
                    .iter()
                    .any(|end| id.ends_with(end))
                || [
                    "ce-appearance",
                    "ce-mob",
                    "insights-group",
                    "joining-who-option-everyone",
                    "joining-who-option-invited",
                    "joining-who-option-team",
                    "studio-show-technical",
                    "recovery-found",
                    "part-keep",
                    "invite-where",
                    "profile-length",
                    "report-length",
                    "appeal-length",
                    "appeal-outcome",
                    "appeal-allow-another",
                    "inbox-show",
                    "support-assignee",
                ]
                .contains(&id)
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
    // A browser also runs the effects of this render, and draws what they
    // change, before a person can press anything else.
    while dom.wait_for_work().now_or_never().is_some() {
        dom.render_immediate(&mut NoOpMutations);
    }
}

/// Press a key on a mounted element.
pub(crate) fn press_key(dom: &mut VirtualDom, id: &str, key: dioxus::prelude::Key) {
    press_modified_key(dom, id, key, Default::default());
}

fn press_modified_key(
    dom: &mut VirtualDom,
    id: &str,
    key: dioxus::prelude::Key,
    modifiers: dioxus_html::Modifiers,
) {
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedKeyboardData,
        set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = control(dom, dom.base_scope().root_node(), id)
        .unwrap_or_else(|| panic!("missing control {id}"));
    let data = SerializedKeyboardData::new(
        key,
        Default::default(),
        Default::default(),
        false,
        modifiers,
        false,
    );
    let event = Event::new(
        Rc::new(PlatformEventData::new(Box::new(data))) as Rc<dyn Any>,
        true,
    );
    dom.runtime().handle_event("keydown", event, target);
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

/// Existing deep-link fixtures inspect full detail, including identifiers.
/// The page audit mounts App separately and checks both switch positions.
#[component]
pub(crate) fn DetailedApp() -> Element {
    use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
    rsx! { App {} }
}

pub(crate) async fn open(client: &Client, path: &str, expected: &[&str]) {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(DetailedApp)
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
        &["Sign in", "First time here?"],
    )
    .await;
    (client.cookie(token.clone()), server, base, token)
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
    let auth = Authenticator::new(store.clone());
    auth.reset_password(role, &password).unwrap();
    let token = auth.login(role, &password, "fixture").unwrap().token;
    Client::new(base).unwrap().cookie(token)
}

/// Render until `done` holds for the page.
/// Whether a person can press this button. Until the page is connected, it
/// refuses every change.
pub(crate) fn ready(html: &str, id: &str) -> bool {
    html.split('<')
        .filter_map(|part| part.split_once('>').map(|(tag, _)| tag))
        .any(|tag| tag.contains(&format!("id=\"{id}\"")) && !tag.contains("disabled"))
}

pub(crate) async fn settle(
    dom: &mut VirtualDom,
    what: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    settle_within(8, dom, what, done).await
}

/// For work that is slow in an unoptimized build, such as making a world.
pub(crate) async fn settle_within(
    seconds: u64,
    dom: &mut VirtualDom,
    what: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    let mut last = String::new();
    let shown = timeout(Duration::from_secs(seconds), async {
        loop {
            let html = dioxus::ssr::render(dom);
            if done(&html) {
                assert_control_references(&html);
                return html;
            }
            last = html;
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await;
    shown.unwrap_or_else(|_| {
        let page = last.rsplit_once("<main").map_or(&*last, |(_, page)| page);
        let words = page
            .split('<')
            .filter_map(|part| part.split_once('>').map(|(_, text)| text.trim()))
            .filter(|text| !text.is_empty())
            .take(120)
            .collect::<Vec<_>>();
        panic!(
            "the page never showed {what}. It showed {}",
            words.join(" | ")
        )
    })
}
