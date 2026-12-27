//! Dialog for operations whose receipt is needed for the next step (the
//! new case, the sanction being attached, or an export in progress).
use atoll_types::{ApiError, ErrorCode, Plan};
use dioxus::prelude::*;
use serde_json::Value;

use super::Workspace;
use crate::{confirm::Confirm, instances::Proposal};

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

#[component]
pub(crate) fn Change(
    proposal: Proposal,
    explanation: String,
    on_applied: EventHandler<Value>,
    on_close: EventHandler<()>,
) -> Element {
    let workspace = use_context::<Workspace>();
    let client = workspace.client;
    let planned = proposal.clone();
    let mut review = use_resource(move || {
        let planned = planned.clone();
        async move { client().plan(planned.operation, &planned.input).await }
    });
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let applying = proposal.clone();
    let confirm = move |plan: Plan| {
        if *busy.peek() || !workspace.connected() {
            return;
        }
        let proposal = applying.clone();
        busy.set(true);
        spawn(async move {
            match client()
                .confirm(&plan.digest)
                .apply::<Value>(proposal.operation, &proposal.input, plan.plan_id, None)
                .await
            {
                Ok(receipt) => {
                    on_applied.call(receipt.output);
                    on_close.call(());
                }
                Err(failure) => {
                    busy.set(false);
                    error.set(Some(problem(&failure)));
                }
            }
        });
    };
    let mut scope = proposal.scope.clone();
    scope.network = match &*workspace.networks.read() {
        atoll_ui::ReadState::Ready(list) | atoll_ui::ReadState::Stale { data: list, .. } => list
            .iter()
            .find(|n| Some(n.id) == workspace.network)
            .map(|n| n.name.clone()),
        _ => None,
    }
    .unwrap_or_else(|| "Selected network".into());
    match &*review.read() {
        None => rsx! { p { role: "status", "Checking this action…" } },
        Some(Err(failure)) => rsx! {
            p { role: "alert", "{problem(failure)}" }
            div { class: "ui-row",
                atoll_ui::Button { label: "Try again", on_press: move |_| review.restart() }
                atoll_ui::Button { label: "Cancel", on_press: on_close }
            }
        },
        Some(Ok(plan)) => rsx! {
            Confirm { plan: plan.clone(), scope, action: proposal.title, destructive: proposal.destructive,
                connected: workspace.connected(), sentences: vec![explanation],
                pending: busy().then(|| "Saving".into()), error: error(),
                on_confirm: confirm, on_cancel: on_close }
        },
    }
}
