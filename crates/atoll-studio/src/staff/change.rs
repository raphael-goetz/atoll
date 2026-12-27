//! Dialog for operations whose receipt is needed for the next step (the
//! new case, the sanction being attached, or an export in progress).
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Plan};
use dioxus::prelude::*;
use serde_json::Value;
use std::{collections::BTreeMap, pin::Pin};

use super::Workspace;
use crate::{
    actions::Feedback,
    confirm::Confirm,
    instances::Proposal,
    support::{Workload, timeline::Decision},
};

fn receipt_text(operation: &str) -> &'static str {
    match operation {
        "support.close" => "Conversation closed.",
        "support.assign" => "Conversation handed over.",
        "moderation.case.open" => "Report saved.",
        "moderation.case.claim" => "Report claimed.",
        "moderation.case.comment" => "Staff note saved.",
        "moderation.case.resolve" => "Report resolved.",
        "moderation.appeal.decide" => "Appeal decided.",
        "sanction.issue" => "Sanction recorded.",
        "observe.start" => "Observation requested.",
        "privacy.export" => "Export requested.",
        "privacy.erase" => "Erasure requested.",
        "moderation.staff.remove" => "Staff entry removed.",
        "moderation.staff.set" => "Staff limits saved.",
        "moderation.assist.configure" => "Report advice settings saved.",
        _ => "Change saved.",
    }
}

pub(crate) fn problem(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Conflict => {
            "This changed while you were working. Check the latest details and try again."
        }
        ErrorCode::Forbidden => {
            "You can’t do that here. Check your rights, limits and who claimed the case."
        }
        ErrorCode::NotFound => "This record is no longer available. Refresh the list.",
        ErrorCode::InvalidInput => "Check the reason, length and selection, then try again.",
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.",
        _ => "Couldn’t confirm the result. Check the latest details before trying again.",
    }
    .into()
}

struct Job {
    case: CaseId,
    run: Pin<Box<dyn Future<Output = Result<(), String>>>>,
}

/// A callback runs with the scope where it was created. Spawn confirmed
/// decisions here so changing the selection cannot interrupt a later write.
#[derive(Clone, Copy)]
pub(super) struct Decisions {
    start: Callback<Job>,
    status: Signal<BTreeMap<CaseId, Option<String>>>,
}

pub(super) fn use_decisions() -> Decisions {
    let mut status = use_signal(BTreeMap::new);
    let start = use_callback(move |job: Job| {
        status.write().insert(job.case, None);
        spawn(async move {
            match job.run.await {
                Ok(()) => {
                    status.write().remove(&job.case);
                }
                Err(message) => {
                    status.write().insert(job.case, Some(message));
                }
            }
        });
    });
    use_context_provider(|| Decisions { start, status })
}

impl Decisions {
    pub(super) fn notices(mut self, network: NetworkId) -> Element {
        rsx! {
            for (id, message) in (self.status)() {
                div { key: "{id}", class: "ui-row",
                    if let Some(message) = message {
                        p { role: "alert", "{message}" }
                        Link { to: crate::support::timeline::link(network,id), "Check report" }
                        atoll_ui::Button { label:"Dismiss", variant:atoll_ui::ButtonVariant::Ghost,
                            on_press: move |_| { self.status.write().remove(&id); } }
                    } else {
                        p { role:"status", "Saving the report decision…" }
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Change(
    proposal: Proposal,
    explanation: String,
    report: Option<Decision>,
    on_applied: EventHandler<Value>,
    on_close: EventHandler<()>,
) -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let feedback = use_context::<Feedback>();
    let workload = try_consume_context::<Workload>();
    let decisions = try_consume_context::<Decisions>();
    let router = router();
    let planned = proposal.clone();
    let mut review = use_resource(move || {
        let planned = planned.clone();
        async move {
            let supports_duration = workspace.catalog.peek().iter().any(|op| {
                op.name == planned.operation
                    && op.input_schema["properties"]
                        .get("duration_seconds")
                        .is_some()
            });
            super::sanctions::plan(
                &client(),
                planned.operation,
                planned.input,
                supports_duration,
            )
            .await
        }
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let applying = proposal.clone();
    let confirm = move |plan: Plan| {
        if *busy.peek() || !workspace.connected() {
            return;
        }
        let mut proposal = applying.clone();
        let Some(Ok((reviewed, input))) = review.peek().clone() else {
            return;
        };
        if reviewed.plan_id != plan.plan_id || reviewed.digest != plan.digest {
            return;
        }
        proposal.input = input;
        let address = match (report, workspace.network) {
            (Some(decision), Some(network)) => {
                crate::support::timeline::link(network, decision.case())
            }
            _ => router.full_route_string(),
        };
        let current_client = client();
        busy.set(true);
        let run = async move {
            let result = if let Some(decision) = report {
                decision
                    .apply(&current_client, proposal.operation, &proposal.input, &plan)
                    .await
            } else {
                current_client
                    .confirm(&plan.digest)
                    .apply::<Value>(proposal.operation, &proposal.input, plan.plan_id, None)
                    .await
                    .map(|r| r.output)
                    .map_err(|e| problem(&e))
            };
            match result {
                Ok(receipt) => {
                    let message = if report.is_some() && proposal.operation == "sanction.issue" {
                        "Sanction recorded and report resolved."
                    } else {
                        receipt_text(proposal.operation)
                    };
                    feedback.saved(message, address);
                    // A staff member can now be looking at a different case.
                    // Never call handlers from a released dialog.
                    if busy.try_peek().is_ok() {
                        on_applied.call(receipt);
                        on_close.call(());
                    } else if let Some(mut queue) = workload {
                        queue.changes += 1;
                    }
                    Ok(())
                }
                Err(failure) => {
                    if busy.try_peek().is_ok() {
                        busy.set(false);
                        error.set(Some(failure.clone()));
                    }
                    if report.is_some()
                        && let Some(mut queue) = workload
                    {
                        queue.changes += 1;
                    }
                    Err(failure)
                }
            }
        };
        if let Some(decision) = report {
            let Some(desk) = decisions else {
                busy.set(false);
                error.set(Some("Reopen the report to review this decision.".into()));
                return;
            };
            let case = decision.case();
            if desk.status.peek().get(&case).is_some_and(Option::is_none) {
                busy.set(false);
                error.set(Some(
                    "A decision for this report is already being saved.".into(),
                ));
                return;
            }
            desk.start.call(Job {
                case,
                run: Box::pin(run),
            });
        } else {
            spawn(async move {
                let _ = run.await;
            });
        }
    };
    // Confirm compares the exact network with the current session and displays its name.
    let scope = proposal.scope;
    let players = if !scope.target.trim().is_empty()
        && matches!(
            proposal.operation,
            "sanction.issue" | "privacy.export" | "privacy.erase"
        ) {
        crate::confirm::Players::NamedPlayer
    } else {
        crate::confirm::Players::Unspecified
    };
    match &*review.read() {
        None => rsx! { p { role: "status", "Checking this action…" } },
        Some(Err(failure)) => rsx! {
            p { role: "alert", "{problem(failure)}" }
            div { class: "ui-row",
                atoll_ui::Button { label: "Try again", on_press: move |_| review.restart() }
                atoll_ui::Button { label: "Cancel", on_press: on_close }
            }
        },
        Some(Ok((plan, _))) => rsx! {
            Confirm { plan: plan.clone(), scope, players, action: proposal.title, destructive: proposal.destructive,
                connected: workspace.connected(), sentences: vec![explanation],
                pending: busy().then(|| "Saving".into()), error: error(),
                on_confirm: confirm, on_cancel: on_close }
        },
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::route_tests::{interact, settle};

    type Gate = std::rc::Rc<tokio::sync::Notify>;

    #[component]
    fn Review() -> Element {
        let decisions = use_context::<Decisions>();
        let finish = use_context::<Gate>();
        rsx! {
            button { id: "confirm", onclick: move |_| {
                let finish = finish.clone();
                decisions.start.call(Job {
                    case: CaseId::generate(),
                    run: Box::pin(async move {
                        finish.notified().await;
                        Err("Sanction recorded. Check the report.".into())
                    }),
                });
            }, "Confirm" }
        }
    }

    fn desk() -> Element {
        let decisions = use_decisions();
        let mut open = use_signal(|| true);
        let finish = use_context_provider(Gate::default);
        rsx! {
            if open() { Review {} }
            button { id: "leave", onclick: move |_| open.set(false), "Change selection" }
            button { id: "finish", onclick: move |_| finish.notify_one(), "Finish" }
            for result in (decisions.status)().into_values() {
                if let Some(message) = result { p { "{message}" } }
                else { p { "Saving" } }
            }
        }
    }

    #[tokio::test]
    async fn leaving_a_dialog_keeps_the_decision_running_and_reports_a_partial_outcome() {
        let mut dom = VirtualDom::new(desk);
        dom.rebuild_in_place();
        interact(&mut dom, "confirm", None);
        settle(&mut dom, "decision pending", |s| s.contains("Saving")).await;
        interact(&mut dom, "leave", None);
        assert!(!dioxus::ssr::render(&dom).contains("Confirm"));
        interact(&mut dom, "finish", None);
        settle(&mut dom, "the failed closure", |s| {
            s.contains("Sanction recorded. Check the report.")
        })
        .await;
    }
}
