//! Publication, promotion and forward recovery all use the same registry review.
//! Only publication advances a head. Transfers create a locked destination draft.

mod confirm;
mod consumers;
mod transfer;

use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_ui::{
    Badge, Button, ButtonVariant, Card, Choice, Glyph, Progress, ProgressVariant, Select, Status,
    StatusPill, Tag, TagTone, TextField, TextKind,
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Cms, View};
use atoll_ui::Switch;
use confirm::{Action, Confirm};
pub(super) use consumers::Consumers;
use transfer::Transfer;

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "Kraken returned incomplete release data.",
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
            (0, _) => "No votes required for staff drafts".into(),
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
                    strong { "{self.name}" }
                    Badge { label: "Settings v{self.settings_version}" }
                }
                if let Some(head) = &self.active {
                    p { "Generation {self.generation} · " code { "{head}" } }
                } else {
                    p { "No release yet" }
                }
                p { "Runtime " code { "{self.settings.target}" } }
                p { "Capabilities · {capabilities}" }
                p { "Review policy · " {self.settings.review.text()} }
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
        Card { title: "Effective settings", compact: true,
            match result.read().as_ref() {
                Some(Ok(env)) if env.name == environment => env.summary(),
                Some(Err(error)) => rsx! {
                    p { role: "alert", class: "ui-field-error", "{error.message}" }
                    Button { label: "Retry settings", on_press: move |_| result.restart() }
                },
                _ => rsx! { p { role: "status", "Loading settings…" } },
            }
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Approved {
    draft_id: String,
    name: String,
    candidate: String,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Deployment {
    release_id: String,
    generation: u64,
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
    fn text(&self) -> String {
        let reason = match self.reason.as_str() {
            "accepted" => "the canary runs the release and nobody rejected it, so everyone gets it",
            "rejected" => "consumers rejected the release, so the previous one is back",
            "not_tried" => "no canary activated the release, so the previous one is back",
            "no_consumer" => {
                "no server or proxy follows this environment, so the previous release is back"
            }
            "not_published" => "the approved candidate was not published in time",
            "cancelled" => "the release was withdrawn before its start",
            other => other,
        };
        format!(
            "The guard on generation {} ended at {}: {reason}.",
            self.generation, self.at
        )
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
            "All consumers".into()
        } else {
            format!("Groups · {}", self.groups.join(", "))
        };
        let start = self
            .start_at
            .map_or_else(|| "after publication".into(), |at| at.to_string());
        format!(
            "{groups} · {start} · rejection threshold {}",
            self.reject_at
        )
    }
}

struct Board {
    environment: Environment,
    gate: Gate,
    approved: Vec<Approved>,
    published: Option<String>,
    history: Vec<Deployment>,
}

impl Board {
    async fn load(cms: Cms, selected: String) -> Result<Self, ApiError> {
        let name = cms.environment();
        let input = json!({"environment": name});
        let environment = Environment::load(cms, &name).await?;
        let gate: Gate = decode(cms.read("rollout.get", input.clone()).await?)?;
        let drafts = cms.pages("draft.list", input.clone()).await?;
        let published = drafts
            .iter()
            .find(|row| row["draft_id"] == selected)
            .and_then(|row| row["status"]["published"].as_str())
            .map(str::to_owned);
        let approved = drafts
            .into_iter()
            .filter(|item| item["status"] == "approved" && item["environment"] == name)
            .map(decode)
            .collect::<Result<_, _>>()?;
        let history: Vec<Deployment> = cms
            .pages("release.history", input)
            .await?
            .into_iter()
            .map(decode)
            .collect::<Result<_, _>>()?;
        if gate.generation != environment.generation
            || history.first().map(|d| &d.release_id) != environment.active.as_ref()
        {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "A new release arrived. Refresh to inspect it.",
            ));
        }
        Ok(Self {
            environment,
            gate,
            approved,
            published,
            history,
        })
    }
}

#[component]
pub(super) fn Release(draft: String) -> Element {
    let cms = use_context::<Cms>();
    let mut notice = use_signal(String::new);
    let mut refresh = use_signal(|| 0u64);
    let environment = cms.environment();
    rsx! {
        div { class: "k-stack",
            div { class: "ui-row k-heading",
                h2 { "Releases · {environment}" }
                Button { label: "Refresh releases", icon: Glyph::Retry, on_press: move |_| refresh += 1 }
            }
            if !notice.read().is_empty() {
                p { role: "status", "{notice}" }
            }
            for draft in [draft] {
                Workspace {
                    key: "{environment}-{refresh}", draft,
                    on_change: move |message| {
                        notice.set(message);
                        refresh += 1;
                    }
                }
            }
            for name in [environment] {
                Consumers { key: "{name}-consumers-{refresh}", environment: name }
            }
        }
    }
}

#[component]
fn Workspace(draft: String, on_change: EventHandler<String>) -> Element {
    let cms = use_context::<Cms>();
    let serial = use_signal(|| 0u64);
    use_context_provider(|| confirm::Sequence(serial));
    let selected_id = draft.clone();
    let mut result = use_resource(move || Board::load(cms, selected_id.clone()));
    let state = result.read();
    let board = match state.as_ref() {
        Some(Ok(board)) => board,
        Some(Err(error)) => {
            return rsx! {
                p { class: "ui-field-error", role: "alert", "{error.message}" }
                Button { label: "Retry releases", on_press: move |_| result.restart() }
            };
        }
        None => return rsx! { p { role: "status", "Loading release history…" } },
    };
    let env = &board.environment;
    let selected = if draft.is_empty() {
        board.approved.first()
    } else {
        board.approved.iter().find(|row| row.draft_id == draft)
    };
    let options = board
        .approved
        .iter()
        .map(|row| Choice::new(&row.draft_id, format!("{} · {}", row.name, row.draft_id)))
        .collect::<Vec<_>>();
    rsx! {
        div { class: "k-split",
            Card { title: "Approved drafts",
                div { class: "k-stack",
                    if !board.approved.is_empty() {
                        Select {
                            id: "kraken-approved", label: "Release candidate",
                            value: selected.map_or_else(String::new, |row| row.draft_id.clone()),
                            options: if selected.is_none() {
                                std::iter::once(Choice::new("", "Select an approved draft")).chain(options).collect()
                            } else { options },
                            on_select: move |id: String| { cms.go(View::Release { draft: id }); }
                        }
                    }
                    if let Some(item) = selected {
                        Publish { key: "{item.draft_id}", item: item.clone(), env: env.clone(),
                            gate: board.gate.clone(), on_change }
                    } else if let Some(release) = &board.published {
                        p { "Published as " code { "{release}" } }
                    } else if draft.is_empty() {
                        p { class: "ui-field-help", "Submit a draft for review to prepare the next release." }
                        Button { label: "Open explorer", on_press: move |_| { cms.go(View::Explorer); } }
                    } else {
                        p { role: "status", "This draft is no longer available for publication in {env.name}." }
                    }
                }
            }
            Card { title: "Current release",
                tag: rsx! { Tag { label: "Generation {env.generation}", tone: if env.active.is_some() { TagTone::Green } else { TagTone::Neutral } } },
                div { class: "k-stack",
                    {env.summary()}
                    GateDetails { env: env.clone(), gate: board.gate.clone(), on_change }
                    if cms.can("environment.configure") {
                        PolicyForm { key: "{env.settings_version}", env: env.clone(), on_change }
                    }
                }
            }
        }
        Card { title: "Promote or restore",
            tag: rsx! { Tag { label: "Release history", tone: TagTone::Blue } },
            if board.history.is_empty() {
                p { class: "ui-field-help", "The first published release will appear here." }
            } else {
                Transfer { env: env.clone(), history: board.history.clone() }
            }
        }
    }
}

#[component]
fn Publish(
    item: Approved,
    env: Environment,
    gate: Gate,
    on_change: EventHandler<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let id = item.draft_id.clone();
    let reserved = !gate.halted
        && gate
            .candidate
            .as_ref()
            .is_some_and(|c| c != &item.candidate);
    let action = Action::Publish {
        draft: item.draft_id,
        candidate: item.candidate.clone(),
        gate: gate.clone(),
    };
    rsx! {
        div { class: "ui-row",
            StatusPill { status: Status::Healthy, label: "Approved" }
            Button { label: "Inspect changes", on_press: move |_| { cms.go(View::Review { draft: id.clone() }); } }
        }
        p { "Candidate " code { "{item.candidate}" } }
        if reserved {
            p { class: "ui-field-help", "Finish the guarded rollout before publishing another candidate." }
        } else {
            if gate.plan.is_none() && env.active.is_some() && cms.can("rollout.schedule") {
                GuardForm { env: env.clone(), candidate: item.candidate, on_change }
            } else if env.active.is_none() {
                p { class: "ui-field-help", "Guarded rollout becomes available after the first publication." }
            }
            Confirm { action, target: env, primary: true,
                on_done: move |receipt: Value| {
                    let id = receipt["release_id"].as_str().unwrap_or_default();
                    let generation = &receipt["generation"];
                    on_change.call(format!("Published generation {generation} · {id}. Track activation below."));
                }
            }
        }
    }
}

/// How a guard ends without a decision by a person.
const GUARD_TIMES: &str = "After 30 minutes without a decision, everyone receives the release only if at least one consumer of these groups activated it and none rejected it. Otherwise Kraken withdraws it. If no proxy or other content consumer ever connected to this environment, Kraken withdraws it after 30 seconds. Servers of groups that follow it do not count.";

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
            summary { "Set up guarded rollout" }
            div { class: "k-stack",
                p { "Schedule before publishing. Kraken will restore the previous release as a new generation if enough distinct consumers reject this candidate." }
                p { {GUARD_TIMES} }
                TextField { id: "kraken-guard-groups", label: "Consumer groups", value: groups(),
                    hint: "Separate groups with commas. Leave blank for everyone.",
                    error: invalid_groups.then(|| "Use up to 100 group IDs without spaces.".to_owned()),
                    on_edit: move |value| groups.set(value) }
                TextField { id: "kraken-guard-rejections", label: "Rejections before recovery",
                    value: threshold(), kind: TextKind::Number, required: true,
                    error: reject_at.is_none().then(|| "Enter a positive whole number.".to_owned()),
                    on_edit: move |value| threshold.set(value) }
                TextField { id: "kraken-guard-start", label: "Earliest delivery (UTC)",
                    hint: "Use 2030-01-01T12:00:00Z or leave blank for delivery after publication.",
                    error: invalid_time.then(|| "Use a date and time with a UTC offset.".to_owned()),
                    value: start(), on_edit: move |value| start.set(value) }
                if let Some(reject_at) = reject_at.filter(|_| !invalid_time && !invalid_groups) {
                    Confirm { target: env.clone(),
                        action: Action::Schedule { candidate, schedule: Schedule {
                            generation: env.generation.saturating_add(1), groups: groups_list, reject_at, start_at
                        } },
                        on_done: move |_| on_change.call("Guard scheduled. Publish the approved candidate to begin delivery.".into())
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
            p { class: "ui-field-help", "No rollout guard" }
            if let Some(end) = &gate.completed { p { class: "ui-field-help", {end.text()} } }
        };
    };
    let pending = plan.generation > env.generation;
    let blocked = gate.halted && env.generation <= plan.generation;
    let early = plan
        .start_at
        .as_ref()
        .is_some_and(|at| *at > Timestamp::now());
    let (action, effect) = if pending {
        ("Cancel guard", "cancel")
    } else if gate.halted {
        ("Resume delivery", "deliver")
    } else if early {
        ("Withdraw release", "withdraw")
    } else {
        ("Expand rollout", "deliver")
    };
    rsx! {
        div { class: "ui-stack",
            StatusPill {
                status: if blocked { Status::Blocked } else if gate.halted { Status::Degraded } else { Status::Syncing },
                label: if blocked { "Rollout halted" } else if gate.halted { "Awaiting recovery check" }
                    else if pending { "Guard scheduled" } else { "Guarded rollout" }
            }
            p { "Generation {plan.generation} · {gate.rejections} rejections" }
            p { {plan.audience()} }
            if let Some(at) = &gate.completes_at {
                p { class: "ui-field-help", "Ends by itself at {at} without a decision." }
            }
            if let Some(baseline) = &gate.baseline { p { "Baseline " code { "{baseline}" } } }
            if let Some(restored) = &gate.restored { p { "Recovered to " code { "{restored}" } } }
            if blocked {
                p { "Publish a verified replacement before resuming delivery." }
            } else {
                Confirm { action: Action::Finish { generation: plan.generation, label: action, effect, gate: gate.clone() }, target: env,
                    on_done: move |_| on_change.call("Rollout guard removed.".into()) }
            }
        }
    }
}
