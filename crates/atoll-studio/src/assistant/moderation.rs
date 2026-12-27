//! Moderation uses Tern's saved provider but needs an independent decision
//! about evidence. Never infer consent from an existing provider or key.
use crate::{
    instances::{failure, read},
    integrations::settings::change::{Change, Save},
    workspace::Session,
};
use atoll_ui::{
    Button, Checkbox,
    page::{Ago, Details, Waiting},
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

const STATUS: &str = "moderation.assist.status";
const CHANGE: &str = "moderation.assist.configure";

#[derive(Deserialize)]
struct Status {
    enabled: bool,
    active: bool,
    off_reason: Option<String>,
    paused_at: Option<String>,
    provider: Option<Provider>,
    remaining_tokens: u64,
    decisions: Decisions,
}

#[derive(Deserialize)]
struct Provider {
    kind: String,
}

#[derive(Deserialize)]
struct Decisions {
    days: u32,
    accepted: usize,
    overridden: usize,
}

fn reason(code: Option<&str>) -> &'static str {
    match code {
        Some("disabled") => "The helper is off.",
        Some("no_provider") => "Choose a provider for Tern first.",
        Some("provider_needs_owner") => "An installation owner needs to save this provider again.",
        Some("remote_not_approved") => "Sending evidence to this provider needs approval.",
        Some("budget_exhausted") => "The budget ran out. Raise it before restarting the helper.",
        Some("provider_failed") => {
            "The provider failed. Check the connection before restarting the helper."
        }
        _ => "The helper is unavailable.",
    }
}

#[component]
pub(super) fn Helper(provider: Option<String>) -> Element {
    let session = use_context::<Session>();
    let allowed = |name| session.catalog.read().iter().any(|op| op.name == name);
    let can_read = allowed(STATUS);
    let can_write = allowed(CHANGE);
    let mut consent = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut proposal = use_signal(|| None::<Change>);
    let mut status = use_resource(move || async move {
        if can_read {
            Some(read::<Status>(&(session.client)(), STATUS, &json!({})).await)
        } else {
            None
        }
    });
    if !can_write && !can_read {
        return rsx! {};
    }
    let current = status.read();
    let saved = current
        .as_ref()
        .and_then(Option::as_ref)
        .and_then(|r| r.as_ref().ok());
    // A moderation manager may see the shared provider through the
    // moderation status without permission to change Tern's provider.
    let kind = saved.map_or(provider.as_deref(), |state| {
        state.provider.as_ref().map(|p| p.kind.as_str())
    });
    let remote = kind == Some("remote");
    let configured = matches!(kind, Some("remote" | "local"));
    let disabled = !session.connected() || proposal.read().is_some();
    let change = use_callback(move |enabled: bool| {
        if !can_write || disabled || (enabled && (!configured || remote && !consent())) {
            return;
        }
        proposal.set(Some(Change {
            op: CHANGE,
            action: if enabled { "Start moderation helper" } else { "Turn off moderation helper" }.into(),
            summary: if !enabled {
                "Stop new suggestions on reports."
            } else if remote {
                "Send redacted report reasons and chat evidence to Tern’s remote provider. Staff still decide what to do."
            } else {
                "Use the local provider to suggest responses to reports. Staff still decide what to do."
            }.into(),
            input: json!({"enabled":enabled, "allow_remote_evidence":enabled && remote && consent()}),
            destructive: false,
        }));
        message.set(String::new());
    });
    let mut scope = session.scope();
    scope.target = "Moderation helper".into();
    rsx! {
        section { class: "settings-block ui-stack",
            h3 { "Moderation helper" }
            p { "Tern can suggest how to handle a report. Staff decide what to do. The helper shares Tern’s provider and budget." }
            if let Some(state) = saved {
                if state.active { p { "The helper is on." } } else { p { {reason(state.off_reason.as_deref())} } }
                if let Some(at) = &state.paused_at { p { "Paused " Ago { at: at.clone() } } }
                Details { label: "Recent suggestions",
                    p { "In the last {state.decisions.days} days, staff accepted {state.decisions.accepted} and overrode {state.decisions.overridden}." }
                    p { "{state.remaining_tokens} tokens left." }
                }
            } else if let Some(Some(Err(error))) = current.as_ref() {
                p { role: "alert", {failure(error)} }
                Button { label: "Try again", on_press: move |_| status.restart() }
            } else if can_read { Waiting { what: "Moderation helper" } }
            if can_write {
                if saved.is_none_or(|s| !s.active) && configured {
                    if remote {
                        Checkbox { id: "tern-helper-evidence", label: "Allow this remote provider to receive redacted report reasons and chat evidence",
                            hint: "This permission ends if the provider address or type changes.".to_owned(),
                            checked: consent(), disabled, on_toggle: move |v| consent.set(v) }
                        if consent() { p { role:"status", "The permission hasn’t been saved yet." } }
                    }
                    Button { id: "tern-helper-on", label: "Start helper", disabled: disabled || (remote && !consent()),
                        on_press: move |_| change.call(true) }
                }
                if !configured && !can_read {
                    p { "Ask a network administrator to check the saved provider before starting the helper." }
                }
                if saved.is_some_and(|s| s.enabled) || !can_read {
                    Button { label: "Turn off helper", disabled, on_press: move |_| change.call(false) }
                }
                if !message.read().is_empty() { p { role: "status", "{message}" } }
            }
            if proposal.read().is_some() {
                Save { client: session.client, request: proposal, scope, on_saved: move |_| {
                        consent.set(false);
                        message.set("Moderation settings saved.".into());
                        status.restart();
                    } }
            }
        }
    }
}
