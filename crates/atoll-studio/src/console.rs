//! Authorized operation discovery, typed input and a separate review before apply.

mod run;
mod schema;

use atoll_client::Client;
use atoll_types::{ErrorCode, Impact, OperationDescriptor, Risk};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, CodeBlock, CodePane, ControlSize, EmptyKind,
    EmptyState, Glyph, KeyValue, Modal, ModalKind, PaneFrame, PaneSplit, RadioGroup, ReadState,
    Scope, SearchField, Select, Skeleton, Status, StatusPill, Tag, TagTone, Toolbar, ToolbarAction,
    ToolbarPriority, WriteState, format_number,
};
use dioxus::prelude::*;
use serde_json::Value;

use run::{Action, Run};
use schema::Control;

// Session changes have dedicated controls. Account creation is never exposed
// in Studio. The overview names these where its total exceeds the catalog.
pub(crate) fn unlisted(name: &str) -> Option<&'static str> {
    match name {
        "auth.login" => Some("sign-in"),
        "auth.logout" => Some("sign-out"),
        "account.create" => Some("account creation"),
        _ => None,
    }
}

pub(crate) fn available(op: &OperationDescriptor) -> bool {
    unlisted(&op.name).is_none()
}

// Player grants are omitted from unscoped discovery. These public operation
// names provide navigation hints only. Never infer a grant or an input schema.
fn requires_network(name: &str) -> bool {
    matches!(
        name,
        "player.lookup"
            | "player.resolve"
            | "player.history"
            | "player.sessions"
            | "player.link.start"
            | "player.link.confirm"
            | "player.unlink"
    )
}

#[component]
pub(crate) fn Console(
    catalog: Signal<Vec<OperationDescriptor>>,
    client: Signal<Client>,
    network: String,
    environment: String,
    scoped: bool,
    connected: bool,
    selected: String,
    on_select: EventHandler<String>,
    on_expired: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let ops = catalog.read();
    let choices = ops
        .iter()
        .filter(|op| available(op))
        .map(|op| Choice::new(&op.name, &op.name))
        .collect::<Vec<_>>();
    if choices.is_empty() && selected.is_empty() {
        return rsx! { EmptyState { kind: EmptyKind::MissingAccess, title: "No operations available",
        guidance: "Check your role and selected network with an administrator." } };
    }
    let selected = if selected.is_empty() {
        ops.iter()
            .find(|op| op.name == "system.info")
            .map_or_else(|| choices[0].id.clone(), |op| op.name.clone())
    } else {
        selected
    };
    let needs_network = !scoped && requires_network(&selected);
    let current = ops
        .iter()
        .find(|op| !needs_network && op.name == selected && available(op));
    rsx! {
        div { class: "studio-console",
            div { class: "studio-console-layout",
                if !choices.is_empty() {
                    Catalog { choices, scoped, current: current.map(|op| op.name.clone()), on_select }
                }
                // A keyed fragment drops the old draft, pending tasks and approval together.
                for op in current.into_iter() {
                    Operation { key: "{network}/{environment}/{selected}/{op.version}",
                        catalog, client, scope: Scope { network: network.clone(), environment: environment.clone(), target: selected.clone() },
                        connected, on_expired, on_applied }
                }
                if needs_network {
                    crate::networks::Required { operation: selected.clone() }
                } else if current.is_none() {
                    EmptyState { kind: EmptyKind::MissingAccess, title: "Operation not found",
                        guidance: "The operation {selected} isn’t available in this scope. Check the name or choose an operation you can run." }
                }
            }
        }
    }
}

// Filtering is local to the list. It never changes the active operation or its draft.
#[component]
fn Catalog(
    mut choices: Vec<Choice>,
    scoped: bool,
    current: Option<String>,
    on_select: EventHandler<String>,
) -> Element {
    let mut filter = use_signal(String::new);
    let query = filter.read().trim().to_lowercase();
    let matches: Vec<_> = choices
        .iter()
        .filter(|item| item.label.to_lowercase().contains(&query))
        .cloned()
        .collect();
    let count = format_number(matches.len());
    let hint = if scoped {
        "Showing permitted operations for this network."
    } else {
        "Showing installation-wide operations. Select a network for player operations."
    };
    if current.is_none() {
        choices.insert(0, Choice::new("", "Choose an operation"));
    }
    let value = current.unwrap_or_default();
    rsx! {
        div { class: "studio-catalog",
            PaneFrame { title: "Catalog", label: "Operation catalog",
                div { class: "ui-stack studio-console-body",
                    SearchField { id: "filter-operations", label: "Filter operations", hint,
                        value: filter(), on_edit: move |term| filter.set(term) }
                    if matches.is_empty() {
                        p { role: "status", "No matching operations." }
                    } else {
                        div { class: "studio-operation-list",
                            RadioGroup { id: "operation-list", label: "Console operations · {count}",
                                options: matches, size: ControlSize::Small, value: value.clone(), on_select }
                        }
                    }
                }
            }
            Select { id: "operation", label: "Operation", options: choices, hint, value, on_select }
        }
    }
}

fn risk_tag(risk: Risk) -> Element {
    let tone = match risk {
        Risk::Read => TagTone::Blue,
        Risk::Write => TagTone::Amber,
        Risk::Destructive => TagTone::Red,
        Risk::Production => TagTone::Pink,
    };
    rsx! { Tag { label: format!("{risk:?}"), tone } }
}

#[component]
fn Operation(
    catalog: Signal<Vec<OperationDescriptor>>,
    client: Signal<Client>,
    scope: Scope,
    connected: bool,
    on_expired: EventHandler<()>,
    on_applied: EventHandler<()>,
) -> Element {
    let ops = catalog.read();
    let op = ops
        .iter()
        .find(|op| op.name == scope.target && available(op));
    let mut run = use_signal(|| {
        let mut run = Run::new(op.map_or(&Value::Null, |op| &op.input_schema));
        if scope.network.parse::<atoll_types::NetworkId>().is_ok()
            && let Some(field) = run
                .form
                .fields
                .iter_mut()
                .find(|field| field.name == "network_id")
        {
            field.raw.clone_from(&scope.network);
        }
        run
    });
    let submit = use_callback(move |action: Action| {
        let current = catalog.peek();
        let Some(op) = current.iter().find(|op| op.name == scope.target) else {
            return;
        };
        let Some(request) = run.write().begin(action, op, &scope, connected) else {
            return;
        };
        let client = client();
        spawn(async move {
            let response = request.execute(client).await;
            let expired = matches!(&response, Err(e) if e.code == ErrorCode::Unauthorized);
            let refresh = (action == Action::Apply && response.is_ok())
                || matches!(&response, Err(e) if e.code == ErrorCode::Forbidden);
            if run.write().finish(request, response) {
                if expired {
                    on_expired.call(());
                }
                if refresh {
                    on_applied.call(());
                }
            }
        });
    });
    let state = run.read();
    #[cfg(target_arch = "wasm32")]
    {
        // A blur may show a correction, but must never trap keyboard focus.
        // Move only after a submission or its server validation has finished.
        let completed = state.pending.is_none().then_some(state.attempt);
        use_effect(use_reactive((&completed,), move |(attempt,)| {
            if attempt.is_some_and(|id| id > 0)
                && run
                    .peek()
                    .form
                    .fields
                    .iter()
                    .any(|field| field.error.is_some())
            {
                let _ = atoll_ui::focus_first_invalid("operation-inputs");
            }
        }));
    }
    let mut schema_open = use_signal(|| false);
    let Some(op) = op else {
        return rsx! {};
    };
    let busy = state.pending.is_some();
    let read = op.risk == Risk::Read;
    let primary = if read { Action::Read } else { Action::Plan };
    let pending = state.pending == Some(primary);
    let description = &op.description;
    let schema = ToolbarAction::new("Input schema", ToolbarPriority::Primary, move || {
        schema_open.toggle();
    })
    .controls("operation-schema")
    .pressed(schema_open());
    let inputs = rsx! {
        PaneFrame { title: "Inputs", label: "Inputs for {op.name}", actions: risk_tag(op.risk),
            commands: vec![schema],
            div { class: "ui-stack studio-console-body",
                div { class: "ui-row",
                    code { "{op.name}" }
                    span { class: "ui-caption", "Version {op.version}" }
                }
                h4 { "{op.summary}" }
                if !description.is_empty() && description != &op.summary { p { "{description}" } }
                div { class: "ui-row",
                    span { class: "ui-caption", "Requires" }
                    code { "{op.capability}" }
                }
                div { id: "operation-schema", hidden: !schema_open(),
                    if schema_open() {
                        CodeBlock { filename: "Input schema", language: "JSON", code: format!("{:#}", op.input_schema) }
                    }
                }
                form { id: "operation-inputs", class: "ui-stack", method: "post", novalidate: true,
                    aria_label: "Inputs for {op.name}",
                    onsubmit: move |event| { event.prevent_default(); submit.call(primary); },
                    if state.form.fields.is_empty() { p { "No input required." } }
                    if let Some(variant) = state.form.variant {
                        Select { id: "op-variant", label: "Identify by", disabled: busy,
                            value: variant.to_string(),
                            options: state.form.fields.iter().enumerate().map(|(i,f)| Choice::new(i.to_string(), &f.name)).collect(),
                            on_select: move |value: String| {
                                let mut state = run.write();
                                if let Ok(index) = value.parse::<usize>() && index < state.form.fields.len() && state.pending.is_none() {
                                    state.reset();
                                    state.form.variant = Some(index);
                                }
                            } }
                    }
                    for (i, field) in state.form.fields.iter().enumerate().filter(|(i, _)| state.form.variant.is_none_or(|v| v == *i)) {
                        Control { key: "{field.name}", field: field.clone(), disabled: busy,
                            service_secret: op.name == "secret.set" && field.name == "value",
                            on_edit: move |value| run.write().edit(i, value),
                            on_validate: move |_| run.write().form.fields[i].validate() }
                    }
                    if !connected {
                        Alert { title: "Disconnected", tone: AlertTone::Warning,
                            body: "Reconnect before running an operation." }
                    }
                    if state.review.is_none() {
                        if let Some(error) = &state.error {
                            Alert { title: "Operation failed", body: error.clone(), tone: AlertTone::Danger }
                        }
                    }
                    div { class: "ui-row",
                        if !read && op.supports_plan {
                            Button { label: "Dry run", disabled: !connected || busy && state.pending != Some(Action::DryRun),
                                pending: (state.pending == Some(Action::DryRun)).then(|| "Checking".to_owned()),
                                on_press: move |_| submit.call(Action::DryRun) }
                        }
                        if read || op.supports_plan {
                            Button { label: if read { "Run query" } else { "Plan change" },
                                icon: if read { Glyph::Play } else { Glyph::ArrowRight },
                                variant: if read { ButtonVariant::Game } else { ButtonVariant::Primary },
                                disabled: !connected || busy && !pending, pending: pending.then(|| if read { "Running".to_owned() } else { "Planning".to_owned() }),
                                submit: true, on_press: |_| {} }
                        } else { p { "Planning is unavailable for this operation." } }
                    }
                    if !busy && state.error.is_none() {
                        if let Some(response) = state.response() {
                            p { class: "studio-fullscreen-result", role: "status",
                                if response.output.get("token").is_some() || response.output.get("confirmation").is_some() {
                                    "Exit full screen to save the one-time credential before leaving."
                                } else {
                                    "Exit full screen to view the result."
                                }
                            }
                        } else if state.preview.is_some() {
                            p { class: "studio-fullscreen-result", role: "status",
                                "Dry run complete. Exit full screen to review the preview."
                            }
                        } else if matches!(state.result, Some(ReadState::Empty)) {
                            p { class: "studio-fullscreen-result", role: "status", "No matching records." }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        PaneSplit { id: "operation-work", label: "Operation inputs", primary: inputs,
            secondary: rsx! { ResultPane { run, read, connected, submit } }
        }
        if state.review.is_some() { Confirmation { run, submit, connected, risk: op.risk, summary: op.summary.clone() } }
    }
}

#[component]
fn ResultPane(run: Signal<Run>, read: bool, connected: bool, submit: Callback<Action>) -> Element {
    let state = run.read();
    let busy = state.pending.is_some();
    if let Some(response) = state.response() {
        let stale = match &state.result {
            Some(ReadState::Stale { last_updated, .. }) => Some(last_updated),
            _ if read && !connected => Some(&state.updated),
            _ => None,
        };
        let next = response.next_cursor.as_ref().map(|_| {
            ToolbarAction::new("Next page", ToolbarPriority::Primary, move || {
                submit.call(Action::Next)
            })
            .icon(Glyph::ArrowRight)
            .disabled(!connected || busy && state.pending != Some(Action::Next))
            .pending((state.pending == Some(Action::Next)).then(|| "Loading".to_owned()))
        });
        return rsx! {
            div { class: "ui-stack",
                div { class: "ui-row", role: "status",
                    if let Some(time) = stale {
                        StatusPill { status: Status::Stale }
                        span { "Last updated {time}" }
                    } else {
                        StatusPill { status: Status::Saved, label: if read { "Query complete" } else { "Change applied" } }
                    }
                }
                for response in [response] {
                    Output { key: "{response.trace_id}", run }
                }
                div { class: "ui-row",
                    span { class: "ui-caption", "Trace" }
                    code { "{response.trace_id}" }
                }
                if let Some(next) = next {
                    Toolbar { label: "Result pages", actions: vec![next] }
                }
            }
        };
    }
    rsx! {
        PaneFrame { title: if state.preview.is_some() { "Dry run" } else { "Result" },
            div { class: "ui-stack studio-console-body",
                if let Some(impact) = &state.preview {
                    p { role: "status", "Preview complete. No changes applied." }
                    {effects(impact)}
                } else if matches!(state.result, Some(ReadState::Loading)) {
                    div { aria_busy: "true", Skeleton {} span { "Running query" } }
                } else if matches!(state.result, Some(ReadState::Failed { .. })) {
                    p { "Check the error beside the inputs and try again." }
                } else if matches!(state.result, Some(ReadState::Empty)) {
                    p { role: "status", "No matching records." }
                } else if busy { p { role: "status", "Waiting for the server" } }
                else {
                    EmptyState { kind: EmptyKind::FirstUse, illustration: true,
                        title: if read { "No query yet" } else { "Preview a change" },
                        guidance: if read { "Run the query to see its result." }
                            else { "Dry run checks the effect. Plan change opens a review before anything is applied." } }
                }
            }
        }
    }
}

fn effects(impact: &Impact) -> Element {
    let resources = if impact.resources.is_empty() {
        "No specific resources listed".into()
    } else {
        impact.resources.join(", ")
    };
    rsx! {
        p { strong { "Affected scope" } " · {resources}" }
        strong { "Expected effect" }
        CodeBlock { filename: "Expected changes", language: "JSON", code: format!("{:#}", impact.changes) }
        if let Some(players) = impact.affected_players { p { "Affected players · " {format_number(players)} } }
        if let Some(cost) = &impact.cost { p { "Estimated cost · {cost}" } }
        if let Some(migration) = &impact.migration { p { "Migration · {migration}" } }
        for warning in &impact.warnings { Alert { title: "Review before applying", tone: AlertTone::Warning, body: warning.clone() } }
        for approval in &impact.approvals { p { "Approval required · {approval}" } }
        for recovery in &impact.recovery { p { "Recovery · {recovery}" } }
    }
}

#[component]
fn Confirmation(
    mut run: Signal<Run>,
    submit: Callback<Action>,
    connected: bool,
    risk: Risk,
    summary: String,
) -> Element {
    let state = run.read();
    let Some(review) = &state.review else {
        return rsx! {};
    };
    let plan = &review.plan;
    let scope = &review.scope;
    let pending = state.pending.is_some();
    let conflict =
        matches!(state.state, WriteState::Conflicted { .. }) || state.pending == Some(Action::Plan);
    let variant = if matches!(risk, Risk::Destructive | Risk::Production) {
        ButtonVariant::Destructive
    } else {
        ButtonVariant::Primary
    };
    let actions = rsx! {
        if conflict {
            Button { label: "Compare new plan", disabled: !connected,
                pending: pending.then(|| "Planning".to_owned()), on_press: move |_| submit.call(Action::Plan) }
        } else {
            Button { label: "Apply {scope.target}", disabled: !connected, variant,
                pending: pending.then(|| "Applying".to_owned()), on_press: move |_| submit.call(Action::Apply) }
        }
    };
    rsx! {
        Modal { id: "op-review", title: "Review {scope.target}", kind: ModalKind::Confirmation,
            pending, actions, on_dismiss: move |_| run.write().reset(),
            div { class: "ui-stack",
                div { class: "ui-row",
                    {risk_tag(risk)}
                    if connected { StatusPill { status: Status::Healthy, label: "Connected" } }
                }
                KeyValue { items: vec![
                    ("Network".into(), scope.network.clone()),
                    ("Environment".into(), scope.environment.clone()),
                ] }
                if !connected {
                    Alert { title: "Review paused", tone: AlertTone::Danger,
                        body: "Disconnected. Reconnect before confirming." }
                }
                p { "{summary}" }
                if let Some(old) = &state.previous {
                    h3 { "Previous plan" } {effects(old)} h3 { "New plan" }
                }
                {effects(&plan.impact)}
                KeyValue { items: vec![
                    ("Expires".into(), plan.expires_at.to_string()),
                    ("Plan".into(), plan.plan_id.to_string()),
                    ("Digest".into(), plan.digest.clone()),
                ] }
                if let Some(error) = &state.error {
                    Alert { title: "Operation failed", body: error.clone(), tone: AlertTone::Danger }
                }
                if conflict { p { "This plan cannot be applied. Compare a new plan or cancel to edit your inputs." } }
            }
        }
    }
}

// Never put one-time credentials into a reusable code pane, browser storage or a URL.
#[component]
fn Output(run: Signal<Run>) -> Element {
    let mut shown = use_signal(|| false);
    let state = run.read();
    let Some(response) = state.response() else {
        return rsx! {};
    };
    let mut output = response.output.clone();
    let secret = output.as_object_mut().and_then(|object| {
        object
            .remove("token")
            .or_else(|| object.remove("confirmation"))
    });
    rsx! {
        CodePane { id: "operation-output", name: "Operation result", language: "JSON",
            value: format!("{output:#}"), on_intent: |_| {} }
        if let Some(Value::String(value)) = secret {
            Alert { title: "One-time credential", tone: AlertTone::Warning,
                body: "Save this one-time credential securely before leaving. It cannot be retrieved again." }
            div { class: "ui-row",
                Button { label: if shown() { "Hide credential" } else { "Reveal credential" },
                    icon: Glyph::Lock, expanded: shown(), controls: "operation-credential",
                    on_press: move |_| shown.toggle() }
            }
            div { id: "operation-credential", hidden: !shown(), if shown() { code { "{value}" } } }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
