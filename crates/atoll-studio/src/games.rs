//! Make a game: choose a template, fill its form, let bots test it, then
//! deploy, publish or open it to players. Every change shows its plan first.

mod form;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, OperationDescriptor, Plan};
use atoll_ui::{
    Alert, AlertTone, Button, ButtonVariant, Card, Choice, DataTable, EmptyKind, EmptyState,
    KeyValue, Modal, ModalKind, ReadState, Select, Spinner, TableCell, TableColumn, TableRow, Tag,
    TagTone, TextField, TextKind,
};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Route,
    instances::{Same, read},
    live, maps,
    workspace::Session,
};
use form::{Form, Kind, Problem, Template};

const SCAFFOLD: &str = "game.scaffold";
const TEST: &str = "game.test";
const LAUNCH: &str = "game.launch";

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    ["game.list", "game.get", "game.template.list"]
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

impl Route {
    pub(super) fn games(id: Option<NetworkId>, game: Option<String>) -> Self {
        Self::Games {
            network: id.map(|id| id.to_string()),
            game,
        }
    }
}

#[derive(Clone, Deserialize, PartialEq)]
struct Row {
    key: String,
    name: String,
    template: String,
    tested: Option<bool>,
    published: bool,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Entry {
    key: String,
    id: String,
    schema: String,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Build {
    component: String,
    revision: u64,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Server {
    instance: String,
    phase: String,
    revision: u64,
    component: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Deployment {
    group_id: GroupId,
    environment: String,
    state: String,
    revision: u64,
    release_id: Option<String>,
    host: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Game {
    key: String,
    name: String,
    template: String,
    values: Value,
    seed: u64,
    entries: Vec<Entry>,
    component: String,
    pushed: bool,
    draft_id: Option<String>,
    problems: Vec<Problem>,
    releasable: bool,
    blocked_by: Option<String>,
    builds: Vec<Build>,
    servers: Vec<Server>,
    release_id: Option<String>,
    development: Option<Deployment>,
    live: Option<Deployment>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Level {
    level: String,
    passed: bool,
    detail: String,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Report {
    suite: String,
    levels: Vec<Level>,
    limit: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Moment {
    part: String,
    tick: u64,
    kind: String,
    text: String,
}

#[derive(Clone, Deserialize, PartialEq)]
struct Tested {
    report: Report,
    passed: bool,
    timeline: Vec<Moment>,
}

/// Everything the page shows, read together.
#[derive(Clone, PartialEq)]
struct Page {
    templates: Vec<Template>,
    games: Vec<Row>,
    game: Option<Game>,
    tested: Option<Tested>,
    /// Why the newest report cannot be shown.
    unread: Option<String>,
}

async fn load(client: &atoll_client::Client, key: Option<&str>) -> Result<Page, ApiError> {
    let templates = read(client, "game.template.list", &json!({})).await?;
    let games = read(client, "game.list", &json!({})).await?;
    let (mut game, mut tested, mut unread) = (None, None, None);
    if let Some(key) = key {
        let input = json!({"key": key});
        game = Some(read::<Game>(client, "game.get", &input).await?);
        match read(client, "game.report", &input).await {
            Ok(report) => tested = Some(report),
            // The game has no report yet.
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => unread = Some(error.message),
        }
    }
    Ok(Page {
        templates,
        games,
        game,
        tested,
        unread,
    })
}

#[component]
pub(super) fn GamesScreen(game: Option<String>) -> Element {
    let session = use_context::<Session>();
    if session.network.is_none() {
        return rsx! {
            EmptyState { title: "Choose a network", kind: EmptyKind::FirstUse,
                guidance: "Select a network to make a game for it.",
                action: rsx! { Button { label: "Choose network", on_press: session.switch_network } } }
        };
    }
    if !available(&session.catalog.read()) {
        return rsx! {
            EmptyState { title: "Games", kind: EmptyKind::MissingAccess,
                guidance: "Ask an administrator for access to content." }
        };
    }
    // A plan belongs to one network, even if another has the same game key.
    let key = format!(
        "{}/{}",
        session.scope().network,
        game.as_deref().unwrap_or_default()
    );
    rsx! { for game in [game] { Workbench { key: "{key}", game } } }
}

#[component]
fn Workbench(game: Option<String>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let nav = use_navigator();
    let mut generation = use_signal(|| 0u64);
    let notice = use_signal(|| None::<Notice>);
    let selected = game.clone();
    let page = use_resource(move || {
        let selected = selected.clone();
        async move {
            let generation = generation();
            (generation, load(&client(), selected.as_deref()).await)
        }
    });
    let current = page.read().clone();
    match current {
        None => rsx! { Spinner { label: "Loading games" } },
        Some((_, Err(error))) => rsx! {
            Alert { title: "Games unavailable", tone: AlertTone::Warning, body: error.message }
        },
        Some((loaded, Ok(page))) => rsx! {
            div { class: "ui-stack",
                Gallery { games: page.games.clone(), selected: game.clone() }
                for loaded in [loaded] {
                    Editor { key: "{loaded}", page: page.clone(), notice,
                        on_changed: {
                            let game = game.clone();
                            move |key: String| {
                                if game.as_ref() == Some(&key) {
                                    generation += 1;
                                } else {
                                    nav.push(Route::games(session.network, Some(key)));
                                }
                            }
                        }
                    }
                }
            }
        },
    }
}

fn column(label: &str) -> TableColumn {
    TableColumn {
        label: label.into(),
        numeric: false,
        secondary: false,
    }
}

#[component]
fn Gallery(games: Vec<Row>, selected: Option<String>) -> Element {
    let network = use_context::<Session>().network;
    let rows: Vec<_> = games
        .into_iter()
        .map(|row| TableRow {
            href: Route::games(network, Some(row.key.clone())).to_string(),
            selected: selected.as_ref() == Some(&row.key),
            cells: vec![
                TableCell::Text(row.template),
                TableCell::Text(
                    match row.tested {
                        None => "Not tested",
                        Some(true) => "Passed",
                        Some(false) => "Failed",
                    }
                    .into(),
                ),
                TableCell::Text(if row.published { "Yes" } else { "No" }.into()),
            ],
            id: row.key,
            label: row.name,
            actions: Vec::new(),
        })
        .collect();
    let any = !rows.is_empty();
    rsx! {
        if any {
            DataTable { id: "games", title: "Games", primary: "Game", shell_links: true,
                columns: vec![column("Template"), column("Last test"), column("Published")],
                rows: ReadState::Ready(rows), on_intent: |_| {} }
        }
        if selected.is_some() {
            div { class: "ui-row",
                Button { id: "game-new", label: "Make another game", variant: ButtonVariant::Secondary,
                    href: Route::games(network, None).to_string(), shell_link: true }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Notice {
    Done(String),
    Failed(String),
}

fn refusal(error: ApiError) -> Notice {
    match error.guidance() {
        Some(next) => Notice::Failed(format!("{} · {next}", error.message)),
        None => Notice::Failed(error.message),
    }
}

/// A planned change that waits for the person.
#[derive(Clone)]
struct Review {
    operation: &'static str,
    title: &'static str,
    input: Value,
    plan: Plan,
}

/// Keep the progress label on the button that started the request.
type Pending = (&'static str, &'static str);

fn progress(pending: Option<Pending>, operation: &str) -> Option<String> {
    pending
        .filter(|(name, _)| *name == operation)
        .map(|(_, label)| label.to_owned())
}

/// The parts of a plan a person decides on, one line each.
fn lines(changes: &Value) -> Vec<String> {
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => "none".into(),
        other => other.to_string(),
    };
    let mut lines = Vec::new();
    for (name, value) in changes.as_object().into_iter().flatten() {
        match value {
            // The manifest is for machines. Its digest stands for it.
            _ if name == "manifest" => {}
            Value::Bool(on) if name == "dynamic_light" => lines.push(
                if *on {
                    "Arena uses the map’s light"
                } else {
                    "Arena stays bright"
                }
                .into(),
            ),
            Value::Array(rows) => {
                lines.extend(rows.iter().map(|row| format!("{name}: {}", text(row))))
            }
            Value::Object(fields) if fields.contains_key("after") => lines.push(format!(
                "{name}: {} → {}",
                text(&fields["before"]),
                text(&fields["after"])
            )),
            value => lines.push(format!("{name}: {}", text(value))),
        }
    }
    lines
}

/// Show the server's frozen release and destination, even when the editor
/// already contains changes for a later release.
#[component]
fn LaunchReview(
    network: String,
    plan: Same<Plan>,
    connected: bool,
    permitted: bool,
    on_confirm: EventHandler<()>,
    on_dismiss: EventHandler<()>,
) -> Element {
    let plan = plan.0;
    let impact = plan.impact;
    let mut items = vec![("Network".to_owned(), network)];
    items.extend(crate::assistant::fields(&impact.changes, &Value::Null));
    let actions = rsx! {
        Button { id: "game-apply", label: "Open to players", variant: ButtonVariant::Primary,
            disabled: !connected || !permitted, on_press: on_confirm }
    };
    rsx! {
        Modal { id: "game-review", title: "Open to players?", kind: ModalKind::Confirmation,
            actions, on_dismiss,
            div { class: "ui-stack",
                if !permitted {
                    p { role: "alert", "You no longer have permission to open this game." }
                } else if !connected {
                    p { role: "alert", "Reconnect before confirming." }
                }
                p { "The published release opens to players. Matches in progress finish on their current server." }
                for grant in &impact.approvals {
                    p { "Requires confirmation with " code { "{grant}" } }
                }
                for warning in &impact.warnings {
                    Alert { title: "Review before opening", tone: AlertTone::Warning, body: warning.clone() }
                }
                if impact.changes["secrets"].as_array().is_some_and(Vec::is_empty) {
                    p { "This launch grants no service secrets. To grant them, use game.launch in Operations." }
                }
                KeyValue { compact_terms: true, items }
                for way in &impact.recovery { p { class: "ui-caption", "{way}" } }
                p { class: "ui-caption", "Plan expires {plan.expires_at}" }
            }
        }
    }
}

#[component]
fn Editor(page: Page, notice: Signal<Option<Notice>>, on_changed: EventHandler<String>) -> Element {
    let session = use_context::<Session>();
    let client = session.client;
    let mut notice = notice;
    let Page {
        templates,
        game,
        tested,
        unread,
        ..
    } = page;
    let mut form = use_signal({
        let (templates, game) = (templates.clone(), game.clone());
        move || match &game {
            Some(game) => Form::saved(
                &game.template,
                &game.key,
                &game.name,
                game.seed,
                game.values.clone(),
            ),
            None => Form::new(templates.first()),
        }
    });
    let mut problems = use_signal(Vec::<Problem>::new);
    let mut busy = use_signal(|| None::<Pending>);
    let mut review = use_signal(|| None::<Review>);
    let known = game.as_ref().map(|game| game.key.clone());
    let plan = use_callback(
        move |(operation, title, input): (&'static str, &'static str, Value)| {
            if busy().is_some() || review.read().is_some() {
                return;
            }
            busy.set(Some((operation, "Checking")));
            notice.set(None);
            problems.set(Vec::new());
            spawn(async move {
                let result = client().plan(operation, &input).await;
                busy.set(None);
                match result {
                    Ok(plan) => review.set(Some(Review {
                        operation,
                        title,
                        input,
                        plan,
                    })),
                    Err(error) => {
                        problems.set(form::problems(&error));
                        notice.set(Some(refusal(error)));
                    }
                }
            });
        },
    );
    let confirm = move |()| {
        let Some(Review {
            operation,
            input,
            plan,
            ..
        }) = review.take()
        else {
            return;
        };
        busy.set(Some((
            operation,
            if operation == TEST {
                "Bots are playing"
            } else {
                "Applying"
            },
        )));
        spawn(async move {
            let result = client()
                .confirm(&plan.digest)
                .apply::<Value>(operation, &input, plan.plan_id, None)
                .await;
            let done = match result {
                Ok(answer) if operation == TEST => finished(&client(), answer.output).await,
                Ok(answer) => Ok(match operation {
                    "game.publish" if answer.output["release_id"].is_null() => {
                        "Submitted. A reviewer has to approve it in Kraken CMS.".into()
                    }
                    LAUNCH => match answer.output["group_id"].as_str() {
                        Some(id) => {
                            format!("Launch requested. Use {id} as the group ID for a lobby route.")
                        }
                        None => "Launch requested.".into(),
                    },
                    _ => "Done.".into(),
                }),
                Err(error) => Err(error),
            };
            busy.set(None);
            match done {
                Ok(text) => {
                    notice.set(Some(Notice::Done(text)));
                    on_changed.call(input["key"].as_str().unwrap_or_default().to_owned());
                }
                Err(error) => notice.set(Some(refusal(error))),
            }
        });
    };
    let save = move |()| {
        let built = form.read().input();
        match built {
            Ok(input) => plan.call((SCAFFOLD, "Write these entries", input)),
            Err(found) => {
                problems.set(found);
                notice.set(Some(Notice::Failed(
                    "Some fields need another value".into(),
                )));
            }
        }
    };
    let blocked = busy().is_some() || review.read().is_some();
    let current = form.read().clone();
    let template = templates
        .iter()
        .find(|t| t.template == current.template)
        .cloned();
    let choices: Vec<Choice> = templates
        .iter()
        .map(|t| Choice::new(t.template.clone(), t.title.clone()))
        .collect();
    let existing = known.is_some();
    let all = templates.clone();
    rsx! {
        div { class: "ui-stack",
            match notice() {
                Some(Notice::Done(text)) => rsx! { Alert { title: text, tone: AlertTone::Success, body: "" } },
                Some(Notice::Failed(text)) => rsx! { Alert { title: "Not done", tone: AlertTone::Danger, body: text } },
                None => rsx! {},
            }
            Problems { problems: problems(), form: current.clone() }
            if let Some(Review { operation, title, plan, .. }) = review() {
                if operation == LAUNCH {
                    LaunchReview { network: session.scope().network, plan: Same(plan),
                        connected: session.connected(),
                        permitted: session.catalog.read().iter().any(|op| op.name == LAUNCH),
                        on_confirm: confirm, on_dismiss: move |_| review.set(None) }
                } else {
                    Card { title,
                        div { id: "game-review", class: "ui-stack", role: "note",
                            ul { for line in lines(&plan.impact.changes) { li { "{line}" } } }
                            for warning in &plan.impact.warnings { p { strong { "{warning}" } } }
                            for way in &plan.impact.recovery { p { class: "ui-caption", "{way}" } }
                            p { class: "ui-caption", "Nothing changes until you apply." }
                        }
                        div { class: "ui-row",
                            Button { id: "game-apply", label: "Apply", variant: ButtonVariant::Primary, on_press: confirm }
                            Button { id: "game-cancel", label: "Cancel", variant: ButtonVariant::Ghost,
                                on_press: move |_| review.set(None) }
                        }
                    }
                }
            }
            if let Some(game) = &game {
                if let Some(why) = unread {
                    Alert { title: "Last test unavailable", tone: AlertTone::Warning, body: why }
                }
                Lifecycle { game: game.clone(), tested: tested.clone(), blocked, pending: busy(), plan }
            }
            Card { title: if existing { "Change the game" } else { "New game" },
                div { class: "ui-stack",
                    if !existing {
                        Select { id: "game-kind", label: "Template", value: current.template.clone(), options: choices,
                            on_select: move |name: String| {
                                problems.set(Vec::new());
                                let next = Form::new(all.iter().find(|t| t.template == name));
                                form.write().switch(next);
                            }
                        }
                        TextField { id: "game-key", label: "Key", value: current.key.clone(), required: true,
                            hint: "Lowercase letters, digits, - and _. It stays the same for the life of the game.".to_string(),
                            error: form::error_at(&problems.read(), "/key"),
                            on_edit: move |value| form.write().key = value }
                    }
                    if let Some(template) = &template { p { class: "ui-caption", "{template.summary}" } }
                    TextField { id: "game-name", label: "Name", value: current.name.clone(), required: true,
                        error: form::error_at(&problems.read(), "/name"),
                        on_edit: move |value| form.write().name = value }
                    Select { id: "game-light-kind", label: "Light",
                        value: if current.dynamic_light() { "map" } else { "bright" },
                        options: vec![Choice::new("bright", "Always bright"), Choice::new("map", "As on the map")],
                        hint: "This sets the light on Arena. Dev uses the map’s light. Matches without stored terrain are always bright.".to_string(),
                        on_select: move |value: String| form.write().set_dynamic_light(value == "map"),
                    }
                    for section in current.sections(template.as_ref()) {
                        fieldset { key: "{section.title}", class: "ui-fieldset",
                            legend { "{section.title}" }
                            div { class: "studio-metrics",
                                for field in section.fields {
                                    TextField { key: "{field.path}", id: form::control(&field.path), label: field.label.clone(),
                                        kind: if field.kind == Kind::Number { TextKind::Number } else { TextKind::Text },
                                        value: field.value.clone(), hint: field.hint.clone(),
                                        error: form::error_at(&problems.read(), &field.path),
                                        on_edit: {
                                            let path = field.path.clone();
                                            move |value: String| form.write().set(&path, value)
                                        }
                                    }
                                }
                            }
                            if let Some(list) = section.list {
                                div { class: "ui-row",
                                    Button { id: "game-add-{list}", label: form::list_label(&list, true), variant: ButtonVariant::Secondary,
                                        on_press: { let list = list.clone(); move |()| form.write().add(&list) } }
                                    Button { id: "game-remove-{list}", label: form::list_label(&list, false), variant: ButtonVariant::Ghost,
                                        on_press: { let list = list.clone(); move |()| form.write().remove(&list) } }
                                }
                            }
                        }
                    }
                    p { class: "ui-caption",
                        "Positions are blocks: X, Y, Z. "
                        Link { to: Route::maps(session.network), "Look at the generated map in the map browser." }
                    }
                    if existing {
                        p { class: "ui-caption", "Saving writes every entry from this form. It replaces edits made to single entries in Kraken CMS." }
                    }
                    div { class: "ui-row",
                        Button { id: "game-save", label: if existing { "Review changes" } else { "Review the new game" },
                            variant: ButtonVariant::Primary, disabled: blocked, on_press: save,
                            pending: progress(busy(), SCAFFOLD) }
                    }
                }
            }
        }
    }
}

/// Wait for the bots. The report itself is read with the page.
async fn finished(client: &atoll_client::Client, job: Value) -> Result<String, ApiError> {
    loop {
        let state: Value = read(client, "job.get", &job).await?;
        match state["state"].as_str() {
            Some("queued" | "running") => live::wait(1_000).await,
            Some("committed") => return Ok("The test has finished.".into()),
            _ => {
                return Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "The test stopped without a report. Start it again.",
                ));
            }
        }
    }
}

/// Every problem with a control that jumps to its field.
#[component]
fn Problems(problems: Vec<Problem>, form: Form) -> Element {
    if problems.is_empty() {
        return rsx! {};
    }
    rsx! {
        Card { title: "Fields to repair",
            ul { id: "game-problems",
                for (index, problem) in problems.into_iter().enumerate() {
                    li { key: "{index}",
                        div { class: "ui-row",
                            Button { id: "game-problem-{index}", label: problem.path.clone(), variant: ButtonVariant::Quiet,
                                on_press: {
                                    let target = form.target(&problem.path);
                                    move |()| maps::focus(&target)
                                } }
                            span { "{problem.message}" }
                        }
                    }
                }
            }
        }
    }
}

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

fn deployment(title: &str, place: Option<&Deployment>, network: Option<NetworkId>) -> Element {
    let Some(place) = place else {
        return rsx! { section { h4 { "{title}" } p { class: "ui-caption", "No group yet." } } };
    };
    let mut items = vec![
        ("State".to_owned(), place.state.replace('_', " ")),
        ("Environment".into(), place.environment.clone()),
        ("Group ID".into(), place.group_id.to_string()),
        ("Revision".into(), place.revision.to_string()),
        (
            "Content release".into(),
            place.release_id.clone().unwrap_or_else(|| "None".into()),
        ),
    ];
    if let Some(host) = &place.host {
        items.push(("Waiting room".into(), host.clone()));
    }
    rsx! {
        section { class: "ui-stack",
            h4 { "{title}" }
            KeyValue { compact_terms: true, items }
            div { class: "ui-row",
                Button { label: "View {title} group", variant: ButtonVariant::Quiet,
                    href: Route::group(network, place.group_id).to_string(), shell_link: true }
            }
        }
    }
}

#[component]
fn Lifecycle(
    game: Game,
    tested: Option<Tested>,
    blocked: bool,
    pending: Option<Pending>,
    plan: Callback<(&'static str, &'static str, Value)>,
) -> Element {
    let session = use_context::<Session>();
    let input = json!({"key": game.key});
    let step = |operation: &'static str, title: &'static str| {
        let input = input.clone();
        move |()| plan.call((operation, title, input.clone()))
    };
    let offered = |name: &str| session.catalog.read().iter().any(|op| op.name == name);
    let entry = |problem: &Problem| {
        let entry = game
            .entries
            .iter()
            .find(|entry| Some(&entry.key) == problem.entry.as_ref())?;
        Some(Route::Kraken {
            network: session.network.map(|id| id.to_string()),
            environment: None,
            screen: Some("entry".into()),
            schema: Some(entry.schema.clone()),
            version: Some("1".into()),
            entry: Some(entry.id.clone()),
            draft: game.draft_id.clone(),
        })
    };
    rsx! {
        Card { title: game.name.clone(),
            div { class: "ui-stack",
                p { class: "ui-caption",
                    "Development build {short(&game.component)}"
                    if game.pushed { ", pushed by an author" } else { ", from the template" }
                    if game.draft_id.is_some() { " · unpublished changes" }
                }
                if let Some(release) = &game.release_id {
                    p { "Latest publication " code { "{release}" } }
                }
                if !game.problems.is_empty() {
                    ul { id: "game-entry-problems",
                        for (index, problem) in game.problems.iter().enumerate() {
                            li { key: "{index}",
                                if let Some(to) = entry(problem) {
                                    Link { to, "{problem.entry.clone().unwrap_or_default()}" }
                                }
                                " {problem.path}: {problem.message}"
                            }
                        }
                    }
                }
                if let Some(why) = &game.blocked_by { p { id: "game-blocked", "Before publishing · {why}." } }
                div { class: "ui-row",
                    if offered(TEST) {
                        Button { id: "game-test", label: "Test with bots", variant: ButtonVariant::Primary, disabled: blocked,
                            pending: progress(pending, TEST), on_press: step(TEST, "Test with bots") }
                    }
                    if offered("game.deploy") {
                        Button { id: "game-deploy", label: "Deploy to development", variant: ButtonVariant::Secondary,
                            pending: progress(pending, "game.deploy"),
                            disabled: blocked, on_press: step("game.deploy", "Deploy to development") }
                    }
                    if offered("game.rollback") {
                        Button { id: "game-rollback", label: "Roll back development", variant: ButtonVariant::Secondary,
                            pending: progress(pending, "game.rollback"),
                            disabled: blocked || game.builds.len() < 2, on_press: step("game.rollback", "Roll back development") }
                    }
                    if offered("game.publish") {
                        Button { id: "game-publish", label: "Publish", variant: ButtonVariant::Secondary,
                            pending: progress(pending, "game.publish"),
                            disabled: blocked || !game.releasable || game.draft_id.is_none(),
                            on_press: step("game.publish", "Publish the game") }
                    }
                    if offered(LAUNCH) {
                        Button { id: "game-launch", label: "Open to players", variant: ButtonVariant::Secondary,
                            pending: progress(pending, LAUNCH), described_by: "game-launch-hint",
                            disabled: blocked || game.release_id.is_none(), on_press: step(LAUNCH, "Open to players") }
                    }
                }
                if offered(LAUNCH) {
                    p { id: "game-launch-hint", class: "ui-caption",
                        if game.release_id.is_none() {
                            "Publish a tested game before opening it to players."
                        } else {
                            "Open to players skips withdrawn releases. The plan warns you if the game is still on trial. Draft changes stay private."
                        }
                    }
                }
                if offered("group.get") && offered("instance.list") {
                    div { class: "studio-metrics",
                        {deployment("Development", game.development.as_ref(), session.network)}
                        {deployment("Live", game.live.as_ref(), session.network)}
                    }
                }
                if !game.servers.is_empty() {
                    h4 { "Development servers" }
                    ul { id: "game-servers",
                        for server in &game.servers {
                            li { key: "{server.instance}",
                                "Server {server.instance}: {server.phase}, revision {server.revision}, build "
                                {server.component.as_deref().map_or_else(|| "unknown".into(), short)}
                            }
                        }
                    }
                }
            }
        }
        if let Some(tested) = tested { Outcome { tested } }
    }
}

#[component]
fn Outcome(tested: Tested) -> Element {
    rsx! {
        Card { title: if tested.passed { "Last test passed" } else { "Last test failed" },
            div { class: "ui-stack",
                ol { id: "game-levels",
                    for level in &tested.report.levels {
                        li { key: "{level.level}",
                            div { class: "ui-row",
                                Tag { label: if level.passed { "Passed" } else { "Failed" },
                                    tone: if level.passed { TagTone::Green } else { TagTone::Red } }
                                strong { "{level.level}" }
                                span { "{level.detail}" }
                            }
                        }
                    }
                }
                if tested.report.suite == "author" {
                    p { "The author of the component wrote this suite. It proves only what they chose to ask." }
                }
                if let Some(limit) = &tested.report.limit { p { "Ended by a limit: {limit}" } }
            }
        }
        if !tested.timeline.is_empty() {
            Card { title: "Transitions and effects",
                ol { id: "game-timeline", class: "studio-events",
                    for (index, moment) in tested.timeline.iter().enumerate() {
                        li { key: "{index}", "{moment.part}, tick {moment.tick} · {moment.kind}: {moment.text}" }
                    }
                }
            }
        }
    }
}
