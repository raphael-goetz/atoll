//! The directory comes from the same authorized read as the network menu.
use super::change::{Change, Save};
use crate::{Route, workspace::Session};
use atoll_client::Client;
use atoll_ui::{
    Button, ButtonVariant, ReadState, TextField, TextKind,
    page::{Row, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

fn input(name: &str, cpu: &str, memory: &str) -> Option<Value> {
    let name = name.trim();
    let cpu_millis = cpu.parse::<u32>().ok()?;
    let memory_mib = memory.parse::<u32>().ok()?;
    (!name.is_empty() && cpu_millis > 0 && memory_mib > 0).then(|| {
        json!({
            "name": name, "budget": { "cpu_millis": cpu_millis, "memory_mib":memory_mib }
        })
    })
}

#[component]
pub(super) fn Networks(client: Signal<Client>, create: bool) -> Element {
    let mut session = use_context::<Session>();
    let mut name = use_signal(String::new);
    let mut cpu = use_signal(|| "1000".to_owned());
    let mut memory = use_signal(|| "2048".to_owned());
    let mut change = use_signal(|| None::<Change>);
    let mut saved = use_signal(String::new);
    let values = input(&name(), &cpu(), &memory());
    let rows = session.networks.read();
    rsx! {
        match &*rows {
            ReadState::Ready(list) | ReadState::Stale { data:list, .. } => rsx! {
                for n in list {
                    Row { key: "{n.id}", title: n.name.clone(),
                        detail: (session.network == Some(n.id)).then(|| "Current network".to_owned()),
                        href: Route::overview(Some(n.id)).to_string() }
                }
            },
            ReadState::Empty => rsx! { p { "Create a network to bring servers and games together." } },
            ReadState::Failed {message} => rsx! {
                p { role: "alert", "{message}" }
                Button { label: "Try again", on_press: move |_| session.reload_networks.restart() }
            },
            _ => rsx! { Waiting { what: "Networks" } },
        }
        if !saved.read().is_empty() { p { role: "status", "{saved}" } }
        if create {
            section { class: "settings-block ui-stack", h3 { "New network" }
                p { "These limits apply to all servers in the new network together." }
                TextField { id: "network-name", label: "Name", required: true, value: name(), on_edit: move |v| name.set(v) }
                TextField { id: "network-cpu", label: "CPU limit", required: true, kind: TextKind::Number, value: cpu(),
                    hint: "1,000 units equal one CPU core.".to_owned(), on_edit: move |v| cpu.set(v) }
                TextField { id: "network-memory", label: "Memory limit", required: true, kind: TextKind::Number, value: memory(),
                    unit: "MiB".to_owned(), hint: "1,024 MiB equal one GiB.".to_owned(), on_edit: move |v| memory.set(v) }
                if !name.read().is_empty() || cpu() != "1000" || memory() != "2048" {
                    p { role: "status", "This network hasn’t been created yet." }
                }
                Button { id: "network-create", label: "Create network", variant: ButtonVariant::Game,
                    disabled: values.is_none() || change.read().is_some() || !session.connected(), on_press: move |_| {
                        if let Some(input) = values.clone() {
                            change.set(Some(Change { op:"network.create", action:"Create network".into(), input,
                                summary:format!("Create {} with {} CPU units and {} MiB of memory.",name().trim(),cpu(),memory()),
                                destructive:false }));
                        }
                    } }
                if change.read().is_some() {
                    Save { client, request:change, on_saved:move |_| {
                        saved.set(format!("Created {}.",name().trim()));
                        name.set(String::new());
                        cpu.set("1000".into());
                        memory.set("2048".into());
                        session.reload_networks.restart();
                    } }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_network_preserves_units_and_rejects_empty_limits() {
        assert_eq!(
            input(" Reef ", "1500", "2048"),
            Some(json!({"name":"Reef","budget":{"cpu_millis":1500,"memory_mib":2048}}))
        );
        for bad in ["0", "-1", "1.5", ""] {
            assert!(input("Reef", bad, "1000").is_none());
            assert!(input("Reef", "1000", bad).is_none());
        }
    }
}
