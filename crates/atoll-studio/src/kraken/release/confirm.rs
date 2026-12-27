use std::collections::BTreeSet;

use crate::confirm::Confirm as PlanDialog;
use atoll_types::Plan;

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
        let target = environment_label(target);
        match self {
            Self::Publish { draft, gate, .. } if gate.lost(draft) => {
                format!("Publish to {target} without a trial")
            }
            Self::Publish { .. } => format!("Publish to {target}"),
            Self::Promote { .. } => format!("Prepare for {target}"),
            Self::Restore { .. } => format!("Prepare restore for {target}"),
            Self::Schedule { .. } => format!("Schedule delivery for {target}"),
            Self::Finish { label, .. } => format!("{label} for {target}"),
            Self::Policy { .. } => format!("Change review policy of {target}"),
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

    fn description(&self) -> Vec<String> {
        match self {
            Self::Publish { draft, gate, .. } => {
                if let Some(schedule) = gate
                    .plan
                    .as_ref()
                    .filter(|p| p.generation > gate.generation)
                {
                    vec![schedule.audience()]
                } else if gate.lost(draft) {
                    vec!["The trial expired. Everyone will get this version at once without automatic recovery.".into()]
                } else if gate.plan.is_some() && gate.restored.is_none() {
                    vec!["Delivery is on hold. Finish the current trial to resume updates.".into()]
                } else {
                    vec!["Servers and proxies can switch as soon as it is safe.".into()]
                }
            }
            Self::Promote { .. } | Self::Restore { .. } => vec![
                if let Self::Restore {
                    entries: Some(entries),
                    ..
                } = self
                {
                    format!(
                        "Bring back {} selected entries and keep everything else as it is.",
                        entries.len()
                    )
                } else {
                    "Use all content and files from this version.".into()
                },
                "Players keep the current version until you publish these changes.".into(),
            ],
            Self::Schedule { schedule, .. } => vec![
                format!(
                    "Schedule a trial for version {} before you publish it.",
                    schedule.generation
                ),
                schedule.audience(),
                "If enough servers reject the new version, Atoll will restore the current one."
                    .into(),
                GUARD_TIMES.into(),
            ],
            Self::Finish {
                generation,
                effect,
                gate,
                ..
            } => {
                let mut lines = vec![format!("End the trial for version {generation}.")];
                if let Some(schedule) = &gate.plan {
                    lines.push(schedule.audience());
                }
                lines.push(match *effect {
                    "cancel" => "If you publish these changes, automatic recovery will be off.",
                    "withdraw" => "This withdraws the scheduled version and publishes the previous one again.",
                    _ => "All eligible servers can receive the current version.",
                }.into());
                lines
            }
            Self::Policy { review, .. } => vec![
                format!("{}.", review.text()),
                "Authors must submit open changes again.".into(),
            ],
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
                "The destination changed. Refresh to see the current settings.",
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
                    "Delivery changed. Refresh to check the current settings.",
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

    fn effects(&self, plan: &Plan) -> Vec<String> {
        let changes = &plan.impact.changes;
        let mut lines = self.action.description();
        if let Some(ids) = changes["retirements"].as_array().filter(|v| !v.is_empty()) {
            lines.insert(
                0,
                format!(
                    "Permanently retire {} content IDs. They cannot be used again.",
                    ids.len()
                ),
            );
        }
        if let Some(entries) = changes.get("entries").filter(|value| value.is_object()) {
            lines.push(change_counts(entries));
        }
        if matches!(self.action, Action::Promote { .. } | Action::Restore { .. }) {
            lines.push(format!("{}.", self.target.settings.review.text()));
        }
        lines
    }

    fn scope(&self, plan: &Plan) -> atoll_ui::Scope {
        let changes = &plan.impact.changes;
        let version = changes
            .get("proposal")
            .or_else(|| changes.get("publish"))
            .and_then(|proposal| proposal["generation"].as_u64());
        let target = environment_label(&self.target.name);
        atoll_ui::Scope {
            network: self.network.clone(),
            environment: if self.target.name == self.origin {
                target
            } else {
                format!("{} → {target}", environment_label(&self.origin))
            },
            target: version.map_or_else(
                || crate::words::term("kraken").to_owned(),
                |v| format!("Version {v}"),
            ),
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
    /// Only call after matching the receipt to this plan. A transfer or a
    /// restore opens a proposal, so its link leads to review, not a live version.
    fn feedback(&self, cms: Cms, receipt: &Value, notices: crate::actions::Feedback) {
        let destination = &self.request.target.name;
        let place = environment_label(destination);
        let summary = match &self.request.action {
            Action::Publish { .. } => {
                format!("Published version {} to {place}.", receipt["generation"])
            }
            Action::Promote { .. } => format!("Changes ready for review in {place}."),
            Action::Restore { .. } => format!("Restore ready for review in {place}."),
            Action::Schedule { .. } => format!("Delivery scheduled for {place}."),
            Action::Finish { .. } => format!("Delivery updated in {place}."),
            Action::Policy { .. } => format!("Review rules updated in {place}."),
        };
        let view = match receipt["draft_id"].as_str() {
            Some(id)
                if matches!(
                    self.request.action,
                    Action::Promote { .. } | Action::Restore { .. }
                ) =>
            {
                View::Review {
                    draft: id.to_owned(),
                }
            }
            _ => View::Release {
                draft: String::new(),
            },
        };
        notices.saved(summary, view.route(Some(cms.network), destination));
    }

    fn current(&self, request: &Request, serial: u64) -> bool {
        // PlanDialog owns the ticking deadline. Check the original server
        // interval here, never the staff computer’s absolute time.
        self.serial == serial
            && &self.request == request
            && !crate::confirm::lifetime(&self.plan).is_zero()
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
    #[props(default)] open: bool,
    on_done: EventHandler<Value>,
) -> Element {
    let cms = use_context::<Cms>();
    let notices = use_context::<crate::actions::Feedback>();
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
    let begin = use_callback(move |()| {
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
                Ok(_) => error
                    .set("The destination or content changed. Refresh before continuing.".into()),
                Err(e) => error.set(e.message),
            }
        });
    });
    use_future(move || async move {
        if open && *serial.peek() == 0 {
            begin.call(());
        }
    });
    let trigger = request.action.label(&request.target.name);
    let dialog = review().filter(|r| r.serial == serial()).map(|open| {
        let changed = !open.current(&request, serial()) || invalid();
        let label = open.request.action.label(&open.request.target.name);
        let scope = open.request.scope(&open.plan);
        let mut effects = open.request.effects(&open.plan);
        let plan = open.plan.clone();
        let failure = if !allowed {
            Some("Publishing access is no longer available.".to_owned())
        } else if changed {
            Some(if error.read().is_empty() {
                "The changes are out of date. Close this window and refresh.".to_owned()
            } else {
                error()
            })
        } else {
            // A transient failure must leave this exact plan retryable. The
            // shared dialog treats its error prop as a permanent block.
            if !error.read().is_empty() {
                effects.insert(0, error());
            }
            None
        };
        let destructive = open.plan.impact.changes["retirements"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty());
        let apply = move |reviewed: Plan| {
            if !open.current(&request, serial())
                || reviewed.plan_id != open.plan.plan_id
                || reviewed.digest != open.plan.digest
            {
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
                        approved.feedback(cms, &receipt, notices);
                        on_done.call(receipt);
                    }
                    Ok(_) => {
                        invalid.set(true);
                        error.set("The result was unexpected. Refresh before trying again.".into());
                    }
                    Err(e) if e.retryable => error.set(format!(
                        "{} Choose the same action again to check whether it went through.",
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
            PlanDialog {
                plan, action: label, scope, sentences: effects, destructive, connected,
                disabled: changed || !allowed, error: failure,
                pending: pending().then(|| "Applying…".to_owned()), on_confirm: apply,
                on_cancel: move |_| { review.set(None); error.set(String::new()); }
            }
        }
    });
    // Keep the invoker mounted throughout review for native dialog focus return.
    rsx! {
        div { class: "ui-stack",
            div { class: "ui-row",
                Button { id: "kraken-{name}", label: if primary && dialog.is_some() { "Review and publish".to_owned() } else { trigger },
                    disabled: !allowed || !connected || dialog.is_some(),
                    variant: if primary && dialog.is_none() { ButtonVariant::Game } else { ButtonVariant::Neutral },
                    pending: pending().then(|| "Checking…".to_owned()), on_press: begin }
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
