//! Shared plan review. The page owns the request and its pending/error state.
//! Only the exact plan that was opened may reach the confirmation callback.
use atoll_types::{Plan, Timestamp};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Modal, ModalKind, Scope,
    page::{Ago, Details},
};
use dioxus::prelude::*;

/// Dioxus compares the server's immutable plan identity, not a reconstruction
/// from the editor's current fields.
#[derive(Clone)]
pub struct ReviewedPlan(Plan);

impl From<Plan> for ReviewedPlan {
    fn from(plan: Plan) -> Self {
        Self(plan)
    }
}

impl PartialEq for ReviewedPlan {
    fn eq(&self, other: &Self) -> bool {
        self.0.plan_id == other.0.plan_id && self.0.digest == other.0.digest
    }
}

fn summary(sentences: Vec<String>, action: &str) -> Vec<String> {
    let mut lines: Vec<_> = sentences
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(5)
        .collect();
    if lines.is_empty() {
        lines.push(format!("{action}."));
    }
    lines
}

fn blocked(plan: &Plan) -> bool {
    plan.impact.changes["blocked"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

fn unavailable(plan: &Plan, connected: bool, changed: bool, expired: bool) -> Option<&'static str> {
    if changed {
        Some("The target changed. Close this review and check the new action.")
    } else if expired {
        Some("This review expired. Close it and check the action again.")
    } else if !connected {
        Some("Reconnect before confirming.")
    } else if blocked(plan) {
        Some("This change is blocked. Resolve the problem and try again.")
    } else if plan
        .impact
        .approvals
        .iter()
        .any(|approval| !matches!(approval.as_str(), "Human confirmation" | "ops.production"))
    {
        Some("Studio can’t confirm this approval. Ask an administrator to review the change.")
    } else {
        None
    }
}

/// Pass one sentence per entry, based on the returned impact. The operation
/// owner must also disable writes for unmet domain-specific prerequisites.
#[component]
pub fn Confirm(
    #[props(into)] plan: ReviewedPlan,
    action: String,
    scope: Scope,
    #[props(default)] sentences: Vec<String>,
    #[props(default = true)] connected: bool,
    #[props(default)] disabled: bool,
    #[props(default)] destructive: bool,
    pending: Option<String>,
    error: Option<String>,
    on_confirm: EventHandler<Plan>,
    on_cancel: EventHandler<()>,
) -> Element {
    let original = use_hook(|| {
        (
            plan.clone(),
            scope.clone(),
            action.clone(),
            summary(sentences, &action),
        )
    });
    let changed = original.0 != plan || original.1 != scope || original.2 != action;
    let (review, scope, action, lines) = original;
    let plan = review.0;
    let busy = pending.is_some();
    let deadline = plan.expires_at;
    let mut expired = use_signal(|| deadline <= Timestamp::now());
    use_future(move || async move {
        while let Some(left) = deadline.duration_since(Timestamp::now()) {
            let millis = left.as_millis().clamp(1, 60_000) as u32;
            crate::live::wait(millis).await;
        }
        expired.set(true);
    });
    let unavailable = unavailable(
        &plan,
        connected,
        changed,
        expired() || deadline <= Timestamp::now(),
    );
    let ready = !disabled && !busy && unavailable.is_none() && error.is_none();
    let approved = plan.clone();
    let impact = plan.impact;
    let raw = serde_json::to_string_pretty(&impact)
        .unwrap_or_else(|_| "The details couldn’t be displayed.".into());
    let id = format!("plan-review-{}", dioxus::core::current_scope_id().0);
    let variant = if destructive {
        ButtonVariant::Destructive
    } else {
        ButtonVariant::Game
    };
    rsx! {
        Modal { id, title: crate::words::term("plan"), kind: ModalKind::Confirmation,
            on_dismiss: on_cancel, pending: busy,
            actions: rsx! {
                Button { label: action, variant, pending, disabled: !ready,
                    on_press: move |_| {
                        if deadline <= Timestamp::now() {
                            expired.set(true);
                        } else if ready {
                            on_confirm.call(approved.clone());
                        }
                    } }
            },
            div { class: "ui-stack",
                p { "{scope.network} · {scope.environment}" if !scope.target.is_empty() { " · {scope.target}" } }
                if let Some(message) = unavailable { p { role: "alert", "{message}" } }
                if let Some(message) = error { p { role: "alert", "{message}" } }
                if !changed {
                    for line in lines { p { "{line}" } }
                }
                if let Some(count) = impact.affected_players.filter(|count| *count > 0) {
                    Alert { tone: AlertTone::Warning, title: "Players are affected",
                        body: if count == 1 { "This affects 1 player.".to_owned() } else { format!("This affects {count} players.") } }
                }
                for warning in &impact.warnings { p { role: "alert", "{warning}" } }
                if impact.approvals.iter().any(|a| a == "ops.production") {
                    p { "Someone with permission to make live changes must confirm this." }
                }
                if let Some(cost) = &impact.cost { p { "{cost}" } }
                if let Some(migration) = &impact.migration { p { "{migration}" } }
                Details { label: "Technical details",
                    p { "Review expires " Ago { at: plan.expires_at.to_string() } }
                    pre { "{raw}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{Impact, PlanId};
    use std::time::Duration;

    fn plan() -> Plan {
        Plan {
            plan_id: PlanId::generate(),
            digest: "review".into(),
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(60))
                .unwrap(),
            impact: Impact {
                changes: serde_json::json!({"copies":2}),
                affected_players: Some(3),
                ..Impact::default()
            },
        }
    }

    #[test]
    fn keeps_scope_and_warning_visible_and_raw_changes_closed() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                Confirm { plan: plan(), action: "Restart Harbor",
                    scope: Scope { network: "Island".into(), environment: "Live".into(), target: "Harbor".into() },
                    sentences: (1..=6).map(|i| format!("Consequence {i}.")).collect::<Vec<_>>(),
                    on_confirm: |_| {}, on_cancel: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        let (visible, technical) = html.split_once("<details").unwrap();
        for word in [
            "What will happen",
            "Island",
            "Live",
            "Harbor",
            "3 players",
            "Consequence 5",
        ] {
            assert!(visible.contains(word), "{word}");
        }
        assert!(!visible.contains("copies") && !visible.contains("Consequence 6"));
        assert!(technical.contains("copies") && html.contains("Restart Harbor"));
    }

    #[test]
    fn a_review_requires_a_current_matching_plan_and_known_approval() {
        let mut plan = plan();
        assert!(unavailable(&plan, true, false, false).is_none());
        assert!(unavailable(&plan, true, false, true).is_some());
        assert!(unavailable(&plan, true, true, false).is_some());
        assert!(unavailable(&plan, false, false, false).is_some());
        plan.impact.approvals = vec!["Human confirmation".into(), "ops.production".into()];
        assert!(unavailable(&plan, true, false, false).is_none());
        plan.impact.approvals.push("unknown".into());
        assert!(unavailable(&plan, true, false, false).is_some());
    }

    #[test]
    fn blocked_projections_cannot_be_confirmed() {
        let mut dom = VirtualDom::new(|| {
            let mut plan = plan();
            plan.impact.changes = serde_json::json!({"blocked":["Insufficient capacity"]});
            assert!(blocked(&plan));
            rsx! {
                Confirm { plan, action: "Start Harbor", scope: Scope {
                    network: "Island".into(), environment: "Live".into(), target: "Harbor".into()
                }, on_confirm: |_| {}, on_cancel: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("change is blocked") && html.contains("disabled"));
    }
}
