//! Authorized operation discovery, typed input and a separate review before apply.

mod run;
mod schema;

use atoll_client::Client;
use atoll_types::{ErrorCode, Impact, OperationDescriptor, Risk};
use atoll_ui::{
    Badge, Button, ButtonVariant, Card, Choice, EmptyKind, EmptyState, Modal, ModalKind, ReadState,
    Scope, Select, Skeleton, Status, StatusPill, WriteState,
};
use dioxus::prelude::*;
use serde_json::Value;

use run::{Action, Run};
use schema::Control;

// Session changes have dedicated controls. Account creation is never exposed in Studio.
pub(crate) fn available(op: &OperationDescriptor) -> bool {
    !matches!(
        op.name.as_str(),
        "auth.login" | "auth.logout" | "account.create"
    )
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
    let mut choices = choices;
    if current.is_none() {
        choices.insert(0, Choice::new("", "Choose an operation"));
    }
    let hint = if scoped {
        "Showing permitted operations for this network."
    } else {
        "Showing installation-wide operations. Select a network for player operations."
    };
    rsx! {
        div { class: "ui-stack",
            if choices.len() > 1 || current.is_some() {
                Select { id: "operation", label: "Operation", options: choices, hint,
                    value: if current.is_some() { selected.clone() } else { String::new() }, on_select }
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
    let Some(op) = op else {
        return rsx! {};
    };
    let busy = state.pending.is_some();
    let read = op.risk == Risk::Read;
    let primary = if read { Action::Read } else { Action::Plan };
    let pending = state.pending == Some(primary);
    let risk = format!("{:?}", op.risk);
    let description = &op.description;
    rsx! {
        div { class: "studio-console",
            Card { title: op.summary.clone(), action: rsx! { Badge { label: risk } },
                form { id: "operation-inputs", class: "ui-stack", method: "post", novalidate: true,
                    onsubmit: move |event| { event.prevent_default(); submit.call(primary); },
                    if !description.is_empty() && description != &op.summary { p { "{description}" } }
                    p { class: "ui-caption", "Requires {op.capability} · Version {op.version}" }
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
                            on_edit: move |value| run.write().edit(i, value),
                            on_validate: move |_| run.write().form.fields[i].validate() }
                    }
                    details {
                        summary { "Input schema" }
                        pre { class: "studio-json", role: "region", aria_label: "Input schema", tabindex: "0", "{op.input_schema:#}" }
                    }
                    if !connected { p { role: "status", "Reconnect before running an operation." } }
                    if state.review.is_none() {
                        if let Some(error) = &state.error { p { role: "alert", "{error}" } }
                    }
                    div { class: "ui-row",
                        if !read && op.supports_plan {
                            Button { label: "Dry run", disabled: !connected || busy && state.pending != Some(Action::DryRun),
                                pending: (state.pending == Some(Action::DryRun)).then(|| "Checking".to_owned()),
                                on_press: move |_| submit.call(Action::DryRun) }
                        }
                        if read || op.supports_plan {
                            Button { label: if read { "Run query" } else { "Plan change" }, variant: ButtonVariant::Primary,
                                disabled: !connected || busy && !pending, pending: pending.then(|| if read { "Running".to_owned() } else { "Planning".to_owned() }),
                                submit: true, on_press: |_| {} }
                        } else { p { "Planning is unavailable for this operation." } }
                    }
                }
            }
            Card { title: if state.preview.is_some() { "Dry run" } else { "Result" },
                div { class: "ui-stack",
                    if let Some(impact) = &state.preview {
                        p { role: "status", "Preview complete. No changes applied." }
                        {effects(impact)}
                    } else if let Some(result) = &state.result {
                        match result {
                            ReadState::Loading => rsx! { div { aria_busy: "true", Skeleton {} span { "Running query" } } },
                            ReadState::Failed { .. } => rsx! { p { "Check the error beside the inputs and try again." } },
                            ReadState::Empty => rsx! { p { role: "status", "No matching records." } },
                            ReadState::Stale {last_updated, ..} => rsx! {
                                div { class: "ui-row", StatusPill { status: Status::Stale } "Last updated {last_updated}" }
                            },
                            ReadState::Ready(_) if read && !connected => rsx! {
                                div { class: "ui-row", StatusPill { status: Status::Stale } "Last updated {state.updated}" }
                            },
                            ReadState::Ready(_) => rsx! { p { role: "status", if read { "Query complete" } else { "Change applied" } } },
                        }
                        for response in state.response().into_iter() {
                            Output { key: "{response.trace_id}", run }
                            p { class: "ui-caption", "Trace {response.trace_id}" }
                            if response.next_cursor.is_some() {
                                Button { label: "Next page", disabled: !connected || busy && state.pending != Some(Action::Next),
                                    pending: (state.pending == Some(Action::Next)).then(|| "Loading".to_owned()),
                                    on_press: move |_| submit.call(Action::Next) }
                            }
                        }
                    } else if busy { p { role: "status", "Waiting for the server" } }
                    else if read { p { "Run the query to see its result." } }
                    else { p { "Dry run checks the effect. Plan change opens a review before anything is applied." } }
                }
            }
        }
        if state.review.is_some() { Confirmation { run, submit, connected, risk: op.risk, summary: op.summary.clone() } }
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
        pre { class: "studio-json", role: "region", aria_label: "Expected changes", tabindex: "0", "{impact.changes:#}" }
        if let Some(players) = impact.affected_players { p { "Affected players · {players}" } }
        if let Some(cost) = &impact.cost { p { "Estimated cost · {cost}" } }
        if let Some(migration) = &impact.migration { p { "Migration · {migration}" } }
        for warning in &impact.warnings { p { strong { "Warning" } " · {warning}" } }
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
                p { strong { "Network" } " · {scope.network}" }
                p { strong { "Environment" } " · {scope.environment}" }
                if connected { div { class: "ui-row", StatusPill { status: Status::Healthy, label: "Connected" } Badge { label: format!("{risk:?}") } } }
                else { p { role: "alert", "Disconnected. Reconnect before confirming." } }
                p { "{summary}" }
                if let Some(old) = &state.previous {
                    h3 { "Previous plan" } {effects(old)} h3 { "New plan" }
                }
                {effects(&plan.impact)}
                p { "Expires · {plan.expires_at}" }
                p { class: "ui-caption", "Plan {plan.plan_id}" }
                p { class: "ui-caption", "Digest {plan.digest}" }
                if let Some(error) = &state.error { p { role: "alert", "{error}" } }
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
        pre { class: "studio-json", role: "region", aria_label: "Operation result", tabindex: "0", "{output:#}" }
        if let Some(Value::String(value)) = secret {
            p { "Save this one-time credential securely before leaving. It cannot be retrieved again." }
            Button { label: if shown() { "Hide credential" } else { "Reveal credential" }, on_press: move |_| shown.toggle() }
            if shown() { code { "{value}" } }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
