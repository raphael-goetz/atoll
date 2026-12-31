//! Authorized operation discovery, typed input and a separate review before apply.

mod examples;
mod run;
mod schema;

use atoll_client::Client;
use atoll_types::{ErrorCode, Impact, OperationDescriptor, Risk};
use atoll_ui::page::{Ago, BackLink, CopyField, Details, PageHead};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Choice, CodeBlock, CodePane, EmptyKind, EmptyState,
    Glyph, Modal, ModalKind, ReadState, Scope, SearchField, Select, Skeleton, Status, StatusPill,
    Tag, TagTone, Toolbar, ToolbarAction, ToolbarPriority, WriteState, format_number,
};
use dioxus::prelude::*;
use serde_json::Value;

use run::{Action, Run};
use schema::Control;
pub(crate) use schema::public_copy;

// Session changes and account setup have dedicated controls.
pub(crate) fn unlisted(name: &str) -> Option<&'static str> {
    match name {
        "auth.login" => Some("sign-in"),
        "auth.logout" => Some("sign-out"),
        "account.create" => Some("account creation"),
        "account.password.change" | "account.password.reset" | "account.enable" => {
            Some("passwords")
        }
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
    let id = network.parse().ok();
    if selected.is_empty() {
        return rsx! {
            section { class: "studio-console",
                PageHead { title: "Developer console",
                    summary: rsx! { "For developers and administrators who want to run an operation by name." } }
                if ops.iter().any(available) {
                    Catalog { catalog, scoped, on_select }
                } else {
                    EmptyState { kind: EmptyKind::MissingAccess, title: "No operations available",
                        guidance: "Check your role and selected network with an administrator." }
                }
            }
        };
    }
    let needs_network = !scoped && requires_network(&selected);
    let current = ops
        .iter()
        .find(|op| !needs_network && op.name == selected && available(op));
    rsx! {
        div { class: "studio-console",
            PageHead { title: current.map_or("Developer console", |op| &op.name).to_string(),
                back: BackLink { label: "Developer console".into(), href: crate::Route::operations(id, String::new()).to_string() },
                summary: current.map(|op| rsx! { "{op.summary}" }) }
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

fn area_name(key: &str) -> &'static str {
    match key {
        "account" => "Sign-ins",
        "actor" => "Characters",
        "agent" => "Automation rules",
        "arena" => "Matches",
        "asset" => "Library files",
        "assistant" => "Tern",
        "audit" => "Activity history",
        "auth" => "Authentication",
        "backup" => "Backups",
        "batch" => "Grouped changes",
        "block" => "Blocks",
        "build" => "Building in the game",
        "chat" => "Chat messages",
        "dev" => "Performance tools",
        "discord" => "Discord linking",
        "environment" => "Environments",
        "font" => "Fonts",
        "furniture" => "Furniture",
        "game" => "Games",
        "group" => "Servers",
        "hud" => "Heads-up displays",
        "insights" => "Trends",
        "instance" => "Server copies",
        "item" => "Items",
        "job" => "Background work",
        "kraken" => "Content",
        "lobby" => "Lobbies",
        "map" => "Maps",
        "menu" => "Menus",
        "mob" => "Creatures",
        "moderation" => "Reports, appeals and staff",
        "network" => "Networks",
        "node" => "Machines",
        "observe" => "Spectating",
        "pack" => "Resource packs",
        "part" => "Parts",
        "plan" => "Change reviews",
        "player" => "Players",
        "privacy" => "Player data and retention",
        "queue" => "Waiting players",
        "reservation" => "Reserved places",
        "role" => "Roles and rights",
        "routing" => "Where players join",
        "sanction" => "Player penalties",
        "scene" => "Scenes",
        "secret" => "Stored secrets",
        "social" => "Friends and parties",
        "support" => "Support conversations",
        "system" => "This installation",
        "template" => "Server templates",
        "tiles" => "Map pictures",
        "token" => "Program access",
        "upload" => "File uploads",
        "webhook" => "Webhooks",
        _ => "Other operations",
    }
}

fn groups<'a>(
    ops: &'a [OperationDescriptor],
    query: &str,
) -> std::collections::BTreeMap<&'a str, Vec<&'a OperationDescriptor>> {
    let query = query.to_lowercase();
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for op in ops.iter().filter(|op| available(op)) {
        let area = op.name.split_once('.').map_or("Other", |(area, _)| area);
        let text = format!(
            "{} {} {} {} {}",
            op.name,
            area_name(area),
            op.summary,
            op.description,
            op.capability
        )
        .to_lowercase();
        if query.split_whitespace().all(|word| text.contains(word)) {
            groups.entry(area).or_default().push(op);
        }
    }
    groups
}

#[component]
fn Catalog(
    catalog: Signal<Vec<OperationDescriptor>>,
    scoped: bool,
    on_select: EventHandler<String>,
) -> Element {
    let mut filter = use_signal(String::new);
    let ops = catalog.read();
    let matches = groups(&ops, &filter.read());
    let count = matches.values().map(Vec::len).sum::<usize>();
    let searching = !filter.read().trim().is_empty();
    rsx! {
        section { class: "studio-catalog", aria_label: "Operation catalog",
            SearchField { id: "filter-operations", label: "Find an operation",
                placeholder: "Name, purpose or permission",
                value: filter(), on_edit: move |term| filter.set(term) }
            p { class: "ui-caption", role: "status",
                if count == 0 { "No matches. Try another name or permission." }
                else {
                    {atoll_ui::format_quantity(count, "operation", "operations")}
                    if scoped { " in this network" } else { " for this installation" }
                }
            }
            div { class: "op-groups",
                for (area, entries) in matches {
                    details { class: "op-group", key: "{area}-{searching}", open: searching,
                        summary { code { "{area}" } span { {area_name(area)} }
                            span { class:"ui-caption", "{entries.len()}" } }
                        for op in entries {
                            {
                                let name = op.name.clone();
                                rsx! {
                                    button { key: "{op.name}", class: "op-entry", r#type: "button",
                                        onclick: move |_| on_select.call(name.clone()),
                                        code { "{op.name}" }
                                        span { "{op.summary}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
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
    let network = scope.network.parse().ok();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let submit = use_callback(move |action: Action| {
        let current = catalog.peek();
        let Some(op) = current.iter().find(|op| op.name == scope.target) else {
            return;
        };
        let Some(request) = run.write().begin(action, op, &scope, connected) else {
            return;
        };
        let client = client();
        let destination = crate::Route::operations(network, scope.target.clone());
        spawn(async move {
            let response = request.execute(client).await;
            let expired = matches!(&response, Err(e) if e.code == ErrorCode::Unauthorized);
            let saved = action == Action::Apply && response.is_ok();
            let refresh = saved || matches!(&response, Err(e) if e.code == ErrorCode::Forbidden);
            if run.write().finish(request, response) {
                if saved && let Some(feedback) = feedback {
                    feedback.saved("Applied the change.", destination);
                }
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
    let description = &op.description;
    let examples = examples::lines(op, network, &state.form);
    rsx! {
            section { class: "ui-stack op-form",
                div { class: "ui-row",
                    {risk_tag(op.risk)}
                    span { class: "ui-caption", "Version {op.version}" }
                    span { class: "ui-caption", "Requires" }
                    code { "{op.capability}" }
                }
                if !description.is_empty() && description != &op.summary { p { "{description}" } }
                details { class: "ui-disclosure",
                    summary { "Input schema" }
                    CodeBlock { filename: "Input schema", language: "JSON", code: format!("{:#}", op.input_schema) }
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
                            Button { label: if read { "Run query" } else { "Review change" },
                                icon: if read { Glyph::Play } else { Glyph::ArrowRight },
                                variant: ButtonVariant::Game,
                                disabled: !connected || busy && !pending, pending: pending.then(|| if read { "Running".to_owned() } else { "Planning".to_owned() }),
                                submit: true, on_press: |_| {} }
                        } else { p { "Planning is unavailable for this operation." } }
                    }
                }
            }
        ResultPane { run, read, connected, submit }
        details { class: "ui-disclosure op-examples",
            summary { "Command line and MCP" }
            div { class: "ui-stack",
                if examples.template {
                    p { "Complete the inputs before running these examples. Supply secret values separately." }
                }
                CopyField { label: "Command line", value: examples.cli, compact: false }
                CopyField { label: "MCP · tools/call parameters", value: examples.mcp, compact: false }
                if network.is_some() {
                    p { class: "ui-caption", "Use an MCP profile for this network." }
                }
            }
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
            section { class: "ui-stack op-result",
                h2 { "Result" }
                div { class: "ui-row", role: "status",
                    if let Some(time) = stale {
                        StatusPill { status: Status::Stale }
                        Ago { at: time.clone() }
                    } else {
                        StatusPill { status: Status::Saved, label: if read { "Query complete" } else { "Change applied" } }
                    }
                }
                for response in [response] {
                    Output { key: "{response.trace_id}", run }
                }
                Details { label: "Technical details",
                    CopyField { label: "Trace", value: response.trace_id.to_string(), compact: true }
                    if let Some((id, digest)) = &state.confirmed {
                        CopyField { label: "Plan", value: id.to_string(), compact: true }
                        CopyField { label: "Digest", value: digest.clone(), compact: true }
                    }
                }
                if let Some(next) = next {
                    Toolbar { label: "Result pages", actions: vec![next] }
                }
            }
        };
    }
    rsx! {
        if state.preview.is_some() || state.result.is_some() || busy {
            section { class: "ui-stack op-result",
                if let Some(impact) = &state.preview {
                    h2 { "What will happen" }
                    p { role: "status", "Preview complete. No changes applied." }
                    {effects(impact)}
                } else if matches!(state.result, Some(ReadState::Loading)) {
                    div { aria_busy: "true", Skeleton {} span { "Running query" } }
                } else if matches!(state.result, Some(ReadState::Failed { .. })) {
                    p { "Check the error beside the inputs and try again." }
                } else if matches!(state.result, Some(ReadState::Empty)) {
                    p { role: "status", "No matching records." }
                } else if busy { p { role: "status", "Waiting for the server" } }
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
    if conflict || state.previous.is_some() {
        return rsx! {
            Modal { id: "op-compare", title: "Compare changes", kind: ModalKind::Confirmation,
                pending, on_dismiss: move |_| run.write().reset(),
                actions: rsx! {
                    if conflict {
                        Button { label: "Compare new plan", disabled: !connected,
                            pending: pending.then(|| "Planning".to_owned()), on_press: move |_| submit.call(Action::Plan) }
                    } else {
                        Button { label: "Review new plan", on_press: move |_| run.write().previous = None }
                    }
                },
                if let Some(error) = &state.error { p { role: "alert", "{error}" } }
                if let Some(old) = &state.previous {
                    h3 { "Previous plan" } {effects(old)} h3 { "New plan" }
                }
                {effects(&plan.impact)}
            }
        };
    }
    if let Some(error) = &state.error {
        return rsx! {
            RetryReview { message: error.clone(),
                on_review: move |_| run.write().error = None, on_cancel: move |_| run.write().reset() }
        };
    }
    let mut sentences = vec![summary];
    if !plan.impact.resources.is_empty() {
        sentences.push(format!(
            "Affected scope · {}",
            plan.impact.resources.join(", ")
        ));
    }
    if let Some(cost) = &plan.impact.cost {
        sentences.push(format!("Estimated cost · {cost}"));
    }
    sentences.extend(crate::parts::effects(&plan.impact.changes));
    sentences.extend(plan.impact.recovery.iter().cloned());
    rsx! {
        crate::confirm::Confirm {
            plan: plan.clone(), scope: scope.clone(), connected, sentences,
            destructive: matches!(risk, Risk::Destructive | Risk::Production),
            action: "Apply {scope.target}",
            pending: pending.then(|| "Applying".to_owned()),
            on_confirm: move |_| submit.call(Action::Apply),
            on_cancel: move |_| run.write().reset(),
        }
    }
}

/// The shared review freezes the signed proposal when it opens. Keep a
/// transport failure separate, then reopen that same review for a retry.
#[component]
pub(crate) fn RetryReview(
    message: String,
    on_review: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    rsx! {
        Modal { id: "retry-review", title: "Couldn’t confirm the result", on_dismiss: on_cancel,
            actions: rsx! { Button { label: "Review again", on_press: on_review } },
            p { role: "alert", "{message}" }
            p { "Review the same request before trying again." }
        }
    }
}

fn redact(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(redact),
        Value::Object(object) => {
            for name in [
                "token",
                "confirmation",
                "secret",
                "approval_token",
                "password",
                "api_key",
            ] {
                object.remove(name);
            }
            object.values_mut().for_each(redact);
        }
        _ => {}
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
            .or_else(|| object.remove("secret"))
    });
    redact(&mut output);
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
