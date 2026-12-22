use std::collections::BTreeSet;

use atoll_types::Plan;
use atoll_ui::{Modal, ModalKind, Stepper};

use super::*;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Clone, PartialEq)]
pub(super) enum Action {
    Publish {
        draft: String,
        candidate: String,
        gate: Gate,
    },
    Promote {
        release: String,
        digest: String,
    },
    Restore {
        release: String,
        digest: String,
        entries: Option<BTreeSet<String>>,
    },
    Schedule {
        candidate: String,
        schedule: Schedule,
    },
    Finish {
        generation: u64,
        label: &'static str,
        /// What the pressed button promises. The operation refuses another effect.
        effect: &'static str,
        gate: Gate,
    },
    Policy {
        version: u64,
        review: Policy,
    },
}

impl Action {
    fn steps(&self, confirming: bool) -> Element {
        let (label, source, finish) = match self {
            Self::Publish { .. } => ("Publication", "Approved draft", "Publish"),
            Self::Promote { .. } => ("Promotion", "Source release", "Submit promotion"),
            Self::Restore { .. } => ("Restore", "Source release", "Submit restore"),
            Self::Schedule { .. } | Self::Finish { .. } | Self::Policy { .. } => return rsx! {},
        };
        rsx! {
            Stepper { label, current: if confirming { 2 } else { 1 },
                steps: vec![source.into(), self.review_label().into(), finish.into()] }
        }
    }

    fn operation(&self) -> &'static str {
        match self {
            Self::Publish { .. } => "release.publish",
            Self::Promote { .. } => "release.promote",
            Self::Restore { .. } => "release.restore",
            Self::Schedule { .. } => "rollout.schedule",
            Self::Finish { .. } => "rollout.finish",
            Self::Policy { .. } => "environment.configure",
        }
    }

    fn label(&self, target: &str) -> String {
        match self {
            Self::Publish { draft, gate, .. } if gate.lost(draft) => {
                format!("Publish without guard to {target}")
            }
            Self::Publish { .. } => format!("Publish to {target}"),
            Self::Promote { .. } => format!("Submit promotion to {target}"),
            Self::Restore { .. } => format!("Submit restore for {target}"),
            Self::Schedule { .. } => format!("Schedule guard for {target}"),
            Self::Finish { label, .. } => format!("{label} for {target}"),
            Self::Policy { .. } => format!("Change review policy of {target}"),
        }
    }

    fn review_label(&self) -> &'static str {
        match self {
            Self::Publish { .. } => "Review release",
            Self::Promote { .. } => "Review promotion",
            Self::Restore { .. } => "Review restore",
            Self::Schedule { .. } => "Review guard",
            Self::Finish { .. } => "Review rollout change",
            Self::Policy { .. } => "Review policy change",
        }
    }

    fn input(&self, environment: &str) -> Value {
        match self {
            Self::Publish {
                draft,
                candidate,
                gate,
            } => {
                let mut input = json!({"draft_id":draft,"candidate":candidate});
                if gate.lost(draft) {
                    input["drop_guard"] = json!(true);
                }
                input
            }
            Self::Promote { release, .. } => {
                json!({"release_id":release,"environment":environment})
            }
            Self::Restore {
                release, entries, ..
            } => {
                let mut input = json!({"release_id":release});
                if let Some(ids) = entries {
                    input["entries"] = json!(ids);
                }
                input
            }
            Self::Schedule {
                candidate,
                schedule,
            } => json!({
                "environment":environment,"candidate":candidate,
                "plan":{"generation":schedule.generation,"groups":schedule.groups,
                    "reject_at":schedule.reject_at,"start_at":schedule.start_at}
            }),
            Self::Finish {
                generation, effect, ..
            } => json!({"environment":environment,"generation":generation,"effect":effect}),
            Self::Policy { version, review } => json!({
                "environment":environment,"expected_version":version,
                "required_approvals":review.required_approvals,"exclude_author":review.exclude_author
            }),
        }
    }

    fn description(&self) -> Element {
        match self {
            Self::Publish {
                draft,
                candidate,
                gate,
            } => rsx! {
                p { "Publish approved draft " code { "{draft}" } }
                p { "Candidate " code { "{candidate}" } }
                if let Some(schedule) = gate.plan.as_ref().filter(|p| p.generation > gate.generation) {
                    p { "Delivery · " {schedule.audience()} }
                } else if gate.lost(draft) {
                    p { class: "ui-field-error", "The guard of this draft expired. Schedule it again, or publish to every consumer at once." }
                } else if gate.plan.is_some() && gate.restored.is_none() {
                    p { "The existing guard will hold delivery. Finish that rollout separately to resume updates." }
                } else {
                    p { "All consumers can activate this generation at their next safe boundary." }
                }
            },
            Self::Promote { release, .. } | Self::Restore { release, .. } => rsx! {
                p { "Source release " code { "{release}" } }
                if let Self::Restore { entries: Some(entries), .. } = self {
                    p { "Restore {entries.len()} entries. Keep all other current pins." }
                    for entry in entries { code { key: "{entry}", "{entry}" } }
                } else {
                    p { "Reuse all pinned revisions and artifacts." }
                }
                p { "This opens a locked draft for destination review. The live release stays in place until publication." }
            },
            Self::Schedule {
                candidate,
                schedule,
            } => rsx! {
                p { "Guard generation {schedule.generation}. Publish separately after scheduling." }
                p { "Candidate " code { "{candidate}" } }
                p { {schedule.audience()} }
                p { "Authorize automatic recovery to the current release if the threshold is reached." }
                p { {GUARD_TIMES} }
            },
            Self::Finish {
                generation,
                effect,
                gate,
                ..
            } => rsx! {
                p { "Remove the guard on generation {generation}." }
                if let Some(schedule) = &gate.plan {
                    p { "Current guard · " {schedule.audience()} }
                }
                if *effect == "cancel" {
                    p { "The unpublished candidate will no longer have an automatic recovery rule." }
                } else if *effect == "withdraw" {
                    p { "The release has not started. This withdraws it and publishes the baseline again." }
                } else {
                    p { "All eligible groups can receive the current release." }
                }
            },
            Self::Policy { review, .. } => rsx! {
                p { "New review policy: " {review.text()} }
            },
        }
    }
}

#[derive(Clone, PartialEq)]
struct Request {
    network: String,
    origin: String,
    target: Environment,
    action: Action,
}

impl Request {
    async fn plan(&self, cms: Cms) -> Result<Plan, ApiError> {
        let input = self.action.input(&self.target.name);
        let plan = cms.plan(self.action.operation(), input).await?;
        // Gate impacts only include generation. Check the settings shown to
        // the operator against the version captured while preparing the plan.
        if matches!(
            self.action,
            Action::Schedule { .. } | Action::Finish { .. } | Action::Policy { .. }
        ) && Environment::load(cms, &self.target.name).await? != self.target
        {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "The environment changed. Refresh releases to review the current settings.",
            ));
        }
        // The registry binds delivery policy as a precondition on publication
        // and finish, but does not include that prior policy in the impact.
        if let Action::Publish { gate, .. } | Action::Finish { gate, .. } = &self.action {
            let current: Gate = decode(
                cms.read("rollout.get", json!({"environment":self.target.name}))
                    .await?,
            )?;
            if &current != gate {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "Delivery changed. Refresh releases to check the guard.",
                ));
            }
        }
        Ok(plan)
    }

    // The operator reviewed the head and settings on the page before asking
    // for a plan. Never substitute newer ones between that read and the plan.
    fn matches(&self, plan: &Plan) -> bool {
        let changes = &plan.impact.changes;
        let summary = match &self.action {
            Action::Publish {
                draft, candidate, ..
            } => {
                if changes["draft_id"] != *draft || changes["candidate"] != *candidate {
                    return false;
                }
                &changes["publish"]
            }
            Action::Promote { release, digest } => {
                if changes["kind"]["promotion"] != *release
                    || changes["proposal"]["digest"] != *digest
                {
                    return false;
                }
                &changes["proposal"]
            }
            Action::Restore {
                release,
                digest,
                entries,
            } => {
                if changes["kind"]["rollback"] != *release
                    || (entries.is_none() && changes["proposal"]["digest"] != *digest)
                {
                    return false;
                }
                &changes["proposal"]
            }
            Action::Schedule {
                candidate,
                schedule,
            } => {
                return changes["environment"] == self.target.name
                    && changes["generation"] == self.target.generation
                    && decode::<Schedule>(changes["plan"].clone()).as_ref().ok() == Some(schedule)
                    && changes["candidate"] == *candidate
                    && changes["baseline"] == json!(self.target.active);
            }
            Action::Policy { review, .. } => {
                return changes["environment"] == self.target.name
                    && changes["after"] == json!(review);
            }
            Action::Finish { .. } => {
                return changes["environment"] == self.target.name
                    && changes["generation"] == self.target.generation
                    && changes["plan"].is_null();
            }
        };
        summary["environment"] == self.target.name
            && summary["parent"] == json!(self.target.active)
            && summary["settings_version"] == self.target.settings_version
            && summary["generation"].as_u64() == self.target.generation.checked_add(1)
    }

    fn effects(&self, plan: &Plan) -> Element {
        let changes = &plan.impact.changes;
        let summary = changes.get("proposal").or_else(|| changes.get("publish"));
        let entries = &changes["entries"];
        rsx! {
            p { strong { "Network " } code { "{self.network}" } }
            p { "Workspace · {self.origin}" }
            {self.target.summary()}
            {self.action.description()}
            if let Some(summary) = summary {
                p { "Next generation · " {summary["generation"].to_string()} }
                p { {entries["added"].to_string()} " added · " {entries["updated"].to_string()} " updated · " {entries["removed"].to_string()} " removed" }
                p { "Snapshot " code { {summary["digest"].as_str().unwrap_or_default()} } }
            }
            if let Some(ids) = changes["retirements"].as_array().filter(|v| !v.is_empty()) {
                p { class: "ui-field-error", "Permanently retire {ids.len()} identities" }
                for id in ids { code { {id.as_str().unwrap_or_default()} } }
            }
            for warning in &plan.impact.warnings { p { "{warning}" } }
            for recovery in &plan.impact.recovery { p { "{recovery}" } }
            for grant in &plan.impact.approvals { p { "Requires confirmation with " code { "{grant}" } } }
            p { class: "ui-field-help", "Plan expires {plan.expires_at}" }
            code { "{plan.digest}" }
        }
    }
}

#[derive(Clone)]
struct Review {
    request: Request,
    plan: Plan,
    serial: u64,
}

impl Review {
    fn current(&self, request: &Request, serial: u64) -> bool {
        self.serial == serial && &self.request == request && self.plan.expires_at > Timestamp::now()
    }

    fn confirms(&self, receipt: &Value) -> bool {
        if let Action::Policy { review, .. } = &self.request.action {
            return receipt["name"] == self.request.target.name
                && receipt["settings"]["review"] == json!(review);
        }
        if receipt["environment"] != self.request.target.name {
            return false;
        }
        let changes = &self.plan.impact.changes;
        match self.request.action {
            Action::Publish { .. } => {
                receipt["release_id"].is_string()
                    && receipt["release_id"] == changes["release_id"]
                    && receipt["generation"] == changes["publish"]["generation"]
                    && receipt["digest"] == changes["publish"]["digest"]
            }
            Action::Promote { .. } | Action::Restore { .. } => {
                receipt["draft_id"].is_string() && receipt["candidate"].is_string()
            }
            Action::Schedule { .. } => receipt == changes,
            // A withdrawn release adds the generation that restores the baseline.
            Action::Finish { .. } => receipt["plan"].is_null(),
            Action::Policy { .. } => false,
        }
    }
}

// One outstanding review per board. A second intent supersedes even a plan
// that is still in flight, so two modal confirmations cannot stack.
#[derive(Clone, Copy)]
pub(super) struct Sequence(pub Signal<u64>);

#[component]
pub(super) fn Confirm(
    action: Action,
    target: Environment,
    #[props(default)] primary: bool,
    on_done: EventHandler<Value>,
) -> Element {
    let cms = use_context::<Cms>();
    let Sequence(mut serial) = use_context::<Sequence>();
    let mut pending = use_signal(|| false);
    let mut review = use_signal(|| None::<Review>);
    let mut error = use_signal(String::new);
    let mut invalid = use_signal(|| false);
    let name = action.operation();
    let allowed = cms.can(name);
    let connected = cms.connected();
    let request = Request {
        network: cms.network(),
        origin: cms.environment(),
        target,
        action,
    };
    let to_plan = request.clone();
    let begin = move |_| {
        if pending() || !cms.can(name) || !cms.connected() {
            return;
        }
        let request = to_plan.clone();
        serial += 1;
        let ticket = serial();
        error.set(String::new());
        invalid.set(false);
        pending.set(true);
        spawn(async move {
            let result = request.plan(cms).await;
            pending.set(false);
            if ticket != serial() {
                return;
            }
            match result {
                Ok(plan) if request.matches(&plan) => review.set(Some(Review {
                    request,
                    plan,
                    serial: ticket,
                })),
                Ok(_) => error.set(
                    "The destination or pinned snapshot changed. Refresh releases to review again."
                        .into(),
                ),
                Err(e) => error.set(e.message),
            }
        });
    };
    let trigger = request.action.review_label();
    let steps = request.action.steps(false);
    let dialog = review().filter(|r| r.serial == serial()).map(|open| {
        let changed = !open.current(&request, serial()) || invalid();
        let label = open.request.action.label(&open.request.target.name);
        let effects = open.request.effects(&open.plan);
        let confirmation = open.request.action.steps(true);
        let destructive = open.plan.impact.changes["retirements"].as_array().is_some_and(|ids| !ids.is_empty());
        let apply = move |_| {
            if !open.current(&request, serial()) {
                invalid.set(true);
                return;
            }
            if pending() || invalid() || !cms.can(name) || !cms.connected() {
                return;
            }
            let input = open.request.action.input(&open.request.target.name);
            let approved = open.clone();
            error.set(String::new());
            pending.set(true);
            spawn(async move {
                let result = cms.apply(name, input, &approved.plan).await;
                pending.set(false);
                match result {
                    Ok(receipt) if approved.confirms(&receipt) => {
                        review.set(None);
                        on_done.call(receipt);
                    }
                    Ok(_) => {
                        invalid.set(true);
                        error.set("Unexpected receipt. Refresh releases to check the outcome before retrying.".into());
                    }
                    Err(e) if e.retryable => error.set(format!(
                        "{} Retry this plan to check its receipt.",
                        e.message
                    )),
                    Err(e) => {
                        invalid.set(true);
                        error.set(e.message);
                    }
                }
            });
        };
        rsx! {
            Modal {
                id: "kraken-confirm", title: "{label}?", kind: ModalKind::Confirmation, pending: pending(),
                on_dismiss: move |_| { review.set(None); error.set(String::new()); },
                actions: rsx! {
                    Button { label, variant: if destructive { ButtonVariant::Destructive } else { ButtonVariant::Primary },
                        disabled: changed || !allowed || !connected, pending: pending().then(|| "Applying…".to_owned()),
                        on_press: apply }
                },
                div { class: "ui-stack",
                    {confirmation}
                    StatusPill { status: if connected { Status::Healthy } else { Status::Offline },
                        label: if connected { "Connected" } else { "Reconnect before confirming" } }
                    {effects}
                    if pending() { Progress { label: "Applying…" } }
                    if !allowed {
                        p { role: "alert", class: "ui-field-error", "Publishing access is no longer available." }
                    }
                    if !error.read().is_empty() {
                        p { role: "alert", class: "ui-field-error", "{error}" }
                    }
                    if changed {
                        p { role: "alert", "This review is no longer current. Close and refresh releases." }
                    }
                }
            }
        }
    });
    // Keep the invoker mounted throughout review for native dialog focus return.
    rsx! {
        div { class: "ui-stack",
            {steps}
            div { class: "ui-row",
                Button { label: trigger, disabled: !allowed || !connected,
                    variant: if primary { ButtonVariant::Primary } else { ButtonVariant::Neutral },
                    pending: pending().then(|| "Checking…".to_owned()), on_press: begin }
            }
            if pending() && dialog.is_none() {
                Progress { label: "Checking…" }
            }
            if let Some(dialog) = dialog {
                {dialog}
            } else if !allowed {
                p { class: "ui-field-help", "Publishing access is required." }
            } else if !connected {
                p { class: "ui-field-help", "Reconnect to review this change." }
            } else if !error.read().is_empty() {
                p { role: "alert", class: "ui-field-error", "{error}" }
            }
        }
    }
}
