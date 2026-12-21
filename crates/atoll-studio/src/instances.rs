//! Server groups and their instances (CL-043, CL-045): scaling with a reviewed
//! plan, lifecycle history, live console, log streaming and a read-only
//! workspace browser. Every change goes through plan, review and apply.

mod detail;
mod files;
mod groups;
mod streams;
#[cfg(test)]
mod tests;

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, InstanceId, NetworkId, NodeId, Plan, TemplateId,
    Timestamp,
};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, KeyValue, Modal, ModalKind, Scope, Status, StatusPill,
    format_number,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

pub(super) use detail::InstanceScreen;
pub(super) use groups::{GroupScreen, GroupsScreen};

use crate::{Route, control};

/// A group or instance ID segment in the safe URL alphabet. The screens
/// parse it into a typed ID and show a not-found state when that fails.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ident(String);

impl std::str::FromStr for Ident {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if (1..=64).contains(&raw.len())
            && raw
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            Ok(Self(raw.into()))
        } else {
            Err("Invalid identifier")
        }
    }
}

impl std::fmt::Display for Ident {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl Route {
    pub(super) fn groups(network: Option<NetworkId>) -> Self {
        Self::Groups {
            network: network.map(|id| id.to_string()),
        }
    }

    pub(super) fn group(network: Option<NetworkId>, group: GroupId) -> Self {
        Self::Group {
            group: Ident(group.to_string()),
            network: network.map(|id| id.to_string()),
        }
    }

    pub(super) fn instance(
        network: Option<NetworkId>,
        group: GroupId,
        instance: InstanceId,
        view: Option<&str>,
        path: Option<String>,
        file: Option<String>,
    ) -> Self {
        Self::Instance {
            group: Ident(group.to_string()),
            instance: Ident(instance.to_string()),
            network: network.map(|id| id.to_string()),
            view: view.map(str::to_owned),
            path: path.filter(|p| !p.is_empty()),
            file: file.filter(|f| !f.is_empty()),
        }
    }
}

/// The fields of `group.get` and `group.list` that these pages show.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct GroupInfo {
    pub id: GroupId,
    pub name: String,
    pub environment: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub template_id: TemplateId,
    pub revision: u64,
    #[serde(default)]
    pub capacity: Seats,
    pub policy: control::Policy,
    pub manual: Option<control::Override>,
}

/// Published per-process limits. Only player seats are shown.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct Seats {
    #[serde(default)]
    pub players: u32,
}

/// One controller-accepted lifecycle step.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Transition {
    pub generation: u64,
    pub node_id: NodeId,
    pub phase: control::Phase,
    pub at: Timestamp,
    pub reason: String,
}

/// An `instance.list` row. The shared summary keeps the overview's health rule.
#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Replica {
    #[serde(flatten)]
    pub base: control::Instance,
    pub node_id: NodeId,
    pub generation: u64,
    #[serde(default)]
    pub restarts: u32,
    pub port: u16,
    pub revision: u64,
    #[serde(default)]
    pub transitions: Vec<Transition>,
}

impl Replica {
    pub(crate) fn status(&self) -> Status {
        self.base.status()
    }

    /// Accepts console commands: it should run and its phase is serving.
    pub(crate) fn running(&self) -> bool {
        self.base.running()
    }

    pub(crate) fn active(&self) -> bool {
        !self.base.phase.terminal() && self.base.intent == control::Intent::Run
    }

    pub(crate) fn short(&self) -> String {
        short(&self.base.id.to_string())
    }

    pub(crate) fn connections(&self) -> Option<u32> {
        self.base.runtime.as_ref().and_then(|r| r.connections)
    }
}

/// The last six characters identify a replica within its group.
pub(crate) fn short(id: &str) -> String {
    id[id.len().saturating_sub(6)..].to_owned()
}

pub(crate) fn status_pill(replica: &Replica) -> Element {
    let status = replica.status();
    let phase = replica.base.phase;
    rsx! {
        StatusPill { status, label: control::state_label(format!("{phase:?}"), phase, status) }
    }
}

/// Read one page of a typed query, or fail with the server's message.
pub(crate) async fn read<T: serde::de::DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: &Value,
) -> Result<T, ApiError> {
    Ok(client.read::<T>(operation, input).await?.output)
}

/// Short, user-facing text for a failed request. Never echoes input values.
pub(crate) fn failure(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Forbidden => "You don’t have access to this. Ask an administrator.".into(),
        ErrorCode::NotFound => "Not found. It may have been removed.".into(),
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.".into(),
        ErrorCode::Unavailable => {
            "The node did not answer. It may be offline or busy. Try again.".into()
        }
        ErrorCode::Conflict => {
            "The instance changed, for example after a restart. Reload and review again.".into()
        }
        _ => error.message.clone(),
    }
}

/// A change to plan, review and apply, bound to the scope shown on open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Proposal {
    /// Verb and target, e.g. "Stop instance 4F2A9C".
    pub title: String,
    /// Registered operation.
    pub operation: &'static str,
    /// Exact input reviewed and applied.
    pub input: Value,
    /// Network, environment and target shown before confirming (PL-029).
    pub scope: Scope,
    /// Destructive styling for the confirm button.
    pub destructive: bool,
}

/// Plans and impacts lack `PartialEq`. Props compare their serialized form.
#[derive(Clone, Debug)]
pub(crate) struct Same<T>(pub T);

impl<T: serde::Serialize> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_value(&self.0).ok() == serde_json::to_value(&other.0).ok()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Review {
    Planning,
    Ready(Same<Plan>),
    Applying(Same<Plan>),
    Failed {
        plan: Option<Same<Plan>>,
        message: String,
    },
}

/// The impact of a reviewed plan. Step 58 adds a dedicated, side-effect-free
/// scaling plan (CL-007) with affected instances, capacity changes and blocked
/// steps. The scale dialog renders it through this one boundary.
#[component]
pub(crate) fn PlanSummary(impact: Same<Impact>) -> Element {
    let impact = impact.0;
    let resources = if impact.resources.is_empty() {
        "No instances change".to_owned()
    } else {
        format!(
            "{} affected: {}",
            format_number(impact.resources.len()),
            impact
                .resources
                .iter()
                .map(|id| short(id))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    rsx! {
        div { class: "ui-stack",
            KeyValue { items: vec![
                ("Affected instances".into(), resources),
                ("Estimated cost".into(), impact.cost.clone().unwrap_or_else(|| "Unknown".into())),
            ] }
            for warning in &impact.warnings {
                Alert { title: "Blocked or deferred", tone: AlertTone::Warning, body: warning.clone() }
            }
            for approval in &impact.approvals { p { "Approval required · {approval}" } }
            for recovery in &impact.recovery { p { class: "ui-caption", "Recovery · {recovery}" } }
        }
    }
}

/// Presentational review: scope, plan summary and the confirm control.
#[component]
pub(crate) fn ReviewPanel(
    proposal: Proposal,
    review: Review,
    connected: bool,
    on_confirm: EventHandler<Plan>,
    on_dismiss: EventHandler<()>,
    summary: Option<Element>,
) -> Element {
    let pending = matches!(review, Review::Planning | Review::Applying(_));
    let plan = match &review {
        Review::Ready(plan) | Review::Applying(plan) => Some(plan.0.clone()),
        Review::Failed { plan, .. } => plan.as_ref().map(|plan| plan.0.clone()),
        Review::Planning => None,
    };
    let ready = matches!(review, Review::Ready(_)) && connected;
    let confirm = plan.clone();
    let variant = if proposal.destructive {
        ButtonVariant::Destructive
    } else {
        ButtonVariant::Primary
    };
    let label = proposal.title.clone();
    let actions = rsx! {
        Button { label, variant, disabled: !ready,
            pending: matches!(review, Review::Applying(_)).then(|| "Applying".to_owned()),
            on_press: move |_| if ready && let Some(plan) = confirm.clone() { on_confirm.call(plan); } }
    };
    rsx! {
        Modal { id: "instance-review", title: "Review · {proposal.title}", kind: ModalKind::Confirmation,
            pending, actions, on_dismiss,
            div { class: "ui-stack",
                KeyValue { items: vec![
                    ("Network".into(), proposal.scope.network.clone()),
                    ("Environment".into(), proposal.scope.environment.clone()),
                    ("Target".into(), proposal.scope.target.clone()),
                ] }
                if !connected {
                    Alert { title: "Review paused", tone: AlertTone::Danger,
                        body: "Disconnected. Reconnect before confirming." }
                }
                match &review {
                    Review::Planning => rsx! { p { role: "status", "Preparing the plan. Nothing changes until you confirm." } },
                    _ => rsx! {},
                }
                if let Some(plan) = &plan {
                    if let Some(summary) = summary { {summary} } else { PlanSummary { impact: Same(plan.impact.clone()) } }
                    p { class: "ui-caption", "Plan {plan.plan_id} · expires {plan.expires_at}" }
                }
                if let Review::Failed { message, .. } = &review {
                    Alert { title: "Change not applied", tone: AlertTone::Danger, body: message.clone() }
                }
            }
        }
    }
}

/// Plan on mount, then apply the reviewed plan only after confirmation.
#[component]
pub(crate) fn ChangeDialog(
    client: Signal<Client>,
    proposal: Proposal,
    connected: bool,
    on_close: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let mut review = use_signal(|| Review::Planning);
    let planned = proposal.clone();
    use_future(move || {
        let proposal = planned.clone();
        async move {
            let result = client().plan(proposal.operation, &proposal.input).await;
            review.set(match result {
                Ok(plan) => Review::Ready(Same(plan)),
                Err(error) => Review::Failed {
                    plan: None,
                    message: failure(&error),
                },
            });
        }
    });
    let applying = proposal.clone();
    let confirm = move |plan: Plan| {
        let proposal = applying.clone();
        review.set(Review::Applying(Same(plan.clone())));
        spawn(async move {
            let result = client()
                .confirm(&plan.digest)
                .apply::<Value>(proposal.operation, &proposal.input, plan.plan_id, None)
                .await;
            match result {
                Ok(_) => {
                    on_applied.call(());
                    on_close.call(());
                }
                Err(error) => review.set(Review::Failed {
                    plan: Some(Same(plan)),
                    message: failure(&error),
                }),
            }
        });
    };
    rsx! {
        ReviewPanel { proposal, review: review(), connected, on_confirm: confirm, on_dismiss: on_close }
    }
}
