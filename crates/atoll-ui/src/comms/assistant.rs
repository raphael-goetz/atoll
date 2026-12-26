//! The assistant panel: chat, plan review, apply and draft preview.
//!
//! The owner runs each turn through the registry and passes the results in.
//! Nothing here applies a change on its own: [`AssistantPanel`] only emits
//! `on_apply` after the user presses the button under a visible plan.

use dioxus::prelude::*;

use crate::{
    AlertTone, Badge, Banner, Button, ButtonVariant, Card, Choice, CodeBlock, Composer, KeyValue,
    Meter, SegmentedControl, Select, TextField, shell::ASSISTANT_NAME,
};

/// What the assistant may do in the next turn.
pub const ASSISTANT_MODES: [(&str, &str); 4] = [
    ("ask", "Ask"),
    ("draft", "Draft"),
    ("operate", "Operate"),
    ("verify", "Verify"),
];

/// Content families the assistant can draft to completion on a host today.
///
/// A kind in this list must be able to end in a staged, valid draft with what
/// a staff member can do in the product. A menu may first need its schema or
/// a released item, and a mob a released rigged model; the host then says so
/// before the model is called.
pub const ASSISTANT_KINDS: &[(&str, &str)] = &[("item", "Item"), ("menu", "Menu"), ("mob", "Mob")];

/// The request that runs now, with the scope it was sent with. Later changes
/// to the form do not change it.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantRun {
    /// What was asked for and where, such as `Draft · Mob · dev`.
    pub scope: String,
    /// The current step in plain words.
    pub step: String,
    /// Cancelled, and waiting for the host to end it.
    pub cancelling: bool,
}

/// A validated content proposal, shown before it is staged.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantDraft {
    /// `item`, `mob` or `menu`.
    pub kind: String,
    /// Namespaced content key.
    pub key: String,
    /// Draft title.
    pub name: String,
    /// Pretty-printed payload.
    pub payload: String,
    /// Choices the model made where the brief was silent.
    pub assumptions: Vec<String>,
    /// Open points for the author.
    pub questions: Vec<String>,
}

/// The assistant's side of one exchange.
#[derive(Clone, Debug, PartialEq)]
pub enum AssistantReply {
    /// The turn is running.
    Pending,
    /// A text answer. Untrusted model output, rendered as plain text.
    Answer(String),
    /// A content proposal.
    Draft(AssistantDraft),
    /// A proposed operation, planned for review.
    Operation {
        /// Dotted operation name.
        operation: String,
        /// The model's one-line reason.
        summary: String,
    },
    /// What the test build and the checks of a review request say about a
    /// draft. No model wrote this.
    Findings {
        /// Name of the checked draft.
        draft: String,
        /// One sentence for each problem, with its entry and field.
        findings: Vec<String>,
        /// One sentence for each warning of the pack build. No problem.
        notes: Vec<String>,
    },
    /// The turn ended without a result.
    Failed {
        /// Safe explanation.
        message: String,
        /// Rejected field and reason, when the model answer was invalid.
        reason: Option<String>,
    },
}

/// One prompt and its reply.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantExchange {
    /// The user's prompt.
    pub prompt: String,
    /// Mode of the turn.
    pub mode: String,
    /// Result.
    pub reply: AssistantReply,
}

/// A plan the assistant prepared. Applying it is the user's decision.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantPlan {
    /// Operation that will run on apply.
    pub operation: String,
    /// Step label, such as `Open draft` or `Stage entry`.
    pub step: String,
    /// Field and value pairs from the plan impact.
    pub effects: Vec<(String, String)>,
    /// Plan warnings.
    pub warnings: Vec<String>,
    /// Grants a human reviewer must confirm first, if any.
    pub approvals: Vec<String>,
    /// Plan expiry, formatted by the owner.
    pub expires: String,
}

/// Provider and budget readout.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantUsage {
    /// `remote` or `local`.
    pub provider: String,
    /// Model name.
    pub model: String,
    /// Tokens used so far.
    pub tokens_used: u64,
    /// Token budget of the network.
    pub token_budget: u64,
    /// Remaining cost, formatted by the owner.
    pub remaining_cost: String,
    /// Charges that may have been billed without a usage report.
    pub uncertain: bool,
}

fn labelled(list: &[(&str, &str)]) -> Vec<Choice> {
    list.iter()
        .map(|(id, label)| Choice::new(*id, *label))
        .collect()
}

/// Chat with Tern, review its plans and preview its drafts.
///
/// Context (mode, kind and environment) stays visible above the composer.
/// The Apply button appears only under a plan and is disabled while one
/// is applying, while a turn is pending or when a human approval is still
/// required. Nothing can be sent while a plan is applying.
#[component]
pub fn AssistantPanel(
    id: String,
    /// `None` until a provider is configured for this network.
    usage: Option<AssistantUsage>,
    mode: String,
    on_mode: EventHandler<String>,
    kind: String,
    on_kind: EventHandler<String>,
    environment: String,
    on_environment: EventHandler<String>,
    prompt: String,
    on_edit: EventHandler<String>,
    on_send: EventHandler<String>,
    #[props(default)] exchanges: Vec<AssistantExchange>,
    plan: Option<AssistantPlan>,
    on_apply: EventHandler<()>,
    on_discard: EventHandler<()>,
    #[props(default)] applying: bool,
    #[props(default)] pending: bool,
    error: Option<String>,
    /// The signed-in role lacks `assistant.use`: say so instead of the controls.
    #[props(default)]
    denied: bool,
    /// Further choices for the next turn, shown below the mode, such as the
    /// model of a mob.
    #[props(default)]
    choices: Option<Element>,
    /// Offer Draft mode. Off for a role that may not create content drafts.
    #[props(default = true)]
    can_draft: bool,
    /// Offer Verify mode. The owner shows the draft to check, and the button
    /// that starts it, in `choices`. That mode has no prompt.
    #[props(default)]
    can_verify: bool,
    /// The request that runs now. Shows its step and a Cancel button.
    #[props(default)]
    run: Option<AssistantRun>,
    #[props(default)] on_cancel: EventHandler<()>,
    /// The exact input of the plan under review, pretty-printed. Shown
    /// behind a "Show raw input" disclosure under the plan's fields.
    #[props(default)]
    plan_input: Option<String>,
    /// What a person can do while no provider is configured, such as a link
    /// to the provider form. Without it the panel says to ask an admin.
    #[props(default)]
    setup: Option<Element>,
) -> Element {
    if denied {
        return rsx! {
            div { id: "{id}", class: "ui-assistant-panel ui-stack",
                Banner { tone: AlertTone::Info, title: "{ASSISTANT_NAME} is not part of your role",
                    body: "Your role does not include the assistant. Ask an administrator of this network to give you a role that does, such as builder, developer or admin." }
            }
        };
    }
    let drafting = mode == "draft" && can_draft;
    let modes: Vec<Choice> = labelled(&ASSISTANT_MODES)
        .into_iter()
        .zip(ASSISTANT_MODES)
        .filter(|(_, (id, _))| match *id {
            "draft" => can_draft,
            "verify" => can_verify,
            _ => true,
        })
        .map(|(choice, _)| choice)
        .collect();
    let disabled_reason = usage
        .is_none()
        .then(|| format!("{ASSISTANT_NAME} is off for this network."))
        .or_else(|| applying.then(|| "Wait until the plan is applied.".to_owned()));
    let blocked = plan.as_ref().is_some_and(|p| !p.approvals.is_empty());
    let approvals = plan
        .as_ref()
        .map(|p| p.approvals.join(", "))
        .unwrap_or_default();
    rsx! {
        div { id: "{id}", class: "ui-assistant-panel ui-stack",
            if let Some(usage) = &usage {
                div { class: "ui-assistant-usage", role: "group", aria_label: "Provider and budget",
                    div { class: "ui-row",
                        Badge { label: "{usage.provider}" }
                        span { class: "ui-caption", "{usage.model}" }
                    }
                    Meter { label: "Tokens", value: Some(usage.tokens_used as f64), max: usage.token_budget.max(1) as f64,
                        unit: Some("tokens".to_string()) }
                    span { class: "ui-caption", "Remaining cost {usage.remaining_cost}" }
                    if usage.uncertain {
                        span { class: "ui-caption", role: "note", "Some requests may have been charged without a usage report." }
                    }
                }
            }
            SegmentedControl { id: "{id}-mode", label: "Mode", options: modes,
                selected: mode.clone(), on_select: move |m| on_mode.call(m) }
            if drafting {
                div { class: "ui-assistant-context ui-row",
                    Select { id: "{id}-kind", label: "Kind", value: kind.clone(), options: labelled(ASSISTANT_KINDS),
                        on_select: move |k| on_kind.call(k) }
                    TextField { id: "{id}-environment", label: "Environment", value: environment.clone(),
                        on_edit: move |e| on_environment.call(e), required: true }
                }
            }
            {choices}
            if usage.is_none() {
                div { class: "ui-assistant-setup", role: "note",
                    if let Some(setup) = setup {
                        {setup}
                    } else {
                        p { class: "ui-caption", "{ASSISTANT_NAME} is off for this network. Ask an admin of this network to turn it on." }
                    }
                }
            }
            ol { class: "ui-assistant-log", aria_label: "Conversation", aria_live: "polite",
                for (index, exchange) in exchanges.iter().enumerate() {
                    li { key: "{index}", class: "ui-assistant-exchange",
                        p { class: "ui-assistant-prompt", span { class: "ui-caption", "You · {exchange.mode}" } "{exchange.prompt}" }
                        Reply { reply: exchange.reply.clone() }
                    }
                }
            }
            if let Some(run) = run {
                div { class: "ui-assistant-run ui-row", role: "group", aria_label: "Running request",
                    div {
                        p { class: "ui-caption", "{run.scope}" }
                        p { id: "{id}-step", role: "status", "{run.step}" }
                    }
                    Button { id: "{id}-cancel", label: "Cancel", variant: ButtonVariant::Ghost,
                        on_press: move |_| on_cancel.call(()),
                        pending: run.cancelling.then(|| "Cancelling".to_string()) }
                }
            }
            if let Some(plan) = plan {
                Card { title: "Review plan · {plan.step}",
                    tag: rsx! { Badge { label: "{plan.operation}" } },
                    footer: rsx! {
                        div { class: "ui-row",
                            Button { id: "{id}-apply", label: "Apply", variant: ButtonVariant::Primary, on_press: move |_| on_apply.call(()),
                                disabled: blocked || pending, pending: applying.then(|| "Applying".to_string()),
                                described_by: format!("{id}-plan-note") }
                            Button { id: "{id}-discard", label: "Discard", variant: ButtonVariant::Ghost, on_press: move |_| on_discard.call(()),
                                disabled: applying }
                        }
                    },
                    if plan.effects.is_empty() {
                        p { class: "ui-caption", "No fields to show." }
                    } else {
                        KeyValue { items: plan.effects.clone(), compact_terms: true }
                    }
                    if let Some(raw) = plan_input {
                        details { class: "ui-disclosure ui-assistant-raw",
                            summary { "Show raw input" }
                            CodeBlock { code: raw, language: "json" }
                        }
                    }
                    for warning in plan.warnings.iter() {
                        p { class: "ui-caption", role: "note", "{warning}" }
                    }
                    p { id: "{id}-plan-note", class: "ui-caption",
                        if blocked {
                            "A reviewer with {approvals} must approve this plan before it can be applied."
                        } else if pending {
                            "You can apply after {ASSISTANT_NAME} has answered. A new plan replaces this one."
                        } else {
                            "Nothing changes until you apply. Expires {plan.expires}."
                            if matches!(plan.operation.as_str(), "kraken.draft.create" | "kraken.draft.add") {
                                " Content stays in a draft for review."
                            }
                        }
                    }
                }
            }
            if let Some(error) = error {
                Banner { tone: AlertTone::Danger, title: "{ASSISTANT_NAME} could not finish", body: error }
            }
            if mode != "verify" {
                Composer { id: "{id}-prompt", value: prompt, on_edit, on_send, limit: 4000, pending,
                    disabled_reason }
            }
        }
    }
}

#[component]
fn Reply(reply: AssistantReply) -> Element {
    match reply {
        AssistantReply::Pending => {
            rsx! { p { class: "ui-caption", role: "status", "{ASSISTANT_NAME} is working" } }
        }
        AssistantReply::Answer(text) => rsx! { p { class: "ui-assistant-answer", "{text}" } },
        AssistantReply::Operation { operation, summary } => rsx! {
            p { class: "ui-assistant-answer", "Proposed {operation}. {summary}" }
        },
        AssistantReply::Findings {
            draft,
            findings,
            notes,
        } => rsx! {
            div { class: "ui-assistant-answer",
                match findings.len() {
                    0 => rsx! { p { "The checks found no problem in {draft}. A reviewer still decides about its release." } },
                    1 => rsx! { p { "The checks found 1 problem in {draft}." } },
                    count => rsx! { p { "The checks found {count} problems in {draft}." } },
                }
                if !findings.is_empty() {
                    ul { for finding in findings.iter() { li { "{finding}" } } }
                }
                match notes.len() {
                    0 => rsx! {},
                    1 => rsx! { p { "The pack build has 1 note. It does not stop a release." } },
                    count => rsx! { p { "The pack build has {count} notes. They do not stop a release." } },
                }
                if !notes.is_empty() {
                    ul { for note in notes.iter() { li { "{note}" } } }
                }
            }
        },
        AssistantReply::Failed { message, reason } => rsx! {
            div { class: "ui-assistant-answer", role: "alert",
                p { "{message}" }
                if let Some(reason) = reason { p { class: "ui-caption", "{reason}" } }
            }
        },
        AssistantReply::Draft(draft) => rsx! {
            Card { title: "{draft.name}", compact: true, tag: rsx! { Badge { label: "{draft.kind}" } },
                p { class: "ui-caption", "{draft.key}" }
                if !draft.assumptions.is_empty() {
                    h3 { class: "ui-caption", "Assumptions" }
                    ul { for a in draft.assumptions.iter() { li { "{a}" } } }
                }
                if !draft.questions.is_empty() {
                    h3 { class: "ui-caption", "Open questions" }
                    ul { for q in draft.questions.iter() { li { "{q}" } } }
                }
                CodeBlock { code: draft.payload.clone(), language: "json" }
            }
        },
    }
}

pub(super) const CSS: &str = r#"
.ui-assistant-panel { gap:var(--space-3) }
.ui-assistant-usage { display:grid; gap:var(--space-1); padding:var(--space-3); background:var(--card); border:var(--stroke-hairline) solid var(--card-edge) }
.ui-assistant-context { gap:var(--space-3); align-items:end; flex-wrap:wrap }
.ui-assistant-log { display:grid; gap:var(--space-3); margin:0; padding:0; list-style:none }
.ui-assistant-exchange { display:grid; gap:var(--space-2) }
.ui-assistant-prompt { display:grid; gap:var(--space-1); margin:0; padding:var(--space-2) var(--space-3); background:var(--surface); border-inline-start:var(--stroke-strong) solid var(--accent) }
.ui-assistant-run { justify-content:space-between; padding:var(--space-2) var(--space-3); background:var(--card); border:var(--stroke-hairline) solid var(--card-edge) }
.ui-assistant-run p { margin:0 }
.ui-assistant-setup { display:grid; gap:var(--space-2) }
.ui-assistant-raw { display:grid; gap:var(--space-2) }
.ui-assistant-answer { margin:0; white-space:pre-wrap; overflow-wrap:anywhere }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn panel(plan: Option<AssistantPlan>, usage: Option<AssistantUsage>, mode: &str) -> String {
        let mode = mode.to_owned();
        let mut dom = VirtualDom::new_with_props(
            move |(plan, usage, mode): (Option<AssistantPlan>, Option<AssistantUsage>, String)| {
                rsx! {
                    AssistantPanel { id: "tern", usage, mode, on_mode: |_| {}, kind: "mob", on_kind: |_| {},
                        environment: "dev", on_environment: |_| {}, prompt: "", on_edit: |_| {}, on_send: |_| {},
                        exchanges: vec![
                            AssistantExchange { prompt: "An ash wolf".into(), mode: "draft".into(),
                                reply: AssistantReply::Draft(AssistantDraft {
                                    kind: "mob".into(), key: "demo:ash_wolf".into(), name: "Ash wolf".into(),
                                    payload: "{\n  \"stats\": {}\n}".into(),
                                    assumptions: vec!["Hostile at night".into()],
                                    questions: vec!["Which biome?".into()],
                                }) },
                            AssistantExchange { prompt: "A <b>blade</b>".into(), mode: "draft".into(),
                                reply: AssistantReply::Failed { message: "The model answer was rejected".into(),
                                    reason: Some("/payload/material: invalid type".into()) } },
                        ],
                        plan, on_apply: |_| {}, on_discard: |_| {} }
                }
            },
            (plan, usage, mode),
        );
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    fn usage() -> AssistantUsage {
        AssistantUsage {
            provider: "local".into(),
            model: "fake-local".into(),
            tokens_used: 120,
            token_budget: 1000,
            remaining_cost: "0".into(),
            uncertain: false,
        }
    }

    fn plan(approvals: Vec<String>) -> AssistantPlan {
        AssistantPlan {
            operation: "kraken.draft.create".into(),
            step: "Open draft".into(),
            effects: vec![("environment".into(), "dev".into())],
            warnings: vec![],
            approvals,
            expires: "in 5 minutes".into(),
        }
    }

    #[test]
    fn shows_context_draft_preview_and_plan_with_apply() {
        let html = panel(Some(plan(vec![])), Some(usage()), "draft");
        for text in [
            "Mode",
            "Kind",
            "Environment",
            "fake-local",
            "Tokens",
            "Ash wolf",
            "demo:ash_wolf",
            "Hostile at night",
            "Which biome?",
            "Review plan · Open draft",
            "kraken.draft.create",
            "Apply",
            "Nothing changes until you apply",
            "/payload/material",
        ] {
            assert!(html.contains(text), "{text} missing in {html}");
        }
        // Prompts and model output are text, never markup.
        assert!(!html.contains("<b>blade</b>"));
    }

    #[test]
    fn only_draft_changes_promise_to_stay_in_a_draft() {
        for operation in [
            "kraken.draft.create",
            "kraken.draft.add",
            "game.deploy",
            "role.assign",
        ] {
            let mut proposal = plan(vec![]);
            proposal.operation = operation.into();
            let html = panel(Some(proposal), Some(usage()), "operate");
            assert_eq!(
                html.contains("Content stays in a draft"),
                operation.starts_with("kraken.draft.")
            );
        }
    }

    #[test]
    fn only_kinds_that_can_finish_are_offered() {
        assert_eq!(
            ASSISTANT_KINDS,
            [("item", "Item"), ("menu", "Menu"), ("mob", "Mob")]
        );
    }

    #[test]
    fn a_plan_that_needs_a_reviewer_cannot_be_applied_here() {
        let html = panel(
            Some(plan(vec!["plans.approve".into()])),
            Some(usage()),
            "operate",
        );
        assert!(html.contains("must approve this plan"));
        assert!(html.contains("disabled"));
        assert!(!html.contains("Environment"));
    }

    #[test]
    fn a_role_without_the_assistant_gets_a_plain_explanation() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                AssistantPanel { id: "tern", usage: None, mode: "ask", on_mode: |_| {}, kind: "item",
                    on_kind: |_| {}, environment: "dev", on_environment: |_| {}, prompt: "",
                    on_edit: |_| {}, on_send: |_| {}, plan: None, on_apply: |_| {},
                    on_discard: |_| {}, denied: true }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Your role does not include the assistant"));
        assert!(!html.contains("forbidden"));
        assert!(!html.contains("is off for this network"));
        assert!(!html.contains("textarea"));
    }

    #[test]
    fn a_role_that_cannot_create_drafts_is_not_offered_draft_mode() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                AssistantPanel { id: "tern", usage: Some(usage()), mode: "ask", on_mode: |_| {}, kind: "item",
                    on_kind: |_| {}, environment: "dev", on_environment: |_| {}, prompt: "",
                    on_edit: |_| {}, on_send: |_| {}, plan: None, on_apply: |_| {},
                    on_discard: |_| {}, can_draft: false }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(!html.contains("tern-mode-option-draft"));
        assert!(html.contains("tern-mode-option-ask") && html.contains("tern-mode-option-operate"));
        assert!(panel(None, Some(usage()), "draft").contains("tern-mode-option-draft"));
    }

    #[test]
    fn a_running_request_shows_its_scope_its_step_and_cancel() {
        let page = |cancelling: bool| {
            let mut dom = VirtualDom::new_with_props(
                |cancelling: bool| {
                    let run = AssistantRun {
                        scope: "Draft · Mob · dev".into(),
                        step: "Asking the provider".into(),
                        cancelling,
                    };
                    rsx! {
                        AssistantPanel { id: "tern", usage: Some(usage()), mode: "ask", on_mode: |_| {},
                            kind: "item", on_kind: |_| {}, environment: "production",
                            on_environment: |_| {}, prompt: "", on_edit: |_| {}, on_send: |_| {},
                            plan: None, on_apply: |_| {}, on_discard: |_| {}, pending: true, run }
                    }
                },
                cancelling,
            );
            dom.rebuild_in_place();
            dioxus::ssr::render(&dom)
        };
        let html = page(false);
        for text in [
            "Draft · Mob · dev",
            "Asking the provider",
            "tern-cancel",
            ">Cancel<",
        ] {
            assert!(html.contains(text), "{text} missing in {html}");
        }
        assert!(page(true).contains("Cancelling"));
        assert!(!panel(None, Some(usage()), "ask").contains("tern-cancel"));
    }

    #[test]
    fn verify_has_no_prompt_and_lists_each_finding() {
        let page = |findings: Vec<String>, notes: Vec<String>, mode: &str| {
            let mut dom = VirtualDom::new_with_props(
                |(findings, notes, mode): (Vec<String>, Vec<String>, String)| {
                    let reply = AssistantReply::Findings {
                        draft: "Wolves".into(),
                        findings,
                        notes,
                    };
                    rsx! {
                        AssistantPanel { id: "tern", usage: Some(usage()), mode, on_mode: |_| {}, kind: "item",
                            on_kind: |_| {}, environment: "dev", on_environment: |_| {}, prompt: "",
                            on_edit: |_| {}, on_send: |_| {}, plan: None, on_apply: |_| {},
                            on_discard: |_| {}, can_verify: true,
                            exchanges: vec![AssistantExchange { prompt: "Check Wolves".into(),
                                mode: "verify".into(), reply }] }
                    }
                },
                (findings, notes, mode.to_owned()),
            );
            dom.rebuild_in_place();
            dioxus::ssr::render(&dom)
        };
        let html = page(
            vec!["demo:wolf, field /model: Unknown.".into()],
            vec![],
            "verify",
        );
        assert!(html.contains("found 1 problem in Wolves"));
        assert!(html.contains("demo:wolf, field /model: Unknown."));
        assert!(html.contains("tern-mode-option-verify") && !html.contains("textarea"));
        assert!(!html.contains("The pack build has"));
        // A warning is no problem and has a count of its own.
        let html = page(vec![], vec!["demo:rig: Scaled.".into()], "verify");
        assert!(html.contains("found no problem in Wolves"));
        assert!(html.contains("The pack build has 1 note. It does not stop a release."));
        assert!(html.contains("demo:rig: Scaled."));
        let html = page(vec![], vec![], "ask");
        assert!(html.contains("found no problem in Wolves") && html.contains("textarea"));
        // Only a page that can run the checks offers them.
        assert!(!panel(None, Some(usage()), "ask").contains("tern-mode-option-verify"));
    }

    #[test]
    fn without_a_provider_the_composer_explains_why_it_is_off() {
        let html = panel(None, None, "ask");
        assert!(html.contains(&format!("{ASSISTANT_NAME} is off for this network")));
        assert!(html.contains("Ask an admin"));
        // A person cannot act on an operation name.
        assert!(!html.contains("assistant.configure"));
        assert!(!html.contains("Review plan"));
    }

    #[test]
    fn the_raw_input_sits_behind_a_disclosure() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                AssistantPanel { id: "tern", usage: None, mode: "operate", on_mode: |_| {}, kind: "item",
                    on_kind: |_| {}, environment: "dev", on_environment: |_| {}, prompt: "",
                    on_edit: |_| {}, on_send: |_| {}, plan: Some(plan(vec![])), on_apply: |_| {},
                    on_discard: |_| {}, plan_input: Some("{\"agent\": null}".to_string()),
                    setup: rsx! { a { href: "/settings", "Set up a provider" } } }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        let (fields, raw) = html.split_once("Show raw input").unwrap();
        assert!(fields.contains("<details"));
        assert!(raw.contains("agent"));
        assert!(html.contains("Set up a provider"));
        assert!(!html.contains("Ask an admin"));
    }
}
