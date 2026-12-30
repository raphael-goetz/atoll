//! Tern in Studio: one drawer that runs assistant turns through the
//! registry, shows the plan they produced and applies it only on request.

use atoll_client::Client;
use atoll_types::{OperationId, Plan};
use atoll_ui::{
    ASSISTANT_KINDS, ASSISTANT_MODES, ASSISTANT_NAME, AssistantDraft, AssistantExchange,
    AssistantPanel, AssistantPlan, AssistantReply, AssistantRun, AssistantUsage, Button,
    ButtonVariant, Checkbox, Choice, Select, TextField,
    page::{Details, SidePanel},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

mod insights;
mod moderation;
pub(crate) mod settings;
mod starters;

/// Follow a local `$ref` such as `#/$defs/Item` inside a schema document.
fn resolve<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    let mut current = schema;
    for _ in 0..8 {
        let Some(pointer) = current["$ref"].as_str().and_then(|r| r.strip_prefix('#')) else {
            break;
        };
        match root.pointer(pointer) {
            Some(next) => current = next,
            None => break,
        }
    }
    current
}

/// The schema of one property, looking through `anyOf`/`oneOf` wrappers that
/// optional and nullable fields use.
fn property<'a>(root: &'a Value, schema: &'a Value, name: &str) -> &'a Value {
    let schema = resolve(root, schema);
    if let Some(found) = schema["properties"].get(name) {
        return resolve(root, found);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        for variant in schema[key].as_array().into_iter().flatten() {
            let found = property(root, variant, name);
            if !found.is_null() {
                return found;
            }
        }
    }
    &Value::Null
}

/// `agent_id` reads as `Agent id` when the schema has no title for it.
fn humanize(key: &str) -> String {
    let text = key.replace(['_', '-'], " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// Readable label and value pairs of a plan's changes. Absent values (null,
/// empty objects and lists) are left out; nested objects show as
/// `Parent › Child`; labels come from the schema's titles where it has them.
pub(crate) fn fields(changes: &Value, root: &Value) -> Vec<(String, String)> {
    fn walk(
        value: &Value,
        root: &Value,
        schema: &Value,
        label: String,
        depth: usize,
        out: &mut Vec<(String, String)>,
    ) {
        match value {
            Value::Null => {}
            Value::Object(map) if depth < 4 => {
                for (key, child) in map {
                    let child_schema = property(root, schema, key);
                    let name = child_schema["title"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| humanize(key));
                    let label = if label.is_empty() {
                        name
                    } else {
                        format!("{label} › {name}")
                    };
                    walk(child, root, child_schema, label, depth + 1, out);
                }
            }
            Value::Array(list) if list.is_empty() => {}
            Value::Array(list) if list.iter().all(|v| !v.is_object() && !v.is_array()) => {
                let text: Vec<_> = list.iter().filter(|v| !v.is_null()).map(scalar).collect();
                if !text.is_empty() {
                    out.push((label, text.join(", ")));
                }
            }
            Value::Array(list) if depth < 4 => {
                let items = resolve(root, &resolve(root, schema)["items"]);
                for (index, child) in list.iter().enumerate() {
                    let label = format!("{label} {}", index + 1);
                    walk(child, root, items, label, depth + 1, out);
                }
            }
            Value::Object(map) if map.is_empty() => {}
            other => out.push((label, scalar(other))),
        }
    }
    fn scalar(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Bool(true) => "yes".into(),
            Value::Bool(false) => "no".into(),
            other => other.to_string(),
        }
    }
    let mut out = Vec::new();
    walk(changes, root, root, String::new(), 0, &mut out);
    out
}

/// Field and value pairs shown for a plan's changes. `schema` is the
/// operation's input schema from the catalog, used for field titles.
pub(crate) fn plan_view(planned: &Value, step: Step, schema: &Value) -> AssistantPlan {
    let plan = &planned["plan"];
    let impact = &plan["impact"];
    let effects = fields(
        &crate::console::public_copy(&impact["changes"], schema),
        schema,
    );
    let strings = |value: &Value| {
        value
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let operation = planned["operation"].as_str().unwrap_or_default().to_owned();
    let changes = &impact["changes"];
    let mut warnings: Vec<String> = strings(&impact["warnings"]);
    let starts = |plan: &Value| {
        plan["actions"]
            .as_array()
            .is_some_and(|actions| actions.iter().any(|action| action["action"] == "start"))
    };
    let server_change = matches!(
        operation.as_str(),
        "game.deploy" | "game.launch" | "game.rollback"
    ) || starts(changes)
        || changes["plans"]
            .as_array()
            .is_some_and(|plans| plans.iter().any(starts))
        || changes["steps"]
            .as_array()
            .is_some_and(|steps| steps.iter().any(|s| s.get("restart").is_some()))
        || operation == "group.rollout.begin" && changes["rollout"]["status"] == "running";
    if server_change {
        warnings.push("This starts or replaces a server. Its code can read the secrets granted to it. Review their names before confirming.".into());
    } else if operation == "group.deploy.promote" {
        warnings.push("This opens the new server and lets players finish on the previous one. The new server keeps its access to secrets after a restart.".into());
    }
    AssistantPlan {
        step: match step {
            Step::Open => "Open draft".into(),
            Step::Stage => "Stage entry".into(),
            Step::Change => "Change".into(),
        },
        operation,
        effects,
        warnings,
        approvals: strings(&impact["approvals"]),
        expires: plan["expires_at"].as_str().unwrap_or_default().to_owned(),
    }
}

/// The assistant's reply to a completed turn.
pub(crate) fn reply_view(turn: &Value) -> AssistantReply {
    if let Some(answer) = turn["answer"].as_str() {
        return AssistantReply::Answer(answer.to_owned());
    }
    let checked = &turn["verification"];
    if checked.is_object() {
        let sentences = |list: &str| {
            let rows = checked[list].as_array().into_iter().flatten();
            rows.filter_map(|row| row["message"].as_str().map(str::to_owned))
                .collect()
        };
        return AssistantReply::Findings {
            draft: checked["name"].as_str().unwrap_or_default().to_owned(),
            findings: sentences("findings"),
            notes: sentences("notes"),
        };
    }
    let draft = &turn["draft"];
    if draft.is_object() {
        let strings = |field: &str| {
            draft[field]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        return AssistantReply::Draft(AssistantDraft {
            kind: draft["kind"].as_str().unwrap_or_default().to_owned(),
            key: draft["key"].as_str().unwrap_or_default().to_owned(),
            name: draft["name"].as_str().unwrap_or_default().to_owned(),
            payload: serde_json::to_string_pretty(&draft["payload"]).unwrap_or_default(),
            assumptions: strings("assumptions"),
            questions: strings("questions"),
        });
    }
    AssistantReply::Answer(
        turn["operation"]["summary"]
            .as_str()
            .unwrap_or("Check the proposed change below.")
            .to_owned(),
    )
}

fn usage_view(status: &Value) -> Option<AssistantUsage> {
    let provider = status["provider"].as_object()?;
    Some(AssistantUsage {
        provider: provider["kind"].as_str().unwrap_or_default().to_owned(),
        model: provider["model"].as_str().unwrap_or_default().to_owned(),
        tokens_used: status["usage"]["tokens_used"].as_u64().unwrap_or_default(),
        token_budget: status["limits"]["token_budget"]
            .as_u64()
            .unwrap_or_default(),
        remaining_cost: status["remaining_cost_micros"]
            .as_u64()
            .map(|micros| format!("{:.2}", micros as f64 / 1_000_000.0))
            .unwrap_or_default(),
        uncertain: status["usage"]["uncertain_micros"]
            .as_u64()
            .unwrap_or_default()
            > 0,
    })
}

/// A role without `assistant.use` is refused with `forbidden`.
fn lacks_assistant(error: &atoll_types::ApiError) -> bool {
    error.code == atoll_types::ErrorCode::Forbidden
}

fn failure(error: &atoll_types::ApiError) -> AssistantReply {
    let rejection = &error.details["rejection"];
    AssistantReply::Failed {
        message: error.message.clone(),
        reason: rejection["reason"].as_str().map(|reason| {
            match rejection["path"].as_str().filter(|p| !p.is_empty()) {
                Some(path) => format!("{path}: {reason}"),
                None => reason.to_owned(),
            }
        }),
    }
}

/// One line for a refused step, with the field it is about.
fn explained(error: &atoll_types::ApiError) -> String {
    match failure(error) {
        AssistantReply::Failed {
            reason: Some(reason),
            ..
        } => reason,
        _ => error.message.clone(),
    }
}

/// Most items offered as drops. A longer list is for `assistant.turn`.
const DROPS_SHOWN: usize = 50;

/// The released model a drafted mob stands on and the items it may drop.
#[component]
fn MobChoices(
    client: Signal<Client>,
    model: Signal<String>,
    items: Signal<Vec<String>>,
) -> Element {
    let released = use_resource(move || async move {
        let client = client();
        let find = async |schema: &str| {
            crate::live::wait_until_visible().await;
            let rows =
                crate::kraken::collect(&client, "kraken.entry.search", json!({"schema": schema}))
                    .await?;
            let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
            Ok::<_, atoll_types::ApiError>(
                rows.iter()
                    .map(|row| Choice::new(text(&row["id"]), text(&row["key"])))
                    .collect::<Vec<_>>(),
            )
        };
        Ok::<_, atoll_types::ApiError>((find("atoll.rig").await?, find("atoll.item").await?))
    });
    let released = released.read();
    let (mut rigs, drops) = match &*released {
        None => {
            return rsx! { p { class: "ui-caption ui-loading", role: "status", "Loading models and items" } };
        }
        Some(Err(error)) => {
            return rsx! { p { class: "ui-field-error", role: "alert", "{error.message}" } };
        }
        Some(Ok(found)) => found.clone(),
    };
    if rigs.is_empty() {
        return rsx! {
            p { class: "ui-caption", role: "note",
                "A mob needs a rigged model. Upload a .bbmodel file, add an atoll.rig entry for it and have it released." }
        };
    }
    if rigs.len() > 1 {
        rigs.insert(0, Choice::new("", "Choose a model"));
    }
    let chosen = items.read().len();
    rsx! {
        Select { id: "tern-model", label: "Model", value: model(), options: rigs,
            on_select: move |id| model.set(id) }
        if !drops.is_empty() {
            details { class: "ui-disclosure",
                summary { "Drops · {chosen} chosen" }
                p { class: "ui-caption", "Tern sends the ID of each item you tick to the provider." }
                div { role: "group", aria_label: "Items the mob may drop",
                    for item in drops.iter().take(DROPS_SHOWN).cloned() {
                        Checkbox { key: "{item.id}", id: "tern-drop-{item.id}", label: item.label.clone(),
                            checked: items.read().contains(&item.id),
                            on_toggle: move |on| {
                                let mut items = items.write();
                                items.retain(|id| *id != item.id);
                                if on { items.push(item.id.clone()); }
                            } }
                    }
                }
                if drops.len() > DROPS_SHOWN {
                    p { class: "ui-caption", "Only the first {DROPS_SHOWN} items are listed." }
                }
            }
        }
    }
}

/// The open drafts of an environment and the button that checks one.
#[component]
fn VerifyChoices(
    client: Signal<Client>,
    environment: Signal<String>,
    draft: Signal<String>,
    busy: bool,
    /// Called with the ID and the name of the draft.
    on_check: EventHandler<(String, String)>,
) -> Element {
    let (mut drafts, since) = crate::integrations::settings::kept::use_kept(move || async move {
        let requested = environment();
        let input = json!({"environment": requested});
        let client = client();
        let rows = crate::kraken::collect(&client, "kraken.draft.list", input).await?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Ok::<_, atoll_types::ApiError>((
            requested,
            rows.iter()
                // A closed draft is "discarded" or {"published": …}.
                .filter(|row| row["status"].as_str().is_some_and(|s| s != "discarded"))
                .map(|row| Choice::new(text(&row["draft_id"]), text(&row["name"])))
                .collect::<Vec<_>>(),
        ))
    });
    let found = drafts.read();
    let mut options = match &*found {
        None => Vec::new(),
        Some(Err(error)) => {
            return rsx! {
                VerifyEnvironment { environment, draft }
                p { class: "ui-field-error", role: "alert", "{error.message}" }
                Button { label:"Try again", on_press:move |_| drafts.restart() }
            };
        }
        Some(Ok((target, options))) if *target == environment() => options.clone(),
        Some(Ok(_)) => Vec::new(),
    };
    let name = options.iter().find(|choice| choice.id == draft());
    let name = name.map(|choice| choice.label.clone());
    options.insert(0, Choice::new("", "Choose a draft"));
    rsx! {
        crate::integrations::settings::kept::RefreshNotice { since }
        VerifyEnvironment { environment, draft }
        Select { id: "tern-draft", label: "Draft", value: draft(), options,
            on_select: move |id| draft.set(id) }
        div { class: "ui-row",
            Button { id: "tern-check", label: "Check draft", variant: ButtonVariant::Primary,
                disabled: busy || name.is_none(),
                on_press: move |_| {
                    if let Some(name) = &name { on_check.call((draft(), name.clone())); }
                } }
            Button { id: "tern-drafts", label: "Refresh list", variant: ButtonVariant::Ghost,
                on_press: move |_| drafts.restart() }
        }
        p { class: "ui-caption", role: "note",
            "Builds the resource pack as a test and runs the checks of a review request. Asks no model, costs nothing and changes nothing." }
    }
}

#[component]
fn VerifyEnvironment(environment: Signal<String>, draft: Signal<String>) -> Element {
    rsx! {
        TextField { id: "tern-verify-environment", label: "Environment", value: environment(), required: true,
            on_edit: move |name| {
                environment.set(name);
                draft.set(String::new());
            } }
    }
}

/// The running step of `assistant.progress` in plain words.
fn step_view(progress: &Value, verifying: bool) -> String {
    let round = progress["round"].as_u64().unwrap_or_default();
    match progress["step"].as_str() {
        Some("asking") if round > 1 => {
            format!("Asking the provider to correct its answer, request {round}")
        }
        Some("asking") => "Asking the provider".into(),
        Some("checking") if verifying => "Checking the draft".into(),
        Some("checking") => "Checking the answer".into(),
        Some("planning") => "Preparing the plan".into(),
        _ => "Preparing the request".into(),
    }
}

/// What a request was sent for: its mode, and the kind and environment of a
/// draft.
fn scope_view(input: &Value) -> String {
    let label = |list: &[(&str, &str)], id: &Value| {
        let found = list.iter().find(|(value, _)| id == value);
        found.map(|(_, label)| (*label).to_owned())
    };
    let parts = [
        label(&ASSISTANT_MODES, &input["mode"]),
        label(ASSISTANT_KINDS, &input["kind"]),
        input["environment"].as_str().map(str::to_owned),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Wait between two looks at a running turn.
async fn pause(_millis: u32) {
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::TimeoutFuture::new(_millis).await;
    #[cfg(all(test, not(target_arch = "wasm32")))]
    tokio::time::sleep(std::time::Duration::from_millis(_millis.into())).await;
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    std::future::pending::<()>().await;
}

/// Link a staged entry to its editor: typed for an item, generic for a menu
/// or a mob.
fn staged_editor(
    network: Option<atoll_types::NetworkId>,
    environment: &str,
    input: &Value,
    staged: &Value,
    output: &Value,
) -> Option<(crate::Route, &'static str)> {
    let entry = output["entry_id"].as_str()?;
    let draft_id = input["draft_id"].as_str()?;
    let label = match staged["kind"].as_str()? {
        "item" => "Open the staged item in the item editor",
        "menu" => "Open the staged menu in the entry editor",
        "mob" => "Open the staged mob in the entry editor",
        _ => return None,
    };
    let route = crate::Route::Kraken {
        network: network.map(|id| id.to_string()),
        environment: (environment != "dev").then(|| environment.to_owned()),
        screen: Some("entry".into()),
        schema: None,
        version: None,
        entry: Some(entry.to_owned()),
        draft: Some(draft_id.to_owned()),
    };
    Some((route, label))
}

/// Where the drawer stands between a turn and its applied plan.
///
/// Every branch follows what Tern returned, never the name of the
/// operation in the plan: an Operate turn may propose `kraken.draft.create`
/// too, and applying it must not continue as if a content draft were open.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Flow {
    /// The plan under review.
    pub(crate) planned: Option<Value>,
    /// A Draft-mode proposal whose draft the current plan opens.
    pub(crate) proposal: Option<Value>,
    /// The proposal the current plan stages into the opened draft.
    pub(crate) staged: Option<Value>,
}

/// What the drawer does after a plan was applied.
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    /// Ask `assistant.stage` for the second plan with this input.
    Stage(Value),
    /// Nothing left to plan. Carries the staged proposal, if any.
    Done(Option<Value>),
}

/// The step label of the plan under review.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Open,
    Stage,
    Change,
}

impl Flow {
    /// Take a completed turn: its plan, and its proposal in Draft mode.
    pub(crate) fn turn(&mut self, turn: &Value) {
        let object = |value: &Value| value.is_object().then(|| value.clone());
        self.planned = object(&turn["planned"]);
        self.proposal = self.planned.as_ref().and(object(&turn["draft"]));
        self.staged = None;
    }

    pub(crate) fn step(&self) -> Step {
        match (&self.proposal, &self.staged) {
            (Some(_), _) => Step::Open,
            (None, Some(_)) => Step::Stage,
            _ => Step::Change,
        }
    }

    /// The current plan was applied with this output.
    pub(crate) fn applied(&mut self, output: &Value) -> Next {
        self.planned = None;
        match self.proposal.take() {
            Some(proposal) => {
                let stage = json!({
                    "draft": proposal,
                    "draft_id": output["draft_id"],
                    "expected": output["edit_version"],
                });
                self.staged = Some(proposal);
                Next::Stage(stage)
            }
            None => Next::Done(self.staged.take()),
        }
    }

    /// `assistant.stage` answered with the second plan.
    pub(crate) fn stage_planned(&mut self, planned: Value) {
        self.planned = Some(planned);
    }

    /// Drop the plan and whatever it would have continued with.
    pub(crate) fn discard(&mut self) {
        *self = Self::default();
    }
}

/// The note after an applied plan. A staged proposal waits for a reviewer.
fn applied_note(staged: bool) -> &'static str {
    if staged {
        "Applied. Content stays in its draft until a reviewer releases it."
    } else {
        "Applied."
    }
}

/// Drafting ends in `kraken.draft.create`, which also reads content. The
/// catalog lists an operation for exactly the sessions that hold its grant,
/// and `kraken.draft.list` needs the grant to read.
fn can_draft(catalog: &[atoll_types::OperationDescriptor]) -> bool {
    ["kraken.draft.create", "kraken.draft.list"]
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

/// Verify lists drafts and runs these checks as the caller.
fn can_verify(catalog: &[atoll_types::OperationDescriptor]) -> bool {
    ["pack.check", "kraken.draft.validate", "kraken.draft.list"]
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

/// The Tern drawer opened from the header button.
#[component]
pub(crate) fn AssistantDrawer(
    client: Signal<Client>,
    open: bool,
    on_dismiss: EventHandler<()>,
) -> Element {
    let route = use_route::<crate::Route>();
    let feedback = try_consume_context::<crate::actions::Feedback>();
    let return_to = route.clone();
    let on_insights = matches!(route, crate::Route::Insights { .. });
    let mut mode = use_signal(|| "draft".to_owned());
    let mut kind = use_signal(|| "item".to_owned());
    let mut environment = use_signal(|| "dev".to_owned());
    let model = use_signal(String::new);
    let items = use_signal(Vec::<String>::new);
    let draft = use_signal(String::new);
    let mut prompt = use_signal(String::new);
    let mut exchanges = use_signal(Vec::<AssistantExchange>::new);
    let mut flow = use_signal(Flow::default);
    let mut reviewing = use_signal(|| false);
    let mut pending = use_signal(|| false);
    let mut applying = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    // The request that runs now, and the ID and client to follow it with.
    let mut running = use_signal(|| None::<AssistantRun>);
    let mut turn = use_signal(|| None::<(OperationId, Client)>);
    // Where the proposal under review belongs, whatever the form says now.
    let mut drafted_in = use_signal(String::new);
    let mut editor = use_signal(|| None::<(crate::Route, &'static str)>);
    let session = try_consume_context::<crate::workspace::Session>();
    let network = session.as_ref().and_then(|s| s.network);
    let catalog = session.map(|s| s.catalog);
    let manage = catalog.is_some_and(|c| settings::can_manage(&c.read()));
    let drafts = catalog.is_none_or(|c| can_draft(&c.read()));
    let checks = catalog.is_some_and(|c| can_verify(&c.read()));
    // Draft is the first choice, but only where it can succeed.
    let selected = move || match mode() {
        mode if mode == "draft" && !drafts => "ask".to_owned(),
        mode if mode == "verify" && !checks => "ask".to_owned(),
        mode => mode,
    };
    let (mut status, since) = crate::integrations::settings::kept::use_kept(move || async move {
        client()
            .read::<Value>("assistant.status", &json!({}))
            .await
            .map(|response| response.output)
    });
    let mut was_open = use_signal(|| open);
    use_effect(use_reactive((&open,), move |(visible,)| {
        if visible && !*was_open.peek() {
            status.restart();
        }
        was_open.set(visible);
    }));
    if !open {
        return rsx! {};
    }
    let denied = status
        .read()
        .as_ref()
        .is_some_and(|result| result.as_ref().is_err_and(lacks_assistant));
    let usage = status
        .read()
        .as_ref()
        .and_then(|status| status.as_ref().ok().and_then(usage_view));
    let mut run = move |text: String, scope: String, mut input: Value| {
        // The answer to a turn and the result of an apply both move the flow.
        // Running them at once would mix two proposals.
        if pending() || applying() || reviewing() {
            return;
        }
        let Some(id) = crate::support::new_key() else {
            error.set(Some("The request was not sent, because this browser could not make an ID for it. Reload the page and try again.".into()));
            return;
        };
        exchanges.write().push(AssistantExchange {
            prompt: text,
            mode: input["mode"].as_str().unwrap_or_default().to_owned(),
            reply: AssistantReply::Pending,
        });
        pending.set(true);
        error.set(None);
        let verifying = input["mode"] == "verify";
        let sender = client();
        input["turn_id"] = json!(id);
        turn.set(Some((id, sender.clone())));
        running.set(Some(AssistantRun {
            scope,
            step: step_view(&Value::Null, verifying),
            cancelling: false,
        }));
        let follower = sender.clone();
        spawn(async move {
            let this = move || turn.peek().as_ref().is_some_and(|(now, _)| *now == id);
            while this() {
                // A failed look changes nothing: the turn itself will tell.
                let look = json!({"turn_id": id});
                if let Ok(now) = follower.read::<Value>("assistant.progress", &look).await
                    && this()
                    && now.output["step"].is_string()
                {
                    let step = step_view(&now.output, verifying);
                    if let Some(run) = running.write().as_mut() {
                        run.step = step;
                    }
                }
                pause(1000).await;
            }
        });
        spawn(async move {
            let result = sender.read::<Value>("assistant.turn", &input).await;
            let cancelled = running.peek().as_ref().is_some_and(|run| run.cancelling);
            let reply = match result {
                // The answer was on its way when the person pressed Cancel.
                Ok(_) if cancelled => AssistantReply::Failed {
                    message: "You cancelled this request. Nothing was staged".into(),
                    reason: None,
                },
                Ok(response) => {
                    let answer = response.output;
                    // A check leaves the plan under review alone.
                    if !verifying {
                        flow.write().turn(&answer);
                        let environment = input["environment"].as_str().unwrap_or_default();
                        drafted_in.set(environment.to_owned());
                    }
                    reply_view(&answer)
                }
                Err(e) => failure(&e),
            };
            if let Some(last) = exchanges.write().last_mut() {
                last.reply = reply;
            }
            turn.set(None);
            running.set(None);
            pending.set(false);
            status.restart();
        });
    };
    let send = move |text: String| {
        if pending() || applying() || text.trim().is_empty() {
            return;
        }
        let turn_mode = selected();
        let mut input = json!({"mode": turn_mode, "prompt": text});
        if turn_mode == "draft" {
            input["kind"] = json!(kind());
            input["environment"] = json!(environment());
            if kind() == "mob" {
                input["items"] = json!(items());
                if !model().is_empty() {
                    input["model"] = json!(model());
                }
            }
        }
        prompt.set(String::new());
        run(text, scope_view(&input), input);
    };
    let check = move |(id, name): (String, String)| {
        // The host finds the environment through the draft.
        let scope = scope_view(&json!({"mode": "verify", "environment": environment()}));
        run(
            format!("Check {name}"),
            format!("{scope} · {name}"),
            json!({"mode": "verify", "draft_id": id}),
        );
    };
    let apply = move |approved: Plan| {
        let Some(current) = flow.read().planned.clone() else {
            return;
        };
        if applying()
            || pending()
            || !reviewing()
            || session.is_some_and(|s| !s.connected())
            || !approved.impact.approvals.is_empty()
            || current["plan"]["plan_id"] != json!(approved.plan_id)
            || current["plan"]["digest"] != approved.digest
        {
            return;
        }
        applying.set(true);
        error.set(None);
        let return_to = return_to.clone();
        spawn(async move {
            let operation = current["operation"].as_str().unwrap_or_default().to_owned();
            let token = current["plan"]["approval_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let result = client()
                .approval_token(&token)
                .apply::<Value>(&operation, &current["input"], approved.plan_id, None)
                .await;
            reviewing.set(false);
            let output = match result {
                Ok(response) => response.output,
                Err(e) => {
                    error.set(Some(e.message));
                    applying.set(false);
                    return;
                }
            };
            let next = flow.write().applied(&output);
            match next {
                Next::Stage(stage) => {
                    if let Some(feedback) = feedback {
                        feedback.saved("Opened a draft.", return_to);
                    }
                    let scope = json!({"mode": "draft", "kind": stage["draft"]["kind"],
                        "environment": drafted_in()});
                    running.set(Some(AssistantRun {
                        scope: scope_view(&scope),
                        step: "Staging the entry".into(),
                        cancelling: false,
                    }));
                    let result = client().read::<Value>("assistant.stage", &stage).await;
                    let cancelled = running.peek().as_ref().is_some_and(|run| run.cancelling);
                    running.set(None);
                    match result {
                        // The host only planned the entry. Without the plan
                        // nobody can apply it.
                        _ if cancelled => {
                            flow.write().discard();
                            error.set(Some(
                                "You cancelled. Nothing was staged. The draft that was opened is still empty.".into(),
                            ));
                        }
                        Ok(next) => flow.write().stage_planned(next.output),
                        Err(e) => {
                            flow.write().discard();
                            error.set(Some(explained(&e)));
                        }
                    }
                }
                Next::Done(staged) => {
                    let note = applied_note(staged.is_some());
                    editor.set(staged.and_then(|staged| {
                        staged_editor(network, &drafted_in(), &current["input"], &staged, &output)
                    }));
                    if let Some(feedback) = feedback {
                        feedback.saved(note, editor().map_or(return_to, |(route, _)| route));
                    }
                    exchanges.write().push(AssistantExchange {
                        prompt: "Confirm change".into(),
                        mode: "apply".into(),
                        reply: AssistantReply::Answer(note.into()),
                    });
                }
            }
            applying.set(false);
        });
    };
    let cancel = move |()| {
        if let Some(run) = running.write().as_mut() {
            run.cancelling = true;
        }
        let Some((id, sender)) = turn.peek().clone() else {
            return;
        };
        spawn(async move {
            // The turn may not have reached the host yet.
            while turn.peek().as_ref().is_some_and(|(now, _)| *now == id) {
                let input = json!({"turn_id": id});
                match sender.read::<Value>("assistant.cancel", &input).await {
                    Ok(response) if response.output["cancelled"] == true => return,
                    Err(e) => {
                        error.set(Some(e.message));
                        if let Some(run) = running.write().as_mut() {
                            run.cancelling = false;
                        }
                        return;
                    }
                    Ok(_) => pause(300).await,
                }
            }
        });
    };
    let (view, proposal, plan_input) = {
        let flow = flow.read();
        let planned = flow.planned.as_ref();
        let schema = planned
            .and_then(|p| p["operation"].as_str())
            .and_then(|name| {
                catalog.and_then(|c| {
                    c.read()
                        .iter()
                        .find(|op| op.name == name)
                        .map(|op| op.input_schema.clone())
                })
            })
            .unwrap_or_default();
        (
            planned.map(|p| plan_view(p, flow.step(), &schema)),
            planned.and_then(|p| {
                let mut proposal = serde_json::from_value::<Plan>(p["plan"].clone()).ok()?;
                proposal.impact.changes =
                    crate::console::public_copy(&proposal.impact.changes, &schema);
                Some(proposal)
            }),
            planned.and_then(|p| {
                serde_json::to_string_pretty(&crate::console::public_copy(&p["input"], &schema))
                    .ok()
            }),
        )
    };
    let choices = match selected().as_str() {
        "ask" if on_insights && usage.is_some() && !pending() && !applying() => {
            Some(rsx! { insights::Insert { prompt } })
        }
        "draft" if kind() == "mob" => Some(rsx! { MobChoices { client, model, items } }),
        "verify" if usage.is_some() => Some(rsx! {
            VerifyChoices { client, environment, draft, busy: pending() || applying(), on_check: check }
        }),
        _ => None,
    };
    let connected = session.is_none_or(|s| s.connected());
    let status_error = status.read().as_ref().is_some_and(Result::is_err) && !denied;
    rsx! {
        div { id: "studio-assistant", class: "tern-dock",
        SidePanel { title: ASSISTANT_NAME, on_close: on_dismiss,
            crate::integrations::settings::kept::RefreshNotice { since }
            if since().is_some() {Button {label:"Try again",on_press:move |_|status.restart()}}
            if status.read().is_none() {
                atoll_ui::page::Waiting { what: "Tern" }
            } else if status_error {
                p { role: "alert", "Couldn’t load the Tern settings." }
                Button { label: "Try again", on_press: move |_| status.restart() }
            } else {
            if usage.is_some() && exchanges.read().is_empty() && prompt.read().is_empty() {
                div { class: "tern-starters", role: "group", aria_label: "Things to ask on this page",
                    for (i, suggestion) in starters::for_page(&route).into_iter().enumerate() {
                        Button { id: "tern-start-{i}", label: suggestion, variant: ButtonVariant::Quiet,
                            on_press: move |_| {
                                mode.set("ask".into());
                                prompt.set(suggestion.into());
                            } }
                    }
                }
            }
            AssistantPanel { id: "tern", usage,
                mode: selected(), can_draft: drafts, on_mode: move |m| mode.set(m),
                kind: kind(), on_kind: move |k| kind.set(k),
                environment: environment(), on_environment: move |e| environment.set(e),
                choices, can_verify: checks,
                prompt: prompt(), on_edit: move |text| prompt.set(text), on_send: send,
                exchanges: exchanges(), plan: None, on_apply: |_| {},
                on_discard: move |_| flow.write().discard(),
                run: running(), on_cancel: cancel,
                applying: applying(), pending: pending(), error: error(), denied,
                setup: manage.then(|| rsx! {
                    p { class: "ui-caption", "{ASSISTANT_NAME} is off for this network. Choose a provider to turn it on." }
                    Link { id: "studio-tern-setup", class: "ui-nav-link", to: settings::route(network),
                        onclick: move |_| on_dismiss.call(()), "Set up {ASSISTANT_NAME}" }
                }) }
            if let Some(view) = view {
                section { class: "ui-stack tern-proposal", aria_label: "Proposed change",
                    h3 { "Proposed change · {view.step}" }
                    for (name, value) in &view.effects { p { strong { "{name} " } "{value}" } }
                    if let Some(raw) = plan_input {
                        Details { label: "Technical details", pre { "{raw}" } }
                    }
                    if !view.approvals.is_empty() {
                        p { "Someone with {view.approvals.join(\", \")} must approve this first." }
                    } else if pending() {
                        p { "You can review after Tern has answered." }
                    } else if proposal.is_none() {
                        p { role: "alert", "This proposal is incomplete. Ask Tern to try again." }
                    } else {
                        p { "Nothing changes until you confirm." }
                    }
                    div { class: "ui-row",
                        Button { id: "tern-review", label: "Review change",
                            disabled: applying() || pending() || !connected || !view.approvals.is_empty() || proposal.is_none(),
                            on_press: move |_| reviewing.set(true) }
                        Button { id: "tern-discard", label: "Discard", disabled: applying() || pending(),
                            on_press: move |_| flow.write().discard() }
                    }
                    if reviewing() {
                        if let (Some(mut plan), Some(active)) = (proposal, session) {
                            {
                                let mut scope = active.scope();
                                scope.target = ASSISTANT_NAME.into();
                                let action = if view.step == "Change" { "Confirm change".to_owned() } else { view.step.clone() };
                                let destructive = active.catalog.read().iter().any(|op| op.name == view.operation
                                    && matches!(op.risk, atoll_types::Risk::Destructive | atoll_types::Risk::Production));
                                plan.impact.warnings = view.warnings.clone();
                                let lines = view.effects.iter().map(|(key,value)| format!("{key} · {value}")).collect::<Vec<_>>();
                                rsx! {
                                    crate::confirm::Confirm { plan, action, scope, sentences: lines, connected, destructive,
                                        pending: applying().then(|| "Saving".into()), disabled: pending() || !view.approvals.is_empty(),
                                        on_cancel: move |_| reviewing.set(false), on_confirm: apply }
                                }
                            }
                        }
                    }
                }
            }
            if let Some((to, label)) = editor() { Link { class: "ui-nav-link", to, {label} } }
            }
        }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn drafting_needs_the_grants_to_write_and_to_read_content() {
        let op = |name: &str| -> atoll_types::OperationDescriptor {
            serde_json::from_value(
                json!({"name":name,"version":1,"summary":"","description":"",
                "capability":"content.read","risk":"read","idempotent":true,"supports_plan":false,
                "input_schema":{},"output_schema":{}}),
            )
            .unwrap()
        };
        let (create, list) = (op("kraken.draft.create"), op("kraken.draft.list"));
        assert!(can_draft(&[create.clone(), list.clone()]));
        assert!(!can_draft(&[create]) && !can_draft(&[list]));
    }

    #[test]
    fn a_running_step_reads_as_a_sentence_and_keeps_its_scope() {
        let step = |step: &str, round: u32| step_view(&json!({"step":step,"round":round}), false);
        assert_eq!(step("asking", 1), "Asking the provider");
        assert!(step("asking", 2).ends_with("request 2"));
        assert_eq!(step("checking", 1), "Checking the answer");
        assert_eq!(step_view(&Value::Null, false), "Preparing the request");
        let check = json!({"step":"checking","round":0});
        assert_eq!(step_view(&check, true), "Checking the draft");
        let input = json!({"mode":"draft","kind":"mob","environment":"dev"});
        assert_eq!(scope_view(&input), "Draft · Mob · dev");
        assert_eq!(scope_view(&json!({"mode":"ask"})), "Ask");
    }

    #[test]
    fn a_staged_item_or_menu_links_to_its_editor() {
        let item = json!({"kind":"item","key":"demo:sword"});
        let input = json!({"draft_id":"d1"});
        let output = json!({"entry_id":"e1"});
        let (route, label) = staged_editor(None, "staging", &input, &item, &output).unwrap();
        assert_eq!(label, "Open the staged item in the item editor");
        assert_eq!(
            route.to_string(),
            "/operations/kraken?environment=staging&screen=entry&entry=e1&draft=d1"
        );
        let menu = json!({"kind":"menu"});
        let (same, label) = staged_editor(None, "staging", &input, &menu, &output).unwrap();
        assert_eq!(same.to_string(), route.to_string());
        assert_eq!(label, "Open the staged menu in the entry editor");
        let mob = json!({"kind":"mob"});
        let (same, label) = staged_editor(None, "staging", &input, &mob, &output).unwrap();
        assert_eq!(same.to_string(), route.to_string());
        assert_eq!(label, "Open the staged mob in the entry editor");
        let other = json!({"kind":"npc"});
        assert!(staged_editor(None, "dev", &input, &other, &output).is_none());
    }

    fn planned(operation: &str) -> Value {
        json!({"operation":operation,"input":{"environment":"dev","name":"Blade"},
            "plan":{"plan_id":"pln_01J00000000000000000000000","approval_token":"t",
                "impact":{"changes":{}}}})
    }

    #[test]
    fn an_operate_plan_for_a_draft_ends_applied_without_staging() {
        // Operate mode may propose kraken.draft.create itself. Applying it is
        // the whole change: no stage call, no error, nothing left to review.
        let mut flow = Flow::default();
        let turn = json!({"mode":"operate","draft":null,
            "operation":{"operation":"kraken.draft.create","summary":"Open a draft"},
            "planned":planned("kraken.draft.create")});
        flow.turn(&turn);
        assert_eq!(flow.step(), Step::Change);
        assert_eq!(
            plan_view(flow.planned.as_ref().unwrap(), flow.step(), &Value::Null).step,
            "Change"
        );
        let next = flow.applied(&json!({"draft_id":"d1","edit_version":1}));
        assert_eq!(next, Next::Done(None));
        assert_eq!(flow, Flow::default());
        assert_eq!(applied_note(false), "Applied.");
    }

    #[test]
    fn a_draft_turn_opens_then_stages_then_ends() {
        let mut flow = Flow::default();
        let proposal = json!({"kind":"item","key":"demo:blade","name":"Blade","payload":{}});
        flow.turn(&json!({"mode":"draft","draft":proposal,
            "planned":planned("kraken.draft.create")}));
        assert_eq!(flow.step(), Step::Open);
        let Next::Stage(stage) = flow.applied(&json!({"draft_id":"d1","edit_version":3})) else {
            panic!("expected the stage step");
        };
        assert_eq!(stage["draft"], proposal);
        assert_eq!(stage["draft_id"], "d1");
        assert_eq!(stage["expected"], 3);
        assert!(flow.planned.is_none());
        flow.stage_planned(planned("kraken.draft.add"));
        assert_eq!(flow.step(), Step::Stage);
        assert_eq!(
            flow.applied(&json!({"entry_id":"e1"})),
            Next::Done(Some(proposal))
        );
        assert_eq!(flow, Flow::default());
        // A new turn without a plan clears a proposal left from before.
        flow.turn(&json!({"answer":"hi","draft":{"kind":"item"}}));
        assert_eq!(flow, Flow::default());
    }

    #[test]
    fn proposed_changes_keep_keys_out_of_every_display_copy() {
        let schema = json!({
            "$defs":{"Credential":{"properties":{"value":{"type":"string","writeOnly":true}}}},
            "properties":{"sources":{"type":"array","items":{"$ref":"#/$defs/Credential"}}}
        });
        let input =
            json!({"sources":[{"name":"test","value":"private"}],"nested":{"api_key":"private"}});
        let display = crate::console::public_copy(&input, &schema);
        assert_eq!(display, json!({"sources":[{"name":"test"}],"nested":{}}));
        let planned = json!({"input":input,"plan":{"impact":{"changes":input}}});
        let view = plan_view(&planned, Step::Change, &schema);
        assert!(!format!("{view:?}").contains("private"));
        assert_eq!(planned["input"]["sources"][0]["value"], "private");
    }

    #[test]
    fn the_review_hides_absent_values_and_uses_schema_titles() {
        let schema = json!({
            "type":"object",
            "properties":{
                "agent":{"anyOf":[{"$ref":"#/$defs/Agent"},{"type":"null"}]},
                "case_id":{"title":"Support case","type":"string"},
                "limits":{"$ref":"#/$defs/Limits"}
            },
            "$defs":{
                "Agent":{"type":"object","properties":{"handle":{"title":"Staff handle"}}},
                "Limits":{"type":"object","properties":{"token_budget":{"title":"Token budget"}}}
            }
        });
        let changes = json!({"agent":null,"case_id":"c1","note":null,"tags":[],"extra":{},
            "limits":{"token_budget":5000,"cost":null},"pages":[{"title":"Shop","rows":1}],
            "flags":["a",null,"b"],"public":false});
        let effects = fields(&changes, &schema);
        let text = format!("{effects:?}");
        assert!(!text.contains("null"), "{text}");
        assert!(!text.contains("Agent"), "{text}");
        assert!(effects.contains(&("Support case".into(), "c1".into())));
        assert!(effects.contains(&("Limits › Token budget".into(), "5000".into())));
        assert!(effects.contains(&("Pages 1 › Title".into(), "Shop".into())));
        assert!(effects.contains(&("Flags".into(), "a, b".into())));
        assert!(effects.contains(&("Public".into(), "no".into())));
        assert!(!text.contains("Tags") && !text.contains("Extra"), "{text}");
        let nested = json!({"agent":{"handle":"mod_1"}});
        assert_eq!(
            fields(&nested, &schema),
            [("Agent › Staff handle".to_string(), "mod_1".to_string())]
        );
    }

    #[test]
    fn only_a_refusal_means_the_role_lacks_the_assistant() {
        use atoll_types::{ApiError, ErrorCode};
        assert!(lacks_assistant(&ApiError::new(ErrorCode::Forbidden, "no")));
        assert!(!lacks_assistant(&ApiError::new(
            ErrorCode::Unavailable,
            "down"
        )));
    }

    #[test]
    fn tern_explains_server_starts_and_preserves_grant_names() {
        for (operation, changes) in [
            ("game.deploy", json!({"secrets":["database"]})),
            ("game.launch", json!({"secrets":["database"]})),
            ("game.rollback", json!({"secrets":["database"]})),
            ("group.scale", json!({"actions":[{"action":"start"}]})),
            (
                "group.rollout.begin",
                json!({"rollout":{"status":"running"}}),
            ),
            (
                "group.rollout.advance",
                json!({"steps":[{"restart":{"generation":2}}]}),
            ),
        ] {
            let planned = json!({"operation":operation,"plan":{"impact":{"changes":changes}}});
            let view = plan_view(&planned, Step::Change, &Value::Null);
            assert!(
                view.warnings
                    .iter()
                    .any(|w| w.contains("starts or replaces a server") && w.contains("secrets"))
            );
            if operation.starts_with("game.") {
                assert!(view.effects.iter().any(|(_, v)| v == "database"));
            }
        }
        let drain = json!({"operation":"group.scale", "plan":{"impact":{"changes":{"actions":[{"action":"drain"}]}}}});
        assert!(
            plan_view(&drain, Step::Change, &Value::Null)
                .warnings
                .is_empty()
        );
    }

    #[test]
    fn plans_and_turns_map_to_the_panel() {
        let planned = json!({"operation":"kraken.draft.create","input":{},
            "plan":{"plan_id":"pln_01J00000000000000000000000","expires_at":"2026-12-21T12:00:00Z",
                "approval_token":"secret-token",
                "impact":{"changes":{"environment":"dev","name":"Blade"},"warnings":["w"],"approvals":[]}}});
        let view = plan_view(&planned, Step::Open, &Value::Null);
        assert_eq!(view.step, "Open draft");
        assert!(view.effects.contains(&("Environment".into(), "dev".into())));
        // The approval token is never rendered.
        assert!(!format!("{view:?}").contains("secret-token"));
        let turn = json!({"draft":{"kind":"mob","key":"demo:wolf","name":"Wolf","payload":{"stats":{}},
            "assumptions":["a"],"questions":["q"]}});
        let AssistantReply::Draft(draft) = reply_view(&turn) else {
            panic!("expected a draft");
        };
        assert_eq!(draft.key, "demo:wolf");
        assert_eq!(draft.questions, ["q"]);
        let status = json!({"provider":{"kind":"local","endpoint":"http://127.0.0.1:1/v1","model":"m"},
            "usage":{"tokens_used":5,"uncertain_micros":0},"limits":{"token_budget":10},
            "remaining_cost_micros":0});
        assert_eq!(usage_view(&status).unwrap().tokens_used, 5);
        assert!(usage_view(&json!({"provider":null})).is_none());
    }
}
