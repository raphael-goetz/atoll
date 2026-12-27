//! The registry only moves the linked staff character. Make that explicit
//! before either observation mode is reviewed.
use atoll_types::{Timestamp, players::SessionTarget};
use atoll_ui::{Button, ButtonVariant, page::Ago};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Entry, OBSERVE, Workspace, offers};
use crate::{instances::Proposal, live};

fn action_label(action: &str) -> Option<&'static str> {
    match action {
        "observe.spectate" => Some("Spectate"),
        "observe.teleport" => Some("Teleport"),
        _ => None,
    }
}

pub(super) fn proposal(entry: &Entry, action: &str, scope: atoll_ui::Scope) -> Option<Proposal> {
    let session = entry.session.as_ref()?;
    if !entry.actions.iter().any(|offered| offered == action) {
        return None;
    }
    let verb = action_label(action)?;
    let target = SessionTarget {
        reference: entry.reference,
        epoch: session.epoch,
        destination: session.destination.clone(),
    };
    Some(Proposal {
        title: if action == "observe.teleport" {
            format!("Teleport to {}", entry.name)
        } else {
            format!("{verb} {}", entry.name)
        },
        scope: atoll_ui::Scope {
            target: format!(
                "Your linked character will move to {}. The camera changes only after the destination server confirms.",
                entry.name
            ),
            ..scope
        },
        operation: OBSERVE,
        input: json!({"target": target, "mode": action.strip_prefix("observe.")?}),
        destructive: false,
    })
}

#[component]
pub(crate) fn Move(entry: Entry) -> Element {
    let mut moved = use_context::<super::Roster>().moved;
    let workspace = use_context::<Workspace>();
    let mut change = use_signal(|| None::<Proposal>);
    let mut requested = use_signal(|| false);
    rsx! {
        section { class: "ui-stack", aria_label: "Move your staff character",
            p { "Move your linked character to {entry.name}. You can watch through their eyes or fly beside them as a hidden spectator." }
            div { class: "ui-row",
                for action in &entry.actions {
                    if let Some(label) = action_label(action) {
                        Button { label, variant: ButtonVariant::Secondary,
                            on_press: {
                                let draft = proposal(&entry, action, workspace.scope());
                                move |_| change.set(draft.clone())
                            } }
                    }
                }
            }
            if requested() {
                p { role: "status", "Requested. Waiting for the destination server to confirm." }
            }
            if offers(&workspace.catalog.read(), "observe.link") {
                details { summary { "Link your staff character" } LinkCharacter {} }
            }
            if let Some(proposal) = change() {
                super::Change { proposal, explanation: "If the player moves, the server refuses this request.",
                    on_close: move |_| change.set(None), on_applied: move |_| { requested.set(true); moved += 1; } }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct View {
    stage: Value,
    applied: bool,
}

pub(crate) fn stage_label(stage: &Value) -> &'static str {
    match stage.as_str() {
        Some("snapshotting") => "Saving your character's state",
        Some("transferring") => "Moving your character to the player's server",
        Some("awaiting_ready") => "Waiting for the destination server to confirm",
        Some("active") => "Observing",
        _ if stage.get("restoring").is_some() => "Restoring your character",
        _ if stage.get("closed").is_some() => finished_label(&stage["closed"]),
        _ => "Unknown",
    }
}

// Say why it ended. Never claim a restore that did not happen.
fn finished_label(closed: &Value) -> &'static str {
    let restored = closed["restored"] == true;
    match (closed["outcome"].as_str(), restored) {
        (Some("ended"), true) => "Finished. Your character was restored",
        (Some("target_moved"), true) => {
            "The player changed servers or left. Your character was restored"
        }
        (Some("rejected"), true) => "The destination server refused. Your character was restored",
        (Some("timed_out"), true) => {
            "The destination server did not confirm in time. Your character was restored"
        }
        (Some("disconnected"), true) => "You disconnected. Your character was restored",
        (_, true) => "The transfer failed. Your character was restored",
        (_, false) => {
            "Not started, or your previous place is not available. Your character stays on its server"
        }
    }
}

#[component]
pub(super) fn Observation() -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let mut current = use_signal(|| None::<View>);
    let mut stopping = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let moved = use_context::<super::Roster>().moved;
    use_resource(move || async move {
        moved();
        loop {
            live::wait_until_visible().await;
            if let Ok(found) = client()
                .read::<Option<View>>("observe.get", &json!({}))
                .await
            {
                current.set(found.output);
            }
            // Follow an active transfer closely. An idle page can wait for
            // the normal interval, or the next explicit Move request.
            let active = current
                .peek()
                .as_ref()
                .is_some_and(|view| view.stage.get("closed").is_none());
            if active {
                live::wait(2_000).await;
            } else {
                live::interval().await;
            }
        }
    });
    let Some(view) = current() else {
        return rsx! {};
    };
    let label = stage_label(&view.stage);
    let finished = view.stage.get("closed").is_some();
    rsx! {
        section { class: "players-observation", aria_label: "Your observation",
            if failed() { p { role: "alert", "Couldn’t confirm the stop. Check your character and try again." } }
            p { role: "status", "{label}" }
            if !view.applied && !finished {
                p { class: "ui-caption", "Your camera changes only after the destination server confirms." }
            }
            if !finished {
                Button { id: "observation-stop", label: "Stop and restore", variant: ButtonVariant::Secondary,
                    pending: stopping().then(|| "Stopping".to_string()),
                    on_press: move |_| {
                        stopping.set(true);
                        spawn(async move {
                            let client = client();
                            let input = json!({});
                            let result = async {
                                let plan = client.plan("observe.stop", &input).await?;
                                client.confirm(&plan.digest).apply::<Value>("observe.stop", &input, plan.plan_id, None).await
                            }.await;
                            failed.set(result.is_err());
                            stopping.set(false);
                        });
                    } }
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct LinkCode {
    command: String,
    expires_at: Timestamp,
}

/// Spectate and teleport move the staff member's own character. This card
/// creates the one-time command that links it from inside the game.
#[component]
fn LinkCharacter() -> Element {
    let client = use_context::<Workspace>().client;
    let mut code = use_signal(|| None::<LinkCode>);
    let mut problem = use_signal(|| None::<String>);
    let mut pending = use_signal(|| false);
    rsx! {
        div { class: "ui-stack",
            p { "Spectate and Teleport use the Minecraft character linked to your account. Create a code, type the command in the game with that character, then confirm with /link confirm." }
            Button { id: "staff-link", label: "Create link code", variant: ButtonVariant::Secondary,
                pending: pending().then(|| "Creating".to_string()),
                on_press: move |_| {
                    pending.set(true);
                    problem.set(None);
                    spawn(async move {
                        let client = client();
                        let input = json!({});
                        let result = async {
                            let plan = client.plan("observe.link", &input).await?;
                            client.clone().confirm(&plan.digest)
                                .apply::<LinkCode>("observe.link", &input, plan.plan_id, None).await
                        }.await;
                        match result {
                            Ok(found) => code.set(Some(found.output)),
                            Err(error) => {
                                code.set(None);
                                problem.set(Some(match error.code {
                                    atoll_types::ErrorCode::Conflict => "Your account already has a linked character.".into(),
                                    _ => "Could not create a code. Try again.".into(),
                                }));
                            }
                        }
                        pending.set(false);
                    });
                } }
            div { role: "status",
                if let Some(code) = code() {
                    p { code { id: "staff-link-command", "{code.command}" } }
                    p { class: "ui-caption", "Works once. Expires " Ago { at: code.expires_at.to_string() } ". Do not share it." }
                }
                if let Some(problem) = problem() { p { "{problem}" } }
            }
        }
    }
}
