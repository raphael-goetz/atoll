//! The switch affects new players. Keep the saved choice separate from the
//! socket observation so a port conflict never looks like a working address.

use atoll_types::{
    OperationDescriptor,
    bedrock::{BedrockSettings, BedrockView},
};
use atoll_ui::{
    Button, Choice, Select, Switch, TextField,
    page::{Ago, CopyField, Details, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::super::{
    kept::{RefreshNotice, use_kept},
    offers,
};
use crate::{
    instances::{failure, read},
    workspace::Session,
};

const GET: &str = "network.bedrock.get";
const SET: &str = "network.bedrock.set";

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    offers(catalog, GET)
}

#[component]
pub(super) fn Bedrock() -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let (mut current, since) =
        use_kept(move || async move { read::<BedrockView>(&client(), GET, &json!({})).await });
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // Only the open settings page polls for live failures and bind results.
    use_future(move || async move {
        loop {
            crate::live::wait(3000).await;
            crate::live::wait_until_visible().await;
            if !pending() && !current.pending() {
                current.restart();
            }
        }
    });
    let save = use_callback(move |input: Value| {
        if pending() || !session.connected() {
            return;
        }
        pending.set(true);
        error.set(None);
        let scoped = client();
        spawn(async move {
            if let Err(e) = super::access::apply(scoped, SET, &input).await {
                error.set(Some(failure(&e)));
            }
            pending.set(false);
            current.restart();
        });
    });
    let view = match &*current.read() {
        Some(Ok(view)) => view.clone(),
        None => return rsx! { Waiting { what: "Bedrock" } },
        Some(Err(problem)) => {
            return rsx! {
                p { role: "alert", {failure(problem)} }
                Button { label: "Try again", on_press: move |_| current.restart() }
            };
        }
    };
    let disabled = pending() || !session.connected() || !offers(&session.catalog.read(), SET);
    let fields = join_fields(&view);
    let settings = view.settings;
    let port = settings.port;
    let mark = &settings.name_mark;
    let address = settings
        .public_address
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    rsx! {
        section { class: "ui-stack", aria_label: "Bedrock",
            Switch {
                id: "joining-bedrock", label: "Bedrock", checked: settings.enabled, disabled,
                hint: "Let people join from phones, tablets and Windows.",
                on_toggle: move |enabled| save.call(json!({"enabled":enabled}))
            }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
            RefreshNotice { since }
            if settings.enabled {
                p { role: "status", "{view.status}" }
                {fields}
                if !view.failures.is_empty() {
                    h3 { "Recent failed attempts" }
                    ul {
                        for attempt in view.failures {
                            li { Ago { at: attempt.at.to_string() } " · {attempt.reason}" }
                        }
                    }
                }
            }
            Details { label: "More options",
                Advanced { key: "{port}-{mark}-{address}", settings: settings.clone(), disabled, on_save: move |value| save.call(value) }
            }
        }
    }
}

fn join_fields(view: &BedrockView) -> Element {
    rsx! {
        if view.settings.enabled && view.listening {
            for ip in &view.addresses {
                CopyField { key: "{ip}", label: "Bedrock address", value: ip.to_string() }
            }
            CopyField { label: "Bedrock port", value: view.settings.port.to_string() }
        }
    }
}

#[component]
fn Advanced(settings: BedrockSettings, disabled: bool, on_save: EventHandler<Value>) -> Element {
    let mut port = use_signal(|| settings.port.to_string());
    let mut mark = use_signal(|| settings.name_mark.clone());
    let mut address = use_signal(|| {
        settings
            .public_address
            .map(|ip| ip.to_string())
            .unwrap_or_default()
    });
    let number = port().parse::<u16>().ok().filter(|n| *n != 0);
    let enabled = settings.enabled;
    let marks = [".", "!", "~", "+", "-"]
        .into_iter()
        .map(|m| Choice::new(m, m))
        .collect::<Vec<_>>();
    rsx! {
        div { class: "ui-stack",
            Select { id: "bedrock-mark", label: "Name mark", value: mark(), options: marks, disabled,
                on_select: move |v| mark.set(v) }
            TextField { id: "bedrock-port", label: "TCP and UDP port", value: port(), disabled,
                error: number.is_none().then(|| "Choose a port from 1 to 65535.".to_owned()),
                on_edit: move |v| port.set(v) }
            TextField { id: "bedrock-public", label: "Public IPv4 address (optional)", value: address(), disabled,
                hint: "Leave empty for the local network. For port forwarding, use the public address of your router.",
                on_edit: move |v| address.set(v) }
            Button { label: "Save Bedrock options", disabled: disabled || number.is_none(),
                on_press: move |_| on_save.call(json!({"enabled":enabled,"port":number,"name_mark":mark(),"public_address":address()})) }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn studio_only_offers_the_join_address_and_port_while_listening() {
    let mut view = BedrockView {
        settings: BedrockSettings {
            enabled: true,
            port: 19140,
            ..Default::default()
        },
        listening: true,
        accounts_checked: Some(false),
        addresses: vec![std::net::Ipv4Addr::LOCALHOST],
        status: String::new(),
        failures: Vec::new(),
    };
    let html = dioxus::ssr::render_element(join_fields(&view));
    assert!(html.contains("Bedrock address") && html.contains("127.0.0.1"));
    assert!(html.contains("Bedrock port") && html.contains("19140"));
    view.listening = false;
    let closed = dioxus::ssr::render_element(join_fields(&view));
    assert!(!closed.contains("127.0.0.1") && !closed.contains("19140"));
}
