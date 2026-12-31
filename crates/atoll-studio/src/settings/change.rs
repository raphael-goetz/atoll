//! Installation changes can return a credential exactly once. Keep the
//! original request private and deliver the receipt only to its owner.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, Plan};
use atoll_ui::{Button, Modal, Scope};
use dioxus::prelude::*;
use serde_json::Value;

use super::about::key::mark;
use crate::{confirm::Confirm, instances::failure, workspace::Session};

#[derive(Clone)]
pub(crate) struct Change {
    pub op: &'static str,
    pub action: String,
    pub summary: String,
    pub input: Value,
    pub destructive: bool,
}

/// Why the host refused a change, in its own words. Only a request
/// that got no answer is about a machine that may be offline.
pub(crate) fn refusal(error: &ApiError) -> String {
    if error.code == ErrorCode::InvalidInput
        || (error.code == ErrorCode::Unavailable && !error.retryable)
    {
        format!("{}.", error.message.trim_end_matches('.'))
    } else {
        failure(error)
    }
}

fn change_refusal(op: &str, error: &ApiError) -> String {
    if op.starts_with("part.") && error.code == ErrorCode::Conflict {
        return error.message.clone();
    }
    refusal(error)
}

/// What to say when other backup settings are in force than the review
/// started from: perhaps those of a lost answer, perhaps somebody else's.
fn overtaken(expected: &Value, wanted: &Value, found: &Value) -> String {
    let recipient = |config: &Value| config["recipient"].as_str().unwrap_or_default().to_owned();
    let (old, new, now) = (recipient(expected), recipient(wanted), recipient(found));
    let mut text = "The backup settings have changed, maybe by your last try.".to_owned();
    if !now.is_empty() {
        text.push_str(&format!(
            " Only the recovery key {} opens the backups.",
            mark(&now)
        ));
    }
    if new != now && new != old {
        text.push_str(&format!(
            " The key {} is not used. If you saved it for this setup, delete it.",
            mark(&new)
        ));
    }
    text.push_str(" Close this and the setup to see the settings in force.");
    text
}

#[component]
pub(crate) fn Save(
    client: Signal<Client>,
    scope: Option<Scope>,
    expected_backup: Option<Value>,
    /// Set once an answer was lost, so that the change may be in force.
    unsure: Option<Signal<bool>>,
    mut request: Signal<Option<Change>>,
    on_saved: EventHandler<Value>,
) -> Element {
    let session = use_context::<Session>();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let destination = use_route::<crate::Route>();
    let original = use_hook(|| request.peek().clone());
    let Some(change) = original else {
        return rsx! {};
    };
    let mut pending = use_signal(|| false);
    let mut uncertain = use_signal(|| None::<String>);
    let mut refused = use_signal(|| None::<String>);
    let plan_input = change.input.clone();
    let mut planning = use_resource(move || {
        let input = plan_input.clone();
        async move { client().plan(change.op, &input).await }
    });
    let result = planning.read();
    let dismiss = move |_| {
        if !*pending.peek() {
            request.set(None);
        }
    };
    if let Some(message) = refused() {
        return rsx! {
            Modal { id: "settings-refused", title: "Change not saved", on_dismiss: dismiss,
                p { role: "alert", "{message}" }
                p { "Close this message and check the settings again." }
            }
        };
    }
    let plan = match result.as_ref() {
        Some(Ok(plan)) => plan,
        other => {
            return rsx! {
                Modal { id: "settings-planning", title: "Checking the change", on_dismiss: dismiss,
                    if let Some(Err(error)) = other {
                        p { role: "alert",
                            if matches!(change.op, "backup.configure" | super::pictures::CONFIGURE) || change.op.starts_with("part.") { {change_refusal(change.op,error)} }
                            else if error.details["reason"] == "password_known" {
                                "Somebody who doesn’t have this role still knows the password of this person, and could use it. Give the person a new password yourself first, then the role."
                            } else { {failure(error)} }
                        }
                        Button { label: "Try again", on_press: move |_| planning.restart() }
                    } else {
                        p { role: "status", "Waiting for Atoll…" }
                    }
                }
            };
        }
    };
    if expected_backup
        .as_ref()
        .is_some_and(|previous| previous != &plan.impact.changes["before"])
    {
        return rsx! {
            Modal { id:"settings-backup-changed", title:"Backup settings changed", on_dismiss:dismiss,
                p {role:"alert",{overtaken(expected_backup.as_ref().unwrap_or(&Value::Null), &change.input, &plan.impact.changes["before"])}}
            }
        };
    }
    if let Some(message) = uncertain() {
        return rsx! {
            crate::console::RetryReview {
                message: if matches!(change.op, "token.create" | "token.rotate" | "webhook.create") {
                    format!("{message} New credentials can only be shown once.")
                } else { message },
                on_review: move |_| uncertain.set(None), on_cancel: dismiss }
        };
    }
    let mut sentences = if change.op.starts_with("part.") {
        super::parts::review(change.op, &plan.impact.changes)
    } else {
        vec![change.summary]
    };
    if change.op == "backup.configure" && !plan.impact.changes["before"].is_null() {
        sentences.push("Saving cancels any queued backup or cleanup request.".into());
    }
    if change.op == crate::retention::CHANGE {
        sentences.extend(crate::retention::sentences(&plan.impact.changes));
    }
    let removed = plan.impact.changes["removed"]
        .as_array()
        .filter(|rows| !rows.is_empty());
    let prunes = change.op == "backup.configure" && removed.is_some();
    if prunes && let Some(rows) = removed {
        let copies = rows
            .iter()
            .filter_map(|row| row["generation"].as_str())
            .collect::<Vec<_>>();
        sentences.push(format!(
            "These backups will be removed when retention runs. {}",
            copies.join(", ")
        ));
    }
    let scope = scope.unwrap_or_else(|| Scope {
        network: "This installation".into(),
        environment: "All networks".into(),
        target: String::new(),
    });
    rsx! {
        Confirm { plan: plan.clone(), scope, action: change.action, sentences,
            destructive: change.destructive || prunes, connected: session.connected(), on_cancel: dismiss,
            pending: pending().then(|| "Saving".to_owned()),
            on_confirm: move |approved: Plan| {
                if *pending.peek() || !session.connected() || request.peek().is_none() { return; }
                let input = change.input.clone();
                let destination = destination.clone();
                pending.set(true);
                spawn(async move {
                    let result = client().confirm(&approved.digest).apply::<Value>(change.op, &input, approved.plan_id, None).await;
                    pending.set(false);
                    match result {
                        Ok(receipt) => {
                            if let Some(feedback) = feedback {
                                let summary = match change.op {
                                    "account.create" => "Created a sign-in.",
                                    "account.disable" => "Disabled the sign-in.",
                                    "role.assign" => "Updated access.",
                                    "network.create" => "Created a network.",
                                    "token.create" => "Issued a program token.",
                                    "token.revoke" => "Revoked the token.",
                                    "token.rotate" => "Replaced the token.",
                                    "backup.create" => "Requested a backup.",
                                    "backup.configure" => "Saved backup settings.",
                                    super::pictures::CONFIGURE => "Saved map picture settings.",
                                    "webhook.replay" => "Requested another delivery.",
                                    "webhook.create" => "Added a destination.",
                                    "webhook.update" => "Updated the destination.",
                                    "webhook.disable" => "Turned off notifications.",
                                    "webhook.resume" => "Resumed notifications.",
                                    "discord.configure" => "Updated Discord settings.",
                                    "moderation.assist.configure" => "Updated the moderation helper.",
                                    "map.create" => "Created a map.",
                                    "map.clone" => "Copied the map.",
                                    "map.candidate.submit" => "Submitted the map for review.",
                                    "map.entry.save" => "Added the map to your changes in Content.",
                                    "part.install" => "Installed the part.",
                                    "part.update" => "Updated the part.",
                                    "part.enable" => "Turned on the part.",
                                    "part.disable" => "Turned off the part.",
                                    "part.command.set" => "Changed the command.",
                                    super::parts::RESET => "Brought back the original recipes.",
                                    super::parts::DISMISS => "Took the problem away.",
                                    "part.remove" => "Removed the part and kept its data.",
                                    crate::retention::CHANGE => "Updated data retention.",
                                    _ => "Saved settings.",
                                };
                                if change.op.starts_with("part.")
                                    && let Some(publication) = receipt.output["publication"].as_str()
                                {
                                    let draft = receipt.output["draft_id"].as_str();
                                    // The note opens the draft, so nobody has to find it by its ID.
                                    let publication = if change.op == "part.install" && draft.is_some() {
                                        "What it brings waits for you in Content. Open it and publish it."
                                    } else {
                                        publication
                                    };
                                    let follow = draft
                                        .map(|id| crate::Route::content_review(session.network, "dev", id))
                                        .unwrap_or(destination);
                                    feedback.saved(format!("{summary} {publication}"), follow);
                                } else {
                                    feedback.saved(summary, destination);
                                }
                            }
                            request.set(None);
                            on_saved.call(receipt.output);
                        }
                        Err(e) if e.code == ErrorCode::Unauthorized => session.expired.call(()),
                        Err(e) if e.retryable && e.code != ErrorCode::Conflict => {
                            if let Some(mut unsure) = unsure { unsure.set(true); }
                            uncertain.set(Some(failure(&e)));
                        }
                        Err(e) => refused.set(Some(if matches!(change.op, "backup.configure" | super::pictures::CONFIGURE) || change.op.starts_with("part.") { change_refusal(change.op,&e) } else { failure(&e) })),
                    }
                });
            }
        }
    }
}
