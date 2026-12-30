//! Server groups and their instances (CL-043, CL-045): scaling with a reviewed
//! plan, lifecycle history, live console, log streaming and a read-only
//! workspace browser. Every change goes through plan, review and apply.

mod create;
mod detail;
mod failed;
mod files;
mod groups;
mod health;
mod history;
mod overview;
pub(crate) mod polling;
mod scaling;
mod settings;
mod streams;
mod summary;
#[cfg(test)]
mod tests;
mod versions;

use atoll_client::Client;
use atoll_types::{
    ApiError, ErrorCode, GroupId, InstanceId, NetworkId, NodeId, Plan, TemplateId, Timestamp,
};
use atoll_ui::{Alert, AlertTone, Button, ButtonVariant, Modal, ModalKind, Scope, Status};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

pub(super) use detail::prefetch as prefetch_group;
pub(super) use detail::{GroupScreen, InstanceScreen};
pub(super) use groups::prefetch;
pub(super) use groups::{GroupsScreen, ServerLink, ServersBeside};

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
        Self::group_tab(network, group, None)
    }

    fn group_tab(network: Option<NetworkId>, group: GroupId, tab: Option<&str>) -> Self {
        Self::Group {
            group: Ident(group.to_string()),
            network: network.map(|id| id.to_string()),
            tab: tab.map(str::to_owned),
        }
    }

    pub(super) fn machines(network: Option<NetworkId>) -> Self {
        Self::Machines {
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
    pub placement: Option<scaling::PlacementPolicy>,
    pub target: Option<u32>,
    pub manual: Option<control::Override>,
    pub counter: Option<Counter>,
    pub dev_idle_seconds: Option<u32>,
    pub rollout: Option<Rollout>,
    content: Option<FollowedContent>,
}

impl GroupInfo {
    /// Only the settings replaced by group.scaling.set, independent of live load.
    fn same_rules(&self, other: &Self) -> bool {
        self.id == other.id
            && self.policy == other.policy
            && self.counter == other.counter
            && self.dev_idle_seconds == other.dev_idle_seconds
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Counter {
    unit: String,
    minimum: u32,
    burst: u32,
    idle_seconds: u32,
    // Keep every scheduled window when editing the ordinary limits.
    schedule: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Rollout {
    strategy: String,
    status: String,
    from: u64,
    to: u64,
    recovery: Option<String>,
    #[serde(default)]
    slots: Vec<Replacement>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Replacement {
    old: Lifetime,
    new: Option<Lifetime>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
struct Lifetime {
    instance: InstanceId,
    generation: u64,
}

impl Rollout {
    fn pending(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "rolling_back" | "restoring" | "halted"
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct FollowedContent {
    blocked: Option<BlockedRelease>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct BlockedRelease {
    message: String,
    retrying: bool,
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
    pub retiring: bool,
    #[serde(default)]
    pub canary: bool,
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

    pub(crate) fn connections(&self) -> Option<u32> {
        self.base.runtime.as_ref().and_then(|r| r.connections)
    }
}

/// Read one page of a typed query, or fail with the server's message.
pub(crate) async fn read<T: serde::de::DeserializeOwned>(
    client: &Client,
    operation: &str,
    input: &Value,
) -> Result<T, ApiError> {
    let answer = crate::live::reads::patient(async || client.read::<T>(operation, input).await);
    Ok(answer.await?.output)
}

/// Short, user-facing text for a failed request. Never echoes input values.
pub(crate) fn failure(error: &ApiError) -> String {
    match error.code {
        ErrorCode::Forbidden => "You don’t have access to this. Ask an administrator.".into(),
        ErrorCode::NotFound => "Not found. It may have been removed.".into(),
        ErrorCode::RateLimited => "Too many requests. Wait a moment and try again.".into(),
        ErrorCode::Unavailable => {
            "The machine did not answer. It may be offline or busy. Try again.".into()
        }
        ErrorCode::Conflict => {
            "Something changed while you were working. Reload and review again.".into()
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

/// The frame's review is shared across servers, machines and waiting players.
/// The retention form also calls ChangeDialog and owns its signed hold diff.
#[component]
pub(crate) fn ReviewPanel(
    proposal: Proposal,
    review: Review,
    connected: bool,
    on_confirm: EventHandler<Plan>,
    on_dismiss: EventHandler<()>,
    #[props(default)] sentences: Vec<String>,
) -> Element {
    let pending = matches!(review, Review::Applying(_));
    let error = match &review {
        Review::Failed { message, .. } => Some(message.clone()),
        _ => None,
    };
    let plan = match review {
        Review::Ready(plan) | Review::Applying(plan) => Some(plan.0),
        Review::Failed { plan, .. } => plan.map(|p| p.0),
        Review::Planning => None,
    };
    let Some(plan) = plan else {
        return rsx! {
            Modal { id:"instance-review", title:"What will happen",on_dismiss,
                if let Some(message) = error {
                    Alert { title:"Couldn’t prepare this change",tone:AlertTone::Danger,body:message }
                } else { p { role:"status","Checking the change. Nothing changes until you confirm." } }
            }
        };
    };
    if proposal.operation == crate::retention::CHANGE {
        let id = plan.plan_id;
        return rsx! {
            RetentionReview { key:"{id}", plan:Same(plan), proposal, pending, connected, error, on_dismiss, on_confirm }
        };
    }
    let mut lines = sentences;
    lines.extend(scaling::sentences(proposal.operation, &plan.impact));
    let mut scope = proposal.scope;
    // Confirm checks the immutable network ID against the active session
    // and resolves its display name separately.
    scope.environment = crate::words::environment(&scope.environment).to_owned();
    let players = if proposal.operation.starts_with("group.")
        || proposal.operation.starts_with("instance.")
    {
        crate::confirm::Players::Server
    } else {
        crate::confirm::Players::Unspecified
    };
    rsx! {
        crate::confirm::Confirm { plan,action:proposal.title,scope,players,connected,destructive:proposal.destructive,
            sentences:lines, pending:pending.then(||"Applying".to_owned()),error,on_confirm,on_cancel:on_dismiss }
    }
}

#[component]
fn RetentionReview(
    plan: Same<Plan>,
    proposal: Proposal,
    pending: bool,
    connected: bool,
    error: Option<String>,
    on_dismiss: EventHandler<()>,
    on_confirm: EventHandler<Plan>,
) -> Element {
    let plan = plan.0;
    let (clock, expired) = crate::confirm::use_review_clock(&plan);
    let ready = connected && !pending && error.is_none() && !expired();
    let approved = plan.clone();
    rsx! {
        Modal { id:"instance-review", title:proposal.title.clone(), kind:ModalKind::Confirmation, pending, on_dismiss,
            actions:rsx! {
                Button { id:"retention-apply",label:proposal.title,disabled:!ready,
                    variant:if proposal.destructive {ButtonVariant::Destructive} else {ButtonVariant::Primary},
                    on_press:move |_| if ready && !clock.remaining().is_zero() {on_confirm.call(approved.clone());} }
            },
            p { "{proposal.scope.network} · {proposal.scope.environment} · {proposal.scope.target}" }
            if !connected { p { role:"alert","Review paused. Reconnect before confirming." } }
            if expired() { p { role:"alert","This review expired. Close it and check the action again." } }
            {crate::retention::summary(&plan.impact.changes)}
            for warning in &plan.impact.warnings { p { role:"alert","{warning}" } }
            if let Some(message) = error { p { role:"alert","{message}" } }
        }
    }
}

/// Link back to the acknowledged resource, even if a different tab or
/// server is already open by the time the receipt arrives.
fn outcome(request: &Proposal, output: &Value) -> Option<(&'static str, Route)> {
    let network = Some(request.input["network_id"].as_str()?.parse().ok()?);
    let summary = match request.operation {
        "group.create" => "Server added.",
        "group.scale" => "Atoll accepted the new count.",
        "group.scaling.set" => "Server rules saved.",
        "group.reconcile" => "The server is starting again.",
        "instance.stop" => "Stop requested.",
        "instance.drain" => "Players can finish before the server stops.",
        "group.rollout.begin" => "Atoll accepted the update.",
        "queue.settings.set" => "Waiting room settings saved.",
        "node.cordon" => "Machine availability updated.",
        "node.ports.set" => "Ports saved.",
        "node.resources.set" | "network.resources.set" => "Resource limits saved.",
        _ => return None,
    };
    let group = || request.input["group_id"].as_str()?.parse::<GroupId>().ok();
    let route = match request.operation {
        "queue.settings.set" => Route::queues(network),
        "group.create" => Route::group(network, output["id"].as_str()?.parse().ok()?),
        "group.rollout.begin" | "group.reconcile" => Route::group(network, group()?),
        "group.scale" | "group.scaling.set" => {
            Route::group_tab(network, group()?, Some("settings"))
        }
        "instance.stop" | "instance.drain" => Route::instance(
            network,
            group()?,
            request.input["instance_id"].as_str()?.parse().ok()?,
            Some("history"),
            None,
            None,
        ),
        _ => Route::machines(network),
    };
    Some((summary, route))
}

/// Plan on mount, then apply the reviewed plan only after confirmation.
#[component]
pub(crate) fn ChangeDialog(
    client: Signal<Client>,
    proposal: Proposal,
    connected: bool,
    on_close: EventHandler<()>,
    on_applied: EventHandler<()>,
    base: Option<GroupInfo>,
) -> Element {
    rsx! { ReviewedChange { client, proposal, connected, on_close, base,
        on_result: move |_| { on_applied.call(()); on_close.call(()); }
    } }
}

/// A multi-step action must use the exact receipt, never guess which version
/// was published or which resource was just created by this request.
#[component]
fn ReviewedChange(
    client: Signal<Client>,
    proposal: Proposal,
    connected: bool,
    on_close: EventHandler<()>,
    on_result: EventHandler<Value>,
    #[props(default)] sentences: Vec<String>,
    base: Option<GroupInfo>,
) -> Element {
    // Consecutive setup steps each need a new plan and confirmation. A new
    // target within one step must never inherit an already-open review.
    rsx! {
        for request in [proposal] {
            BoundChange { key: "{request.operation}", client, proposal:request.clone(), connected,
                on_close, on_result, base:base.clone(), sentences:sentences.clone() }
        }
    }
}

async fn checked_plan(
    client: &Client,
    request: &Proposal,
    base: Option<&GroupInfo>,
) -> Result<Plan, ApiError> {
    let plan = client.plan(request.operation, &request.input).await?;
    // Apply checks for changes after planning. Catch replacements made
    // between opening the editor and requesting that plan as well.
    if request.operation == "group.scaling.set" {
        let scope = serde_json::json!({
            "network_id": request.input["network_id"], "group_id": request.input["group_id"]
        });
        let latest: GroupInfo = read(client, "group.get", &scope).await?;
        if base.is_none_or(|old| !old.same_rules(&latest)) {
            return Err(ApiError::new(ErrorCode::Conflict, "Server rules changed."));
        }
    }
    Ok(plan)
}

#[component]
fn BoundChange(
    client: Signal<Client>,
    proposal: Proposal,
    connected: bool,
    on_close: EventHandler<()>,
    on_result: EventHandler<Value>,
    sentences: Vec<String>,
    base: Option<GroupInfo>,
) -> Element {
    let original = use_hook(|| (proposal.clone(), sentences));
    let connected = connected && original.0 == proposal;
    let (proposal, sentences) = original;
    let mut review = use_signal(|| Review::Planning);
    let planned = proposal.clone();
    use_future(move || {
        let proposal = planned.clone();
        let base = base.clone();
        async move {
            let result = checked_plan(&client(), &proposal, base.as_ref()).await;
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
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let confirm = move |plan: Plan| {
        // Both review dialogs check elapsed time on click. The server
        // validates the signed deadline again when applying this exact plan.
        if !connected
            || !matches!(&*review.peek(), Review::Ready(p) if p.0.plan_id == plan.plan_id && p.0.digest == plan.digest)
            || scaling::blocked(&plan.impact)
        {
            return;
        }
        let proposal = applying.clone();
        review.set(Review::Applying(Same(plan.clone())));
        spawn(async move {
            let result = client()
                .confirm(&plan.digest)
                .apply::<Value>(proposal.operation, &proposal.input, plan.plan_id, None)
                .await;
            match result {
                Ok(receipt) => {
                    if let Some(feedback) = feedback
                        && let Some((summary, route)) = outcome(&proposal, &receipt.output)
                    {
                        feedback.saved(format!("{} · {summary}", proposal.scope.target), route);
                    }
                    on_result.call(receipt.output);
                }
                Err(error) => review.set(Review::Failed {
                    plan: Some(Same(plan)),
                    message: failure(&error),
                }),
            }
        });
    };
    rsx! {
        ReviewPanel { proposal, review: review(), connected, sentences, on_confirm: confirm, on_dismiss: on_close }
    }
}
