use super::*;

/// Activate a mounted button by its visible label, including actions in the
/// shared confirmation dialog. When a dialog repeats the action from the
/// page behind it, the later (foreground) button gets the click.
pub(crate) fn press(dom: &mut VirtualDom, label: &str) {
    use dioxus::dioxus_core::{DynamicNode, ElementId, Event, NoOpMutations, TemplateNode, VNode};
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    use std::{any::Any, rc::Rc};

    fn find(
        dom: &VirtualDom,
        node: &VNode,
        current: Option<ElementId>,
        label: &str,
    ) -> Option<ElementId> {
        let current = if matches!(
            node.template.roots.first(),
            Some(TemplateNode::Element { tag: "button", .. })
        ) {
            node.mounted_root(0, dom)
        } else {
            current
        };
        node.dynamic_nodes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, child)| match child {
                DynamicNode::Text(text) if text.value == label => current,
                DynamicNode::Component(c) => find(
                    dom,
                    c.mounted_scope(i, node, dom)?.try_root_node()?,
                    current,
                    label,
                ),
                DynamicNode::Fragment(children) => children
                    .iter()
                    .rev()
                    .find_map(|row| find(dom, row, current, label)),
                _ => None,
            })
    }

    let target = find(dom, dom.base_scope().root_node(), None, label)
        .unwrap_or_else(|| panic!("missing button {label}"));
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    let event = Event::new(Rc::new(data) as Rc<dyn Any>, true);
    dom.runtime().handle_event("click", event, target);
    dom.render_immediate(&mut NoOpMutations);
}

pub(super) fn machine() -> Machine {
    Machine {
        id: NodeId::generate(),
        name: "shore".into(),
        environment: Some("preview".into()),
        capacity: Resources {
            cpu_millis: 4_000,
            memory_mib: 8_192,
        },
        headroom: Resources {
            cpu_millis: 500,
            memory_mib: 256,
        },
        ports: vec![Ports {
            first: 25_610,
            last: 25_629,
        }],
        cordoned: false,
        pending: false,
    }
}

pub(super) fn budget() -> Budget {
    Budget {
        id: NetworkId::generate(),
        name: "islands".into(),
        budget: Resources {
            cpu_millis: 5_000,
            memory_mib: 16_384,
        },
        headroom: Resources {
            cpu_millis: 500,
            memory_mib: 256,
        },
    }
}

#[test]
fn this_computer_requires_a_single_local_node_and_a_loopback_browser() {
    let mut m = machine();
    m.name = "local".into();
    let mut directory = Directory {
        network: budget(),
        machines: vec![m.clone()],
    };
    for host in ["remote.invalid", "127.0.0.1.invalid", ""] {
        directory.identify_local(host);
        assert_eq!(directory.machines[0].name, "local");
    }
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        let mut local = directory.clone();
        local.identify_local(host);
        assert_eq!(local.machines[0].name, "This computer");
    }
    assert!(directory.overall_limit().is_none());
    directory.network.budget.memory_mib = 3_072;
    assert_eq!(directory.overall_limit(), Some(directory.network.clone()));
    directory.machines.push(machine());
    directory.identify_local("localhost");
    assert_eq!(directory.machines[0].name, "local");
    assert!(directory.overall_limit().is_none());
}

#[test]
fn the_two_bars_measure_the_whole_host_separately_from_server_limits() {
    let usage = Usage {
        logical_cpus: 8,
        cpu_millis: 2_000,
        total_memory_bytes: 16 << 30,
        available_memory_bytes: 4 << 30,
    };
    let html = dioxus::ssr::render_element(rsx! {
        UsageBars { usage, allowance: Resources { cpu_millis: 3_500, memory_mib: 11_468 } }
    });
    for fact in [
        "Processor in use",
        "25 %",
        "Memory in use",
        "75 %",
        "3.5 of 8 cores",
        "11.2 of 16 GiB",
    ] {
        assert!(html.contains(fact), "Missing {fact} in {html}");
    }
}

#[test]
fn a_new_machine_waits_for_enrolment_and_the_configuration_has_no_secrets() {
    let network = NetworkId::generate();
    let setup = atoll_types::TokenId::generate();
    let regular = atoll_types::TokenId::generate();
    let m = machine();
    let machine: Machine = serde_json::from_value(json!({
        "id":m.id, "name":m.name, "environment":"preview", "enrollment_id":setup,
        "credential_id":regular, "capacity":m.capacity, "headroom":m.headroom,
        "ports":m.ports, "cordoned":false
    }))
    .unwrap();
    assert!(machine.pending);
    let config = configuration(network, machine.id, "preview");
    assert!(config.contains(&network.to_string()));
    assert!(config.contains(&machine.id.to_string()));
    assert!(!config.contains(&setup.to_string()) && !config.contains(&regular.to_string()));
}

#[test]
fn a_review_shows_the_saved_and_requested_values_and_ignores_other_operations() {
    let changes = json!({
        "before":{"capacity":{"cpu_millis":1500,"memory_mib":2048},"headroom":{"cpu_millis":250,"memory_mib":128}},
        "after":{"capacity":{"cpu_millis":2500,"memory_mib":4096},"headroom":{"cpu_millis":500,"memory_mib":512}}
    });
    let summary_text = summary("node.resources.set", &changes).unwrap().join(" ");
    for fact in [
        "1.5 cores",
        "2,048 MiB",
        "2.5 cores",
        "4,096 MiB",
        "0.5 cores",
        "512 MiB",
        "128 MiB",
    ] {
        assert!(summary_text.contains(fact));
    }
    assert!(summary("network.resources.set", &changes).is_none());
    assert!(summary("group.scale", &changes).is_none());
}

#[tokio::test]
async fn choosing_a_machine_on_servers_opens_only_its_controls() {
    use crate::{
        App,
        route_tests::{change, interact, sample_network, serve_raw, settle},
    };
    use atoll_api::Limits;
    use atoll_store::Store;
    use atoll_types::TokenId;
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    change(
        &owner,
        "node.register",
        json!({
            "network_id":network,"name":"second","credential_id":TokenId::generate(),
            "capacity":{"cpu_millis":1000,"memory_mib":1024},
            "ports":[{"first":27100,"last":27101}]
        }),
    )
    .await;
    let saved = directory(&owner, network).await.unwrap();
    let target = saved.machines.iter().find(|m| m.name == "second").unwrap();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(
        Route::groups(Some(network)).to_string(),
    ));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(owner);
    dom.rebuild_in_place();
    let id = format!("machine-link-{}", target.id);
    settle(&mut dom, "the second machine", |s| s.contains(&id)).await;
    interact(&mut dom, &id, None);
    let page = settle(&mut dom, "the selected machine limits", |s| {
        s.contains(&format!("machine-limits-{}", target.id))
    })
    .await;
    assert_eq!(history.current_route(), machine_link(network, target.id));
    assert!(page.contains("Network limits") && !page.contains("Servers here"));
    service.abort();
}

#[tokio::test]
async fn the_only_machine_is_a_panel_of_servers_and_keeps_viewers_read_only() {
    use crate::{
        App,
        route_tests::{interact, member, sample_network, serve_raw, settle},
    };
    use atoll_api::Limits;
    use atoll_store::Store;
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let path = format!("/machines?network={network}");
    let page = |client: Client| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client);
        dom.rebuild_in_place();
        dom
    };
    let viewer = member(&owner, &store, &base, network, "viewer").await;
    let mut read_only = page(viewer);
    // The only machine stands beside the servers, at its old address.
    let shown = settle(&mut read_only, "the machine beside its servers", |html| {
        html.contains("harbor") && html.contains("ui-side-panel") && html.contains("Atoll may use")
    })
    .await;
    assert!(!shown.contains("Servers here"));
    for action in [
        "Add a machine",
        "Network limits",
        "Change limits",
        "Change ports",
        "Put no new servers here",
    ] {
        assert!(!shown.contains(action), "Read-only user saw {action}");
    }
    drop(read_only);

    let mut dom = page(owner.clone());
    let saved = directory(&owner, network).await.unwrap();
    let machine = &saved.machines[0];
    // An explicit stale selection must never open the sole remaining machine.
    let missing = machine_link(network, NodeId::generate());
    let selected = crate::support::parameter(&missing, "machine");
    assert_eq!(saved.select(selected.as_deref()), Destination::Missing);
    let button = format!("machine-limits-{}", machine.id);
    let more = format!("machine-more-{}-trigger", machine.id);
    let shown = settle(&mut dom, "the machine controls", |html| {
        html.contains(&button) && html.contains(&more)
    })
    .await;
    assert!(!shown.contains("Network limits") && !shown.contains("Atoll can reserve up to"));
    assert!(shown.contains("harbor"));
    assert!(!shown.contains("Change ports") && !shown.contains("Put no new servers here"));
    interact(&mut dom, &more, None);
    let menu = dioxus::ssr::render(&dom);
    assert!(menu.contains("Change ports") && menu.contains("Put no new servers here"));
    interact(&mut dom, &more, None);
    interact(&mut dom, &button, None);
    interact(&mut dom, "machine-cpu", Some("2.5"));
    interact(&mut dom, "machine-memory", Some("3072"));
    settle(&mut dom, "the adjusted allowance", |html| {
        html.contains("2.5 processor cores and 3 GiB")
            && !html.contains("Reconnect before reviewing")
    })
    .await;
    interact(&mut dom, "machine-review", None);
    settle(&mut dom, "the proposed limits", |html| {
        html.contains("Change limits for local") && html.contains("2.5 cores and 3,072 MiB")
    })
    .await;
    assert_eq!(
        directory(&owner, network).await.unwrap().machines[0].capacity,
        machine.capacity
    );
    press(&mut dom, "Change limits for local");
    settle(&mut dom, "the saved allowance", |html| {
        html.contains("2.5 processor cores and 3 GiB") && !html.contains("machine-review")
    })
    .await;
    let changed = directory(&owner, network).await.unwrap();
    assert_eq!(changed.network, saved.network);
    assert_eq!(
        changed.machines[0].capacity,
        Resources {
            cpu_millis: 2_500,
            memory_mib: 3_072
        }
    );
    interact(&mut dom, &more, None);
    let menu = dioxus::ssr::render(&dom);
    let add_id = menu
        .split('<')
        .find(|tag| tag.starts_with("button ") && tag.contains("aria-label=\"Add a machine\""))
        .and_then(|tag| tag.split_once("id=\""))
        .and_then(|(_, attrs)| attrs.split_once('"'))
        .unwrap()
        .0;
    interact(&mut dom, add_id, None);
    let setup = dioxus::ssr::render(&dom);
    assert!(setup.contains("atoll node run") && setup.contains("Register machine"));
    service.abort();
}

#[tokio::test]
async fn the_line_of_the_only_machine_opens_its_panel_without_leaving_servers() {
    use crate::{
        App,
        route_tests::{interact, press_key, sample_network, serve_raw, settle},
    };
    use atoll_api::Limits;
    use atoll_store::Store;
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (owner, service, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let saved = directory(&owner, network).await.unwrap();
    let id = saved.machines[0].id;
    let here = Route::groups(Some(network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&here));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let line = format!("machine-link-{id}");
    let list = settle(&mut dom, "the line of the machine", |s| s.contains(&line)).await;
    // A new tab still gets the address.
    assert!(list.contains(&machine_link(network, id).replace('&', "&#38;")));
    assert!(!list.contains("ui-side-panel"));
    interact(&mut dom, &line, None);
    let limits = format!("machine-limits-{id}");
    settle(&mut dom, "the panel", |s| s.contains(&limits)).await;
    assert_eq!(history.current_route(), here);

    // Closing an open machine to new servers and back, from the panel.
    let more = format!("machine-more-{id}");
    for (item, done) in [
        ("Put no new servers on local", "Takes no new servers."),
        ("Allow new servers on local", "Atoll may use"),
    ] {
        interact(&mut dom, &format!("{more}-trigger"), None);
        // Ports come first in this menu, then the machine itself.
        let row = format!("{more}-menu-item-1");
        assert!(dioxus::ssr::render(&dom).contains(&row));
        interact(&mut dom, &row, None);
        settle(&mut dom, item, |s| {
            s.contains(item) && !s.contains("Reconnect before confirming")
        })
        .await;
        press(&mut dom, item);
        settle(&mut dom, done, |s| {
            s.contains(done) && s.contains(&limits) && !s.contains(&format!(">{item}<"))
        })
        .await;
    }
    assert!(!directory(&owner, network).await.unwrap().machines[0].cordoned);
    let open = dioxus::ssr::render(&dom);
    let panel = open
        .split("id=\"ui-side-")
        .nth(1)
        .and_then(|rest| rest.split_once('"'))
        .unwrap()
        .0;
    press_key(
        &mut dom,
        &format!("ui-side-{panel}"),
        dioxus::prelude::Key::Escape,
    );
    let closed = dioxus::ssr::render(&dom);
    assert!(!closed.contains(&limits) && closed.contains("harbor"));
    service.abort();
}
