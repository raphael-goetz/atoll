//! Publication, promotion and forward recovery all use the same registry review.
//! Only publication advances a head. Transfers create a locked destination draft.

mod confirm;
mod consumers;
mod transfer;
mod versions;

use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_ui::{
    Button, ButtonVariant, Choice, ContextMenu, MenuItem, Progress, ProgressVariant, Select,
    Status, StatusPill, TextField, TextKind,
    page::{Ago, CopyField, Details, PageHead},
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Cms, View, back, environment_label, review};
use atoll_ui::Switch;
use confirm::{Action, Confirm};
pub(super) use consumers::Consumers;
pub(super) use versions::staff_names;

pub(super) fn change_counts(entries: &Value) -> String {
    let counts = ["added", "changed", "updated", "removed"]
        .into_iter()
        .filter_map(|kind| {
            entries[kind]
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| format!("{n} {kind}"))
        })
        .collect::<Vec<_>>();
    if counts.is_empty() {
        "No entries changed".into()
    } else {
        counts.join(", ")
    }
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "The version details are incomplete. Refresh to try again.",
        )
    })
}

#[derive(Clone, Deserialize, PartialEq)]
struct Environment {
    name: String,
    generation: u64,
    active: Option<String>,
    settings_version: u64,
    settings: Settings,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Settings {
    target: String,
    capabilities: Vec<String>,
    review: Policy,
}

#[derive(Clone, Deserialize, serde::Serialize, PartialEq)]
struct Policy {
    required_approvals: u16,
    exclude_author: bool,
}

impl Policy {
    fn text(&self) -> String {
        match (self.required_approvals, self.exclude_author) {
            (0, _) => "Staff can publish their own changes".into(),
            (1, true) => "1 independent approval".into(),
            (1, false) => "1 approval".into(),
            (n, true) => format!("{n} independent approvals"),
            (n, false) => format!("{n} approvals"),
        }
    }
}

impl Environment {
    async fn load(cms: Cms, name: &str) -> Result<Self, ApiError> {
        let env: Self = decode(
            cms.read("environment.get", json!({"environment": name}))
                .await?,
        )?;
        if env.name != name {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The environment changed. Refresh to review it.",
            ));
        }
        Ok(env)
    }

    fn summary(&self) -> Element {
        let capabilities = if self.settings.capabilities.is_empty() {
            "None".to_owned()
        } else {
            self.settings.capabilities.join(", ")
        };
        rsx! {
            div { class: "ui-stack",
                div { class: "ui-row",
                    strong { {environment_label(&self.name)} }
                    span { class: "kr-subtle", "Settings v{self.settings_version}" }
                }
                if let Some(head) = &self.active {
                    CopyField { label: "Version {self.generation}", value: head.clone(), compact: true }
                } else {
                    p { "Nothing published yet" }
                }
                p { "Runtime " code { "{self.settings.target}" } }
                p { "Capabilities · {capabilities}" }
                p { "Reviews · " {self.settings.review.text()} }
            }
        }
    }
}

#[component]
pub(super) fn EffectiveSettings(environment: String) -> Element {
    let cms = use_context::<Cms>();
    let mut result = use_resource(use_reactive((&environment,), move |(name,)| async move {
        Environment::load(cms, &name).await
    }));
    rsx! {
        div { class: "kr-stack",
            match result.read().as_ref() {
                Some(Ok(env)) if env.name == environment => env.summary(),
                Some(Err(error)) => rsx! {
                    p { role: "alert", class: "ui-field-error", "{error.message}" }
                    Button { label: "Retry settings", on_press: move |_| result.restart() }
                },
                _ => rsx! { p { class: "ui-loading", role: "status", "Loading settings…" } },
            }
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Deployment {
    release_id: String,
    generation: u64,
    parent: Option<String>,
    digest: String,
    entries: usize,
    artifacts: usize,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Gate {
    generation: u64,
    plan: Option<Schedule>,
    candidate: Option<String>,
    baseline: Option<String>,
    rejections: usize,
    halted: bool,
    restored: Option<String>,
    #[serde(default)]
    completes_at: Option<Timestamp>,
    #[serde(default)]
    completed: Option<Completed>,
    #[serde(default)]
    expired: Vec<String>,
}

impl Gate {
    /// A guard of this draft expired before its publication.
    fn lost(&self, draft: &str) -> bool {
        self.expired.iter().any(|known| known == draft)
    }
}

/// A guard that ended by itself or was cancelled.
#[derive(Clone, Deserialize, PartialEq)]
struct Completed {
    generation: u64,
    reason: String,
    at: Timestamp,
}

impl Completed {
    fn text(&self) -> &str {
        match self.reason.as_str() {
            "accepted" => "The trial passed. Everyone can use this version.",
            "rejected" => "The trial failed. Atoll brought the previous version back.",
            "not_tried" => "Nobody tried this version. Atoll brought the previous version back.",
            "no_consumer" => {
                "No server or app was listening. Atoll brought the previous version back."
            }
            "not_published" => "These changes were not published in time.",
            "cancelled" => "The trial was cancelled before it started.",
            _ => "Check the current version before publishing again.",
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Schedule {
    generation: u64,
    groups: Vec<String>,
    reject_at: u32,
    start_at: Option<Timestamp>,
}

impl Schedule {
    fn audience(&self) -> String {
        let groups = if self.groups.is_empty() {
            "all servers and proxies".into()
        } else {
            format!("servers in {}", self.groups.join(", "))
        };
        let start = self.start_at.map_or_else(
            || "after publication".into(),
            |at| {
                let seconds = Timestamp::now().into_jiff().as_second() - at.into_jiff().as_second();
                atoll_ui::page::relative_time(seconds)
            },
        );
        let noun = if self.reject_at == 1 {
            "rejection"
        } else {
            "rejections"
        };
        format!(
            "Send to {groups} {start}. Bring the previous version back after {} {noun}.",
            self.reject_at
        )
    }
}

#[component]
pub(super) fn DestinationPicker(versions: bool) -> Element {
    let cms = use_context::<Cms>();
    rsx! {
        if cms.envs.read().len() > 1 {
            Select { id: "kraken-destination", label: if versions { "Published in" } else { "Changes for" },
                value: cms.environment(),
                options:cms.places(),
                on_select: move |name: String| {
                    let view = if versions { View::Release { draft:String::new() } } else { View::Review { draft:String::new() } };
                    if name != cms.environment() { cms.go_in(name, view); }
                }
            }
        }
    }
}

#[component]
pub(super) fn More(on_refresh: EventHandler<()>, #[props(default)] versions: bool) -> Element {
    let cms = use_context::<Cms>();
    let (page, view) = if versions {
        (
            "Unpublished changes",
            View::Review {
                draft: String::new(),
            },
        )
    } else {
        (
            "Versions",
            View::Release {
                draft: String::new(),
            },
        )
    };
    rsx! {
        ContextMenu { id: "kr-publish-options", label: "More actions", icon:atoll_ui::Glyph::More, subject: if versions { "Versions" } else { "Publish" },
            items: vec![
                MenuItem::new("other", page),
                MenuItem::new("refresh", if versions { "Refresh" } else { "Refresh and run checks again" }),
            ],
            on_select: move |action: String| match action.as_str() {
                "other" => cms.go(view.clone()),
                "refresh" => on_refresh.call(()),
                _ => {}
            }
        }
    }
}

#[component]
pub(super) fn Release(draft: String) -> Element {
    if draft.is_empty() {
        rsx! { Versions {} }
    } else {
        rsx! { review::Review { draft } }
    }
}

#[component]
fn Versions() -> Element {
    let cms = use_context::<Cms>();
    let (result, mut request) = crate::content::use_check(move || version_board(cms));
    let state = result.read();
    let mut notice = use_signal(String::new);
    rsx! {
        div { class: "kr-publication",
            PageHead { title: "Versions", back: back(cms),
                actions: rsx! { More { versions: true, on_refresh: move |_| request.restart() } }
            }
            DestinationPicker { versions: true }
            if !notice.read().is_empty() {
                p { role: "status", "{notice}" }
            }
            if let Some(at)=state.stale_since() {
                crate::live::RefreshNotice {last_success:at,on_retry:move |_|request.restart()}
            }
            if let (Some((env,history)),Some(checked)) = (&state.value,state.last_success) {
                fieldset { class:"k-stack k-form-root",
                    disabled:state.error.is_some() || request.state().cloned() != UseResourceState::Ready,
                    // The parts of the page read more on their own. Start
                    // them again, or they keep what was true before.
                    for checked in [checked] {
                        Workspace { key: "{checked}", env:env.clone(), history:history.clone(), on_change: move |message| {
                            notice.set(message);
                            request.restart();
                        } }
                    }
                }
            } else if let Some(error)=&state.error {
                p { class:"ui-field-error", role:"alert", "{error.message}" }
                Button { label:"Try again", on_press:move |_|request.restart() }
            } else {
                atoll_ui::page::Waiting { what: "versions" }
            }
        }
    }
}

async fn gate(cms: Cms, env: &Environment) -> Result<Gate, ApiError> {
    let current: Gate = decode(
        cms.read("rollout.get", json!({"environment":env.name}))
            .await?,
    )?;
    if current.generation != env.generation {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Someone published a new version. Refresh before continuing.",
        ));
    }
    Ok(current)
}

async fn version_board(cms: Cms) -> Result<(Environment, Vec<Deployment>), ApiError> {
    let env = Environment::load(cms, &cms.environment()).await?;
    let history: Vec<Deployment> = cms
        .pages("release.history", json!({"environment":cms.environment()}))
        .await?
        .into_iter()
        .map(decode)
        .collect::<Result<_, _>>()?;
    if history.first().map(|d| &d.release_id) != env.active.as_ref() {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "A new version arrived. Refresh before continuing.",
        ));
    }
    Ok((env, history))
}

#[component]
fn Workspace(
    env: Environment,
    history: Vec<Deployment>,
    on_change: EventHandler<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let serial = use_signal(|| 0u64);
    use_context_provider(|| confirm::Sequence(serial));
    rsx! {
        if history.is_empty() {
            p { "Your first published version will appear here." }
            Link { to: View::Review { draft: String::new() }.route(Some(cms.network), cms.env), "See changes to publish" }
        } else {
            versions::History { env: env.clone(), history: history.clone() }
            Consumers { environment: cms.environment() }
            review::Comparison { draft: String::new(), baseline: String::new(), changes: vec![] }
        }
        DeliveryOptions { env: env.clone(), on_change }
        if cms.can("environment.configure") {
            PolicyForm { key: "{env.settings_version}", env: env.clone(), on_change }
        }
        Details { label: "Technical details", remember: "content.versions.settings",
            {env.summary()}
        }
    }
}

#[component]
fn DeliveryOptions(env: Environment, on_change: EventHandler<String>) -> Element {
    let cms = use_context::<Cms>();
    let target = env.clone();
    let mut result = use_resource(move || {
        let target = target.clone();
        async move { gate(cms, &target).await }
    });
    match result.read().as_ref() {
        Some(Ok(current)) => rsx! { GateDetails { env, gate: current.clone(), on_change } },
        Some(Err(error)) => rsx! {
            p { role: "alert", class: "ui-field-error", "{error.message}" }
            Button { label: "Retry delivery settings", on_press: move |_| result.restart() }
        },
        None => rsx! { p { class: "ui-loading", role: "status", "Checking delivery settings…" } },
    }
}

#[component]
pub(super) fn Publication(
    draft: String,
    candidate: String,
    mut open_plan: Signal<bool>,
    on_reload: EventHandler<()>,
    on_publish: EventHandler<Value>,
) -> Element {
    let cms = use_context::<Cms>();
    let serial = use_signal(|| 0u64);
    use_context_provider(|| confirm::Sequence(serial));
    let mut result = use_resource(move || async move {
        let env = Environment::load(cms, &cms.environment()).await?;
        let current = gate(cms, &env).await?;
        // Consume this click once. Retrying, rechecking or closing the dialog
        // must never reopen it without another explicit action.
        let requested = std::mem::take(&mut *open_plan.write());
        Ok::<_, ApiError>((env, current, requested))
    });
    let state = result.read();
    let (env, current, requested) = match state.as_ref() {
        Some(Ok(data)) => data,
        Some(Err(error)) => {
            return rsx! {
                p { class: "ui-field-error", role: "alert", "{error.message}" }
                Button { label: "Retry publication", on_press: move |_| result.restart() }
            };
        }
        None => {
            return rsx! { p { class: "ui-loading", role: "status", "Checking who will receive this version…" } };
        }
    };
    let reserved = !current.halted && current.candidate.as_ref().is_some_and(|c| c != &candidate);
    let open = *requested && current.plan.is_none() && !current.halted && !current.lost(&draft);
    let action = Action::Publish {
        draft,
        candidate: candidate.clone(),
        gate: current.clone(),
    };
    let destination = environment_label(&cms.env.read());
    rsx! {
        if current.plan.is_some() {
            GateDetails { env: env.clone(), gate: current.clone(), on_change: move |_| on_reload.call(()) }
        }
        if reserved {
            p { "Finish the current delivery before publishing another version." }
        } else {
            if current.plan.is_none() && env.active.is_some() && cms.can("rollout.schedule") {
                GuardForm { env: env.clone(), candidate, on_change: move |_| on_reload.call(()) }
            }
            if !cms.can("release.publish") {
                p { "Ask someone with publishing access to publish these changes to {destination}." }
            } else {
                Confirm { action, target: env.clone(), primary: true, open, on_done: on_publish }
            }
        }
    }
}

/// Keep promotion on the same page and bind it to the receipt. A second
/// publication can already have replaced this version by the next read.
#[component]
pub(super) fn Published(receipt: Value) -> Element {
    let cms = use_context::<Cms>();
    let serial = use_signal(|| 0u64);
    use_context_provider(|| confirm::Sequence(serial));
    let selected = receipt.clone();
    let mut result = use_resource(move || {
        let selected = selected.clone();
        async move {
            let env = Environment::load(cms, &cms.environment()).await?;
            let raw = cms
                .read("release.get", json!({"release_id":selected["release_id"]}))
                .await?;
            if raw["release"] != selected["release_id"]
                || raw["digest"] != selected["digest"]
                || raw["generation"] != selected["generation"]
                || raw["environment"] != cms.environment()
            {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "The published version could not be verified.",
                ));
            }
            let manifest = decode::<transfer::Manifest>(raw)?;
            Ok((env, std::rc::Rc::new(manifest)))
        }
    });
    rsx! {
        section { class: "k-stack",
            h2 { role: "status", "Published version " {receipt["generation"].to_string()} " to " {environment_label(&cms.env.read())} }
            Consumers { environment: cms.environment() }
            match result.read().as_ref() {
                Some(Ok((env, manifest))) => rsx! {
                    if env.active.as_deref() != Some(manifest.release.as_str()) {
                        p { "Someone has published a newer version since then." }
                    }
                    transfer::Transfer { env: env.clone(), release: manifest.deployment(), manifest: manifest.clone() }
                },
                Some(Err(error)) => rsx! {
                    p { class: "ui-field-error", role: "alert", "{error.message}" }
                    Button { label: "Retry version details", on_press: move |_| result.restart() }
                },
                None => rsx! { p { class: "ui-loading", role: "status", "Loading version details…" } },
            }
            Link { to: View::Release { draft: String::new() }.route(Some(cms.network), cms.env), "See all versions" }
        }
    }
}

/// How a guard ends without a decision by a person.
const GUARD_TIMES: &str = "After 30 minutes Atoll sends this version to everyone only if at least one participant used it and nobody rejected it. Otherwise the previous version comes back. If no app or proxy has ever connected here, the trial ends after 30 seconds even if servers are waiting.";

#[component]
fn GuardForm(env: Environment, candidate: String, on_change: EventHandler<String>) -> Element {
    let mut groups = use_signal(String::new);
    let mut threshold = use_signal(|| "1".to_owned());
    let mut start = use_signal(String::new);
    let start_at = start().trim().parse::<Timestamp>().ok();
    let reject_at = threshold().parse::<u32>().ok().filter(|count| *count > 0);
    let invalid_time = !start().trim().is_empty() && start_at.is_none();
    let mut groups_list = groups()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect::<Vec<_>>();
    // The operation accepts a set. Show the exact order and membership the
    // registry will return in its impact, including when input repeats an ID.
    groups_list.sort_unstable();
    groups_list.dedup();
    let invalid_groups = !groups().trim().is_empty()
        && (groups_list.is_empty()
            || groups_list.len() > 100
            || groups_list
                .iter()
                .any(|g| g.len() > 128 || g.contains(char::is_whitespace)));
    rsx! {
        details { class: "ui-disclosure",
            summary { "Try this version on a few servers first" }
            div { class: "k-stack",
                p { "Set up the trial before publishing. If enough different servers or apps reject this version, Atoll publishes the previous one again." }
                p { {GUARD_TIMES} }
                TextField { id: "kraken-guard-groups", label: "Servers to try it on", value: groups(),
                    hint: "Separate names with commas. Leave blank for everyone.",
                    error: invalid_groups.then(|| "Use up to 100 names without spaces.".to_owned()),
                    on_edit: move |value| groups.set(value) }
                TextField { id: "kraken-guard-rejections", label: "Rejections before going back",
                    value: threshold(), kind: TextKind::Number, required: true,
                    error: reject_at.is_none().then(|| "Enter a positive whole number.".to_owned()),
                    on_edit: move |value| threshold.set(value) }
                TextField { id: "kraken-guard-start", label: "Earliest delivery",
                    hint: "Use an ISO date and time with a time zone. Leave blank to start after publication.",
                    error: invalid_time.then(|| "Include the time zone, for example +01:00.".to_owned()),
                    value: start(), on_edit: move |value| start.set(value) }
                if let Some(at) = start_at {
                    p { "Scheduled for " Ago { at: at.to_string() } }
                }
                if let Some(reject_at) = reject_at.filter(|_| !invalid_time && !invalid_groups) {
                    Confirm { target: env.clone(),
                        action: Action::Schedule { candidate, schedule: Schedule {
                            generation: env.generation.saturating_add(1), groups: groups_list, reject_at, start_at
                        } },
                        on_done: move |_| on_change.call("Trial scheduled. Publish the approved changes to start it.".into())
                    }
                }
            }
        }
    }
}

/// Change how many people have to agree before a publication.
#[component]
fn PolicyForm(env: Environment, on_change: EventHandler<String>) -> Element {
    let current = env.settings.review.clone();
    let mut approvals = use_signal(|| current.required_approvals.to_string());
    let mut independent = use_signal(|| current.exclude_author);
    let required = approvals().parse::<u16>().ok().filter(|count| *count <= 16);
    let next = required.map(|required_approvals| Policy {
        required_approvals,
        exclude_author: independent(),
    });
    rsx! {
        details { class: "ui-disclosure",
            summary { "Change review policy" }
            div { class: "k-stack",
                TextField { id: "kraken-policy-approvals", label: "Required approvals",
                    value: approvals(), kind: TextKind::Number, required: true,
                    hint: "Use 0 to let one person publish alone.",
                    error: required.is_none().then(|| "Enter a whole number from 0 to 16.".to_owned()),
                    on_edit: move |value| approvals.set(value) }
                Switch { id: "kraken-policy-author", label: "Authors cannot approve their own changes",
                    checked: independent(), on_toggle: move |value| independent.set(value) }
                if let Some(review) = next.filter(|next| *next != current) {
                    Confirm { target: env.clone(),
                        action: Action::Policy { version: env.settings_version, review },
                        on_done: move |_| on_change.call("Review policy changed. Submit open drafts again.".into()) }
                }
            }
        }
    }
}

#[component]
fn GateDetails(env: Environment, gate: Gate, on_change: EventHandler<String>) -> Element {
    let Some(plan) = &gate.plan else {
        return rsx! {
            if let Some(end) = &gate.completed {
                p { class: "ui-field-help",
                    "The trial for version {end.generation} ended " Ago { at: end.at.to_string() } ". " {end.text()}
                }
            }
        };
    };
    let pending = plan.generation > env.generation;
    let blocked = gate.halted && env.generation <= plan.generation;
    let early = plan
        .start_at
        .as_ref()
        .is_some_and(|at| *at > Timestamp::now());
    let (action, effect) = if pending {
        ("Cancel trial", "cancel")
    } else if gate.halted {
        ("Resume delivery", "deliver")
    } else if early {
        ("Withdraw version", "withdraw")
    } else {
        ("Send to everyone", "deliver")
    };
    rsx! {
        div { class: "ui-stack",
            if blocked || gate.halted {
                StatusPill {
                    status: if blocked { Status::Blocked } else { Status::Degraded },
                    label: if blocked { "Delivery stopped" } else { "Checking the previous version" }
                }
            } else {
                span { class: "kr-subtle", if pending { "Trial scheduled" } else { "Trial in progress" } }
            }
            p { "Version {plan.generation} · {gate.rejections} rejections" }
            p { {plan.audience()} }
            if let Some(at) = &gate.completes_at {
                p { class: "ui-field-help", "The trial ends automatically " Ago { at: at.to_string() } "." }
            }
            if gate.baseline.is_some() || gate.restored.is_some() || plan.start_at.is_some() {
                super::Diagnostics { label:"Trial history",
                    if let Some(at) = &plan.start_at { p { "Start time · " Ago { at: at.to_string() } } }
                    if let Some(baseline) = &gate.baseline {
                        CopyField { label: "Previous version", value: baseline.clone(), compact: true }
                    }
                    if let Some(restored) = &gate.restored {
                        CopyField { label: "Restored version", value: restored.clone(), compact: true }
                    }
                }
            }
            if blocked {
                p { "Publish a verified replacement before resuming delivery." }
            } else {
                Confirm { action: Action::Finish { generation: plan.generation, label: action, effect, gate: gate.clone() }, target: env,
                    on_done: move |_| on_change.call("Trial ended.".into()) }
            }
        }
    }
}
