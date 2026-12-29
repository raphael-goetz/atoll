//! Dialog for operations whose receipt is needed for the next step (the
//! new report, the decision that closes it, or an export in progress).
use atoll_types::{ApiError, CaseId, ErrorCode, NetworkId, Plan, players::PlayerRef};
use dioxus::prelude::*;
use serde_json::Value;
use std::{collections::BTreeMap, pin::Pin};

use super::Workspace;
use crate::{
    actions::Feedback,
    confirm::{Confirm, Failed},
    instances::Proposal,
    support::{
        Workload,
        timeline::decision::{ISSUE, Progress, Reviewed, Said, Steps},
    },
};

fn receipt_text(operation: &str) -> &'static str {
    match operation {
        "support.close" => "Conversation closed.",
        "support.assign" => "Conversation handed over.",
        "moderation.case.open" => "Report saved.",
        "moderation.case.claim" => "You have this report now.",
        "moderation.case.comment" => "Staff note saved.",
        "moderation.case.resolve" => "Report closed.",
        "moderation.appeal.decide" => "Appeal decided.",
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
            "You can’t do that here. Check your rights and limits, and who has this report."
        }
        ErrorCode::NotFound => "This record is no longer available. Refresh the list.",
        ErrorCode::InvalidInput => "Check the reason, length and selection, then try again.",
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.",
        _ => "Couldn’t confirm the result. Check the latest details before trying again.",
    }
    .into()
}

/// The report of a decision. The player, while there is no report yet.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum About {
    Report(CaseId),
    Player(PlayerRef),
}

impl From<&Steps> for About {
    fn from(steps: &Steps) -> Self {
        steps
            .case()
            .map_or_else(|| Self::Player(steps.subject()), Self::Report)
    }
}

struct Job {
    about: About,
    run: Pin<Box<dyn Future<Output = Result<(), String>>>>,
}

/// A callback runs with the scope where it was created. Spawn confirmed
/// decisions here so changing the selection cannot interrupt a later write.
#[derive(Clone, Copy)]
pub(crate) struct Decisions {
    start: Callback<Job>,
    status: Signal<BTreeMap<About, Option<String>>>,
}

pub(super) fn use_decisions() -> Decisions {
    let mut status = use_signal(BTreeMap::new);
    let start = use_callback(move |job: Job| {
        status.write().insert(job.about, None);
        spawn(async move {
            match job.run.await {
                Ok(()) => {
                    status.write().remove(&job.about);
                }
                Err(message) => {
                    status.write().insert(job.about, Some(message));
                }
            }
        });
    });
    use_context_provider(|| Decisions { start, status })
}

impl Decisions {
    /// Run a confirmed decision to its end, also when its dialog goes away.
    /// Returns false while another one about the same report still runs.
    pub(crate) fn run(
        self,
        about: About,
        run: impl Future<Output = Result<(), String>> + 'static,
    ) -> bool {
        if self.status.peek().get(&about).is_some_and(Option::is_none) {
            return false;
        }
        self.start.call(Job {
            about,
            run: Box::pin(run),
        });
        true
    }

    pub(super) fn notices(mut self, network: NetworkId) -> Element {
        rsx! {
            for (id, message) in (self.status)() {
                div { class: "ui-row",
                    if let Some(message) = message {
                        p { role: "alert", "{message}" }
                        match id {
                            About::Report(case) => rsx! { Link { to: crate::support::timeline::link(network,case), "Check report" } },
                            About::Player(player) => rsx! { Link { to: crate::player::permalink(network,player), "Check player" } },
                        }
                        atoll_ui::Button { label:"Dismiss", variant:atoll_ui::ButtonVariant::Ghost,
                            on_press: move |_| { self.status.write().remove(&id); } }
                    } else {
                        p { role:"status", "Saving the decision…" }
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
    steps: Option<Steps>,
    /// What to say afterwards, and in messages about a half done decision.
    done: Option<String>,
    said: Option<Said>,
    /// A warning of the plan that the explanation or the form covers.
    explained: Option<String>,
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
    let durations = move |operation: &str| {
        workspace.catalog.peek().iter().any(|op| {
            op.name == operation
                && op.input_schema["properties"]
                    .get("duration_seconds")
                    .is_some()
        })
    };
    let mut review = use_resource(move || {
        let planned = planned.clone();
        async move {
            let supported = durations(planned.operation);
            super::sanctions::plan(&client(), planned.operation, planned.input, supported).await
        }
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut progress = use_signal(Progress::default);
    let mut stopped = use_signal(|| None::<(Plan, String)>);
    let applying = proposal.clone();
    let following = steps.clone();
    let confirm = use_callback(move |plan: Plan| {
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
        let steps = following.clone();
        let address = match (steps.as_ref().and_then(Steps::case), workspace.network) {
            (Some(case), Some(network)) => crate::support::timeline::link(network, case),
            _ => router.full_route_string(),
        };
        let about = steps.as_ref().map(About::from);
        let message = done
            .clone()
            .unwrap_or_else(|| receipt_text(proposal.operation).into());
        let said = said.clone().unwrap_or(Said {
            player: "this player".into(),
            done: "stopped",
        });
        let durations = durations(match &steps {
            Some(Steps::New { .. } | Steps::Report(_)) => ISSUE,
            _ => proposal.operation,
        });
        let current_client = client();
        let mut reached = *progress.peek();
        busy.set(true);
        let run = async move {
            let result = if let Some(steps) = &steps {
                let reviewed = Reviewed {
                    operation: proposal.operation,
                    input: &proposal.input,
                    plan: &plan,
                    said: &said,
                    durations,
                };
                steps.run(&current_client, reviewed, &mut reached).await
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
                        progress.set(reached);
                        if steps.is_some() {
                            stopped.set(Some((plan, failure.clone())));
                        } else {
                            error.set(Some(failure.clone()));
                        }
                    }
                    if steps.is_some()
                        && let Some(mut queue) = workload
                    {
                        queue.changes += 1;
                    }
                    Err(failure)
                }
            }
        };
        if let Some(about) = about {
            let Some(desk) = decisions else {
                busy.set(false);
                error.set(Some("Reload the page to decide this.".into()));
                return;
            };
            if !desk.run(about, run) {
                busy.set(false);
                error.set(Some("A decision is already being saved.".into()));
            }
        } else {
            spawn(async move {
                let _ = run.await;
            });
        }
    });
    if let Some((plan, message)) = stopped() {
        return rsx! {
            Failed { action: proposal.title, message, on_cancel: on_close,
                on_retry: move |()| {
                    stopped.set(None);
                    confirm.call(plan.clone());
                } }
        };
    }
    // Confirm compares the exact network with the current session and displays its name.
    let scope = proposal.scope;
    let players = if !scope.target.trim().is_empty()
        && matches!(
            proposal.operation,
            "sanction.issue" | "moderation.appeal.decide" | "privacy.export" | "privacy.erase"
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
                connected: workspace.connected(), sentences: vec![explanation], explained_warning: explained,
                pending: busy().then(|| "Saving".into()), error: error(),
                on_confirm: move |plan| confirm.call(plan), on_cancel: on_close }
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
                    about: About::Report(CaseId::generate()),
                    run: Box::pin(async move {
                        finish.notified().await;
                        Err("Diver is muted, but the report is still open.".into())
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
            s.contains("Diver is muted, but the report is still open.")
        })
        .await;
    }
}
