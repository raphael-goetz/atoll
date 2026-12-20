use super::{
    InstanceRole, NetworkPanel, PlayerFlow, TopologyGraph, TopologyNode, history::HistoryGallery,
    instances::InstancesGallery, meters::MetersGallery, topology::node_face,
};
use crate::{ReadState, Status};
use dioxus::prelude::*;

fn node(id: &str, label: &str, role: InstanceRole, status: Status) -> TopologyNode {
    TopologyNode {
        id: id.into(),
        label: label.into(),
        role,
        status,
    }
}

fn flow(from: &str, to: &str, players: u64) -> PlayerFlow {
    PlayerFlow {
        from: from.into(),
        to: to.into(),
        players,
    }
}

/// Fictional network snapshots for the Studio gallery in either theme.
#[component]
pub fn NetworkGallery() -> Element {
    use InstanceRole::*;
    use Status::*;
    let nodes = vec![
        node("gateway", "Gateway", Proxy, Healthy),
        node("pier", "Pier", Lobby, Healthy),
        node("plaza", "Plaza", Lobby, Healthy),
        node("race", "Race queue", Queue, Degraded),
        node("a", "Reef 01", Game, Healthy),
        node("b", "Reef 02", Game, Degraded),
        node("c", "Creative", Game, Healthy),
        node("d", "Sky race", Game, Starting),
    ];
    let flows = vec![
        flow("gateway", "pier", 192),
        flow("gateway", "plaza", 64),
        flow("gateway", "race", 48),
        flow("pier", "a", 112),
        flow("pier", "b", 80),
        flow("plaza", "c", 64),
        flow("race", "d", 0),
    ];
    rsx! {
        TopologyGraph { id: "network-routes", title: "Player routes", period: "Last 15 minutes",
            nodes, flows, initial_selected: "pier" }
        div { class: "ui-topology-examples",
            for (state, label) in [("hover","Hover"),("focus","Keyboard focus"),("press","Pressed"),("disabled","Selection disabled")] {
                div { class: "ui-preview-{state}",
                    span { class: "ui-caption", "{label}" }
                    button { class:"ui-topology-node", r#type: "button", disabled: state == "disabled",
                        aria_disabled: "{state == \"disabled\"}",
                        {node_face(&node("pier", "Pier", Lobby, Healthy), false)}
                    }
                }
            }
        }
        InstancesGallery {}
        TopologyGraph { id: "network-inventory", title: "Server topology", period: "By workload",
            instances_only: true, show_data: false, flows: vec![],
            nodes: vec![node("pier", "Pier", Lobby, Healthy), node("plaza", "Plaza", Lobby, Starting)] }
        MetersGallery {}
        HistoryGallery {}
        h3 { "Snapshot states" }
        div { class: "ui-network-pair",
            NetworkPanel { title: "instances", state: ReadState::Loading, div {} }
            NetworkPanel { title: "player routes", state: ReadState::Empty, div {} }
            NetworkPanel { title: "Instances", state: ReadState::Failed { message: "Check the connection and try again.".into() },
                on_retry: |_| {}, div {} }
            NetworkPanel { title: "Transfers", state: ReadState::Stale { data: (), last_updated:"15:47 UTC".into() },
                TopologyGraph { id: "network-offline", title: "Transfers", period: "Last 15 minutes",
                    disabled_reason: "Reconnect to select an instance.",
                    nodes: vec![node("pier", "Pier", Lobby, Stale)], flows: vec![] }
            }
        }
        details { class: "ui-chart-data",
            summary { "Routing error" }
            TopologyGraph { id: "network-cycle", title: "Return routes", period: "Last hour",
                nodes: vec![node("pier","Pier",Lobby,Blocked), node("plaza","Plaza",Lobby,Blocked)],
                flows: vec![flow("pier","plaza",0), flow("plaza","pier",0)] }
        }
    }
}
