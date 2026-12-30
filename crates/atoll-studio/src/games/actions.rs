//! Every write travels through a server plan. Confirmation always applies
//! that exact input with its digest, even if a newer screen has since loaded.
use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, Plan};
use atoll_ui::{Button, ButtonVariant, Scope, page::Details};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    allowed,
    bots::{self, TEST},
    chain::{Chains, LAUNCH, PUBLISH, SAVE as MAKE},
    changes,
    form::{self, Problem, Template},
    model::Game,
    play,
    publication::{Publication, WHOLE_DRAFT},
    read_message,
};
use crate::{
    Route,
    confirm::{Ask, Confirm, Failed, asks},
    instances::read,
    live,
    workspace::Session,
};

const CLOSE: &str = "queue.settings.set";

#[derive(Clone)]
pub(super) enum Change {
    Make {
        input: Value,
        minimum: u32,
    },
    Save {
        input: Value,
        base: Box<Game>,
        template: Box<Template>,
    },
    Test,
    Publish,
    Launch {
        release: Option<String>,
        minimum: Option<u32>,
    },
    Close {
        group: GroupId,
        host: String,
    },
    Deploy,
    Rollback(u64),
}

impl Change {
    fn operation(&self) -> &'static str {
        match self {
            Self::Make { .. } | Self::Save { .. } => MAKE,
            Self::Test => TEST,
            Self::Publish => PUBLISH,
            Self::Launch { .. } => LAUNCH,
            Self::Close { .. } => CLOSE,
            Self::Deploy => "game.deploy",
            Self::Rollback(_) => "game.rollback",
        }
    }

    fn verb(&self) -> &'static str {
        match self {
            Self::Make { .. } => "Make the game",
            Self::Save { .. } => "Save rules",
            Self::Test => "Test with bots",
            Self::Publish => "Publish",
            Self::Launch { .. } => "Open to players",
            Self::Close { .. } => "Close for players",
            Self::Deploy => "Try it yourself",
            Self::Rollback(_) => "Use this build",
        }
    }

    /// Nobody but the person notices these, so an ordinary plan needs no
    /// question. `confirm` lists what ordinary means for each of them.
    fn ask(&self) -> Ask {
        match self {
            Self::Make { .. }
            | Self::Save { .. }
            | Self::Test
            | Self::Deploy
            | Self::Rollback(_) => Ask::IfNeeded(self.operation()),
            Self::Publish | Self::Launch { .. } | Self::Close { .. } => Ask::Always,
        }
    }

    fn message(&self, output: &Value) -> &'static str {
        match self {
            Self::Make { .. } => "Game made.",
            Self::Save { .. } => "Rules saved. Players don’t see them yet.",
            Self::Test => "The bots have started.",
            Self::Publish if output["release_id"].is_null() => {
                "Sent for review. A reviewer needs to approve this version in Content."
            }
            Self::Publish => "Version published.",
            Self::Launch { .. } => "The waiting room is open.",
            Self::Close { .. } => "Closed for players. No one was disconnected.",
            Self::Deploy => "Starting your private copy. Its address will be under Versions.",
            Self::Rollback(_) => "Switching your private copy to the chosen build.",
        }
    }
}

#[derive(Clone)]
struct Review {
    change: Change,
    input: Value,
    plan: Plan,
    auto_test: bool,
    name: String,
    publication: Option<Publication>,
    /// Changes made in Content that this would replace.
    replaced: Vec<String>,
}

/// The command works for everybody. A name below `localhost` never leaves
/// the computer that somebody types it on.
pub(super) fn way_in(key: &str, host: &str) -> String {
    let sentence = play::sentence(key, host);
    if host.ends_with(".localhost") {
        format!("{sentence} The address only works on this computer.")
    } else {
        sentence
    }
}

pub(super) fn launch_sentences(changes: &Value, selected: bool) -> Vec<String> {
    let room = &changes["room"];
    let version = if selected {
        "the selected published version"
    } else {
        "the latest published version"
    };
    let mut open = format!("Open {version} to players.");
    if let (Some(key), Some(host)) = (changes["game"].as_str(), room["host"].as_str()) {
        open = format!("{open} {}", way_in(key, host));
    }
    let mut lines = vec![
        open,
        format!(
            "Players needed to start: {}. Places per round: {}.",
            room["minimum"], room["capacity"]
        ),
        "Games in progress finish on their current server. Unpublished changes stay private."
            .into(),
    ];
    if changes["previous_room"].is_object() && changes["previous_room"] != *room {
        lines.push(
            "The address or waiting room settings will change. Check them before opening.".into(),
        );
    }
    if changes["secrets"].as_array().is_some_and(Vec::is_empty)
        && changes["requested_secrets"]
            .as_array()
            .is_some_and(|s| !s.is_empty())
    {
        lines.push("This grants no service secrets. If the game needs them, open it from the developer console.".into());
    }
    lines
}

impl Review {
    fn ask(&self) -> Ask {
        if self.replaced.is_empty() {
            self.change.ask()
        } else {
            Ask::Always
        }
    }

    /// Whether the plan goes ahead without a dialog.
    fn quiet(&self) -> bool {
        matches!(self.ask(), Ask::IfNeeded(operation) if !asks(operation, &self.plan))
    }

    fn sentences(&self) -> Vec<String> {
        let changes = &self.plan.impact.changes;
        let name = self.input["name"].as_str().unwrap_or_default();
        match &self.change {
            Change::Make {minimum, ..} => {
                let places=form::places(&self.input["values"]);
                let mut lines = vec![
                    if self.input["map"].is_object() {
                        format!("Atoll will make {name} with a copy of the saved map. Players can’t join yet.")
                    } else {
                        format!("Atoll will make {name} and its map. Players can’t join yet.")
                    },
                    format!("Places per round: {places}. The countdown can start with {minimum} when you open the game."),
                ];
                if self.auto_test {
                    lines.push("Bots will play the first test privately. This can take a few minutes on one server.".into());
                }
                lines
            }
            Change::Save {..} => {
                let mut lines = vec![format!("Save the rules for {name}. Players keep the published version.")];
                if self.input["map"].is_object() {
                    lines.push("The game will use a copy of the selected version. The original map stays as it is.".into());
                } else if self.input["map"] == "template" {
                    lines.push("The template will build the map again.".into());
                }
                if !self.replaced.is_empty() {
                    lines.push(format!("This replaces changes made in Content: {}.", self.replaced.join(", ")));
                }
                lines
            }
            Change::Test => vec!["Bots will play on a server of their own for a few minutes. Their scores and rewards won’t count.".into()],
            Change::Publish => self.publication.as_ref().map(Publication::sentences).unwrap_or_default(),
            Change::Launch {release,..} => launch_sentences(changes, release.is_some()),
            Change::Close {host,..} => vec![
                format!("Close the waiting room named {host}. No new players can join."),
                "No one will be disconnected. The room can close only after the queue clears and rounds finish.".into(),
                "The server stays available. Check the address and room settings when you reopen.".into(),
            ],
            Change::Deploy => {
                let mut lines = vec![if changes["component"]["before"].is_null() {
                    "Start your private copy. Only your team should get its address.".into()
                } else {
                    "Replace the build of your private copy.".into()
                }, "These rounds stay separate from player results and pay no rewards.".into()];
                if let Some(host) = changes["add_room"]["host"].as_str() {
                    lines.push(format!("Its address will be {host}. You find it under Versions."));
                }
                lines
            }
            Change::Rollback(n) => vec![format!("Use build {n} for your private copy. This won’t change the version open to players.")],
        }
    }
}

fn opened(name: &str, output: &Value) -> String {
    if output["blocked"]
        .as_array()
        .is_some_and(|reasons| !reasons.is_empty())
    {
        format!("The waiting room for {name} is open. Check the server before players can start.")
    } else {
        format!("{name} is open to players.")
    }
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

/// Removing admission leaves other room policies and the server's own scaling
/// settings intact. The server rejects the edit while a round still needs it.
fn close_input(
    network: NetworkId,
    group: GroupId,
    host: &str,
    settings: Value,
) -> Result<Value, ApiError> {
    let mut policy = settings["policy"].clone();
    let rooms = policy["rooms"]
        .as_array_mut()
        .ok_or_else(|| conflict("Reload the waiting rooms before closing."))?;
    let at = rooms
        .iter()
        .position(|room| room["group"] == json!(group) && room["host"] == host)
        .ok_or_else(|| {
            conflict("The waiting room has changed. Check its address and try again.")
        })?;
    rooms.remove(at);
    Ok(json!({"network_id":network,"expected_revision":settings["revision"],"policy":policy}))
}

fn check_new(change: &Change, changes: &Value) -> Result<(), ApiError> {
    match change {
        Change::Make { .. } if changes["new"] != true => Err(conflict(
            "Someone already made a game with this key. Choose another key under More options.",
        )),
        Change::Save { .. } if changes["new"] != false => Err(conflict(
            "This game has been removed. Return to Games and reload the list.",
        )),
        _ => Ok(()),
    }
}

async fn prepare(
    session: Session,
    key: &str,
    name: String,
    change: Change,
) -> Result<Review, ApiError> {
    let client = (session.client)();
    let mut input = json!({"key":key});
    match &change {
        Change::Make { input: values, .. } | Change::Save { input: values, .. } => {
            input = values.clone()
        }
        Change::Launch { release, minimum } => {
            if let Some(id) = release {
                input["release"] = json!(id);
            }
            if let Some(players) = minimum {
                input["room"] = json!({"minimum":players});
            }
        }
        Change::Rollback(revision) => input["revision"] = json!(revision),
        Change::Close { group, host } => {
            let network = session
                .network
                .ok_or_else(|| conflict("Choose the network again."))?;
            let settings = read(
                &client,
                "queue.settings.get",
                &json!({"network_id":network}),
            )
            .await?;
            input = close_input(network, *group, host, settings)?;
        }
        _ => {}
    }
    let plan = client.plan(change.operation(), &input).await?;
    check_new(&change, &plan.impact.changes)?;
    // The plan catches races after planning. Check the original editor snapshot
    // too, so another author's save before planning cannot be silently replaced.
    let mut replaced = Vec::new();
    if let Change::Save { base, template, .. } = &change {
        let current: Game = read(&client, "game.get", &json!({"key":key})).await?;
        if current.form() != base.form()
            || current.draft_id != base.draft_id
            || current.candidate != base.candidate
        {
            return Err(conflict(
                "Someone changed this game while you were editing. Check the saved rules before trying again.",
            ));
        }
        replaced = changes::replaced(&client, &current, template).await?;
    }
    let auto_test = matches!(change, Change::Make { .. }) && allowed(session, TEST);
    let publication = if matches!(change, Change::Publish) {
        Some(Publication::load(&client, key, &plan.impact.changes).await?)
    } else {
        None
    };
    let name = input["name"].as_str().map_or(name, str::to_owned);
    Ok(Review {
        change,
        input,
        plan,
        auto_test,
        name,
        publication,
        replaced,
    })
}

/// Only a plan that a person saw carries their confirmation.
async fn apply(
    client: &Client,
    operation: &str,
    input: &Value,
    plan: &Plan,
    seen: bool,
) -> Result<Value, ApiError> {
    let mut client = client.clone();
    if seen {
        client = client.confirm(&plan.digest);
    }
    Ok(client
        .apply::<Value>(operation, input, plan.plan_id, None)
        .await?
        .output)
}

fn matches_creation(key: &str, written: &Value, changes: &Value) -> bool {
    let manifest = &written["manifest"];
    let candidate = &changes["candidate"];
    manifest["key"] == key
        && changes["game"] == key
        && ["world", "component", "seed"]
            .iter()
            .all(|&part| !candidate[part].is_null() && candidate[part] == manifest[part])
}

/// Start the test, or join the one that another tab already started.
async fn play(
    client: &Client,
    session: Session,
    key: &str,
    plan: &Plan,
) -> Result<Value, ApiError> {
    let game: Game = read(client, "game.get", &json!({"key":key})).await?;
    if let Some(job) = bots::start(client, session.network, &game, plan).await? {
        return Ok(job);
    }
    bots::running(client).await?.ok_or_else(|| {
        conflict("Bots are already playing this version. Its report appears here in a few minutes.")
    })
}

/// Only the reviewed creation can trigger this once. Opening a URL or
/// reloading an existing game must never start work on the server.
async fn first_test(session: Session, key: &str, written: &Value) -> Result<Value, ApiError> {
    let client = (session.client)();
    let input = json!({"key":key});
    let plan = client.plan(TEST, &input).await?;
    if !allowed(session, TEST)
        || !session.connected()
        || asks(TEST, &plan)
        || !matches_creation(key, written, &plan.impact.changes)
    {
        return Err(conflict(
            "Check the game and start the bot test when you’re ready.",
        ));
    }
    play(&client, session, key, &plan).await
}

#[derive(Clone, Default)]
struct Arrival {
    minimum: Option<u32>,
    job: Option<Value>,
    error: Option<ApiError>,
}

// A receipt may cross the route transition once, but not a network or sign-in.
// This is deliberately in memory, never in the URL or durable browser storage.
struct Handoff {
    session: Signal<Client>,
    network: Option<NetworkId>,
    key: String,
    arrival: Arrival,
}

static CREATED: GlobalSignal<Option<Handoff>> = Signal::global(|| None);

#[derive(Clone, Copy)]
pub(super) struct Actions {
    pub start: Callback<Change>,
    pub name: Signal<String>,
    pub pending: Signal<Option<&'static str>>,
    pub problems: Signal<Vec<Problem>>,
    pub error: Signal<Option<ApiError>>,
    pub notice: Signal<Option<String>>,
    pub minimum: Signal<Option<u32>>,
    pub changed: Signal<u64>,
    pub saved: Signal<u64>,
    pub stale: Signal<bool>,
    pub job: Signal<Option<Value>>,
    /// The game's update is running, on this page or since an earlier visit.
    running: Memo<bool>,
    /// A change that did not ask and failed, for its "Try again".
    retry: Signal<Refused>,
    review: Signal<Option<Review>>,
}

impl Actions {
    pub(super) fn busy(self) -> bool {
        self.occupied() || (self.running)() || self.job.read().is_some()
    }

    /// Another answer is on its way. Closing the game waits for nothing else.
    pub(super) fn occupied(self) -> bool {
        (self.stale)() || self.pending.read().is_some() || self.reviewing()
    }

    pub(super) fn reviewing(self) -> bool {
        self.review.read().is_some()
    }

    /// A dialog is open. Changes that need none keep their page in place.
    pub(super) fn asking(self) -> bool {
        self.review
            .read()
            .as_ref()
            .is_some_and(|review| !review.quiet())
    }

    /// The word on the button of a change that is on its way.
    pub(super) fn working(self) -> Option<String> {
        (self.pending)().map(str::to_string)
    }

    pub(super) fn clear(mut self) {
        self.error.set(None);
        self.notice.set(None);
        self.problems.set(vec![]);
    }

    /// A new name is saved together with the rules.
    pub(super) fn rename_blocked(mut self) {
        self.error.set(Some(conflict(
            "Repair the rules of this game first. Then give it a new name.",
        )));
    }

    pub(super) fn failed(mut self, session: Session, error: ApiError) {
        if error.code == ErrorCode::Unauthorized {
            session.expired.call(());
        }
        self.problems.set(form::problems(&error));
        self.error.set(Some(error));
    }
}

type Refused = Option<(Change, ApiError)>;

/// A field shows its own problem. Everything else takes the place of the
/// dialog that a change without a question never had.
fn report(
    session: Session,
    change: Change,
    problem: ApiError,
    mut problems: Signal<Vec<Problem>>,
    mut error: Signal<Option<ApiError>>,
    mut retry: Signal<Refused>,
) {
    if problem.code == ErrorCode::Unauthorized {
        session.expired.call(());
    }
    let fields = form::problems(&problem);
    let asked = change.ask() == Ask::Always || matches!(change, Change::Make { .. });
    if asked || problem.code == ErrorCode::Unauthorized || !fields.is_empty() {
        problems.set(fields);
        error.set(Some(problem));
    } else {
        retry.set(Some((change, problem)));
    }
}

pub(super) fn use_changes(key: String) -> Actions {
    let session = use_context::<Session>();
    let arrival = use_hook({
        let key = key.clone();
        move || {
            let mut last = CREATED.signal();
            let matches = last.peek().as_ref().is_some_and(|h| {
                h.session == session.client && h.network == session.network && h.key == key
            });
            if matches {
                last.write().take().map(|h| h.arrival)
            } else {
                None
            }
        }
    });
    let arrival = arrival.unwrap_or_default();
    let mut pending = use_signal(|| None);
    let mut review = use_signal(|| None);
    let mut error = use_signal(|| arrival.error);
    let mut problems = use_signal(Vec::new);
    let mut notice = use_signal(|| None);
    let job = use_signal(|| arrival.job);
    let minimum = use_signal(|| arrival.minimum);
    let changed = use_signal(|| 0u64);
    let saved = use_signal(|| 0u64);
    let stale = use_signal(|| false);
    let name = use_signal(String::new);
    let retry = use_signal(|| None);
    let chains = use_context::<Chains>();
    let running = use_memo({
        let key = key.clone();
        move || chains.active(&key)
    });
    let start = use_callback(move |change: Change| {
        let playing = *running.peek() || job.peek().is_some();
        if *stale.peek()
            || pending.peek().is_some()
            || review.peek().is_some()
            || (playing && !matches!(change, Change::Close { .. }))
        {
            return;
        }
        error.set(None);
        notice.set(None);
        problems.set(vec![]);
        pending.set(Some("Checking"));
        let key = key.clone();
        let name = name.peek().clone();
        spawn(async move {
            if !session.ready_to_change().await
                || !allowed(session, change.operation())
                || *stale.peek()
            {
                pending.set(None);
                error.set(Some(conflict(
                    "Reconnect and check that you have permission to make this change.",
                )));
                return;
            }
            let planned = prepare(session, &key, name, change.clone()).await;
            pending.set(None);
            match planned {
                Ok(plan) => review.set(Some(plan)),
                Err(e) => report(session, change, e, problems, error, retry),
            }
        });
    });
    use_context_provider(|| Actions {
        start,
        name,
        pending,
        problems,
        error,
        notice,
        minimum,
        changed,
        saved,
        stale,
        job,
        running,
        retry,
        review,
    })
}

/// `fields` is set where the fields themselves show what is wrong with them.
/// One message is enough.
#[component]
pub(super) fn Feedback(#[props(default)] fields: bool) -> Element {
    let actions = use_context::<Actions>();
    let error = (actions.error)().filter(|_| !fields || actions.problems.read().is_empty());
    let notice = (actions.notice)();
    rsx! {
        if let Some(error) = error {
            div { role:"alert", class:"games-error",
                p { "{read_message(&error)}" }
                Details { label:"Error details",
                    p { "{error.code} · {error.message}" }
                    if let Some(help) = error.guidance() { p { "{help}" } }
                }
            }
        }
        if let Some(text) = notice {
            p { role:"status", class:"games-feedback", "{text}" }
        }
    }
}

#[component]
pub(super) fn TestProgress(game_key: String) -> Element {
    let session = use_context::<Session>();
    let mut actions = use_context::<Actions>();
    let feedback = use_context::<crate::actions::Feedback>();
    let route = use_route::<Route>();
    let mut text = use_signal(|| "Waiting for the bots".to_owned());
    let mut paused = use_signal(|| false);
    let mut poll = use_future(move || {
        let destination = Route::games(session.network, Some(game_key.clone()));
        let here = route == destination;
        async move {
            let mut misses = 0;
            while let Some(receipt) = (actions.job)() {
                live::wait_until_visible().await;
                if !allowed(session, "job.get") {
                    actions.notice.set(Some(
                        "The test has started. Check the report here in a few minutes.".into(),
                    ));
                    actions.job.set(None);
                    return;
                }
                match read::<bots::Job>(&(session.client)(), "job.get", &receipt).await {
                    Ok(job) if job.state == "queued" => {
                        misses = 0;
                        text.set("Waiting for a test server".into());
                    }
                    Ok(job) if job.state == "running" => {
                        misses = 0;
                        text.set(format!("Bots are playing · {}%", job.progress));
                    }
                    Ok(job) => {
                        actions.job.set(None);
                        actions.changed += 1;
                        if job.state == "committed" {
                            if here {
                                feedback.here("The bots finished. Their report is on this page.");
                            } else {
                                feedback.saved(
                                    "The bots finished. Their report is in Overview.",
                                    destination,
                                );
                            }
                        } else {
                            let error = job.diagnostic.unwrap_or_else(|| {
                                conflict("The test stopped before it could finish. Start it again.")
                            });
                            actions.failed(session, error);
                        }
                        return;
                    }
                    Err(error) if error.retryable && misses < super::chain::MISSES => misses += 1,
                    Err(error) => {
                        paused.set(true);
                        actions.failed(session, error);
                        return;
                    }
                }
                live::wait(1_500).await;
            }
        }
    });
    rsx! {
        if paused() {
            Button { label:"Check the test again", variant:ButtonVariant::Secondary,
                on_press:move |_| { paused.set(false); actions.clear(); poll.restart(); } }
        } else {
            p { role:"status", class:"games-feedback", "{text}" }
        }
    }
}

#[component]
pub(super) fn Confirmation() -> Element {
    let mut actions = use_context::<Actions>();
    let session = use_context::<Session>();
    let feedback = use_context::<crate::actions::Feedback>();
    let route = use_route::<Route>();
    let nav = use_navigator();
    let Some(review) = (actions.review)() else {
        let Some((change, error)) = (actions.retry)() else {
            return rsx! {};
        };
        return rsx! {
            Failed { action:change.verb(),message:read_message(&error),
                on_retry:move |()| { actions.retry.set(None); actions.start.call(change.clone()); },
                on_cancel:move |()| actions.retry.set(None) }
        };
    };
    let ask = review.ask();
    let quiet = review.quiet();
    let operation = review.change.operation();
    let permitted = allowed(session, operation);
    let current = !(actions.stale)();
    let connected = session.connected();
    let pending = (actions.pending)();
    let sentences = review.sentences();
    let action = review
        .publication
        .as_ref()
        .map_or(review.change.verb(), Publication::action);
    let explained_warning = review.publication.as_ref().map(|_| WHOLE_DRAFT.to_string());
    let scope = Scope {
        network: session.scope().network,
        environment: crate::words::environment(
            review.plan.impact.changes["environment"]
                .as_str()
                .unwrap_or(
                    if matches!(review.change, Change::Launch { .. } | Change::Close { .. }) {
                        "live"
                    } else {
                        "dev"
                    },
                ),
        )
        .to_string(),
        target: review.name.clone(),
    };
    let confirm = move |approved: Plan| {
        if *actions.stale.peek()
            || actions.pending.peek().is_some()
            || !session.connected()
            || !allowed(session, operation)
        {
            return;
        }
        let Some(review) = (actions.review)() else {
            return;
        };
        if approved.plan_id != review.plan.plan_id || approved.digest != review.plan.digest {
            return;
        }
        actions.pending.set(Some(match review.change {
            Change::Make { .. } => "Making the game",
            Change::Test | Change::Deploy | Change::Rollback(_) => "Starting",
            _ => "Saving",
        }));
        let mut route = route.clone();
        spawn(async move {
            let client = (session.client)();
            let result = if matches!(review.change, Change::Test) {
                let key = review.input["key"].as_str().unwrap_or_default();
                play(&client, session, key, &review.plan).await
            } else {
                apply(&client, operation, &review.input, &review.plan, !quiet).await
            };
            match result {
                Ok(output) => match review.change {
                    Change::Make { minimum, .. } => {
                        let key = review.input["key"].as_str().unwrap_or_default();
                        let mut arrival = Arrival {
                            minimum: Some(minimum),
                            ..Arrival::default()
                        };
                        if review.auto_test && allowed(session, TEST) {
                            actions.pending.set(Some("Starting bots"));
                            match first_test(session, key, &output).await {
                                Ok(job) => arrival.job = Some(job),
                                Err(error) => arrival.error = Some(error),
                            }
                        }
                        CREATED.signal().set(Some(Handoff {
                            session: session.client,
                            network: session.network,
                            key: key.into(),
                            arrival,
                        }));
                        let destination = Route::games(session.network, Some(key.into()));
                        feedback.here("Game made.");
                        nav.push(destination);
                    }
                    Change::Test => {
                        actions.job.set(Some(output));
                    }
                    change => {
                        if matches!(change, Change::Save { .. }) {
                            actions.stale.set(true);
                            actions.saved += 1;
                        }
                        if matches!(change, Change::Launch { .. }) {
                            actions.minimum.set(None);
                        }
                        if matches!(change, Change::Close { .. }) {
                            actions.notice.set(Some(change.message(&output).into()));
                            if let Route::Game { tab, .. } = &mut route
                                && tab.take().is_some()
                            {
                                nav.replace(route.clone());
                            }
                        } else if matches!(change, Change::Launch { .. }) {
                            feedback.here(opened(&review.name, &output));
                        } else {
                            feedback.here(change.message(&output));
                        }
                        actions.changed += 1;
                    }
                },
                Err(e) if quiet => {
                    let (problems, error, retry) = (actions.problems, actions.error, actions.retry);
                    report(session, review.change, e, problems, error, retry);
                }
                Err(e) => actions.failed(session, e),
            }
            actions.pending.set(None);
            actions.review.set(None);
        });
    };
    rsx! {
        Confirm {
            plan:review.plan, action, ask, scope,explained_warning,
            sentences, connected, disabled:!permitted || !current, pending:pending.map(str::to_string),
            destructive:matches!(review.change,Change::Close {..}),
            error:if !permitted { Some("You no longer have permission for this change.".to_string()) }
                else if !current { Some("Close this review and reload the game before trying again.".to_string()) }
                else { None },
            on_confirm:confirm, on_cancel:move |_| {
                if actions.pending.peek().is_none() { actions.review.set(None); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{Impact, PlanId, Timestamp};

    #[component]
    fn LaunchFixture(connected: bool, permitted: bool, technical: bool) -> Element {
        use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(technical)));
        let review = Review {
            name: "Hill".into(),
            publication: None,
            replaced: vec![],
            change: Change::Launch {
                release: Some("published".into()),
                minimum: None,
            },
            input: json!({"key":"hill"}),
            auto_test: false,
            plan: Plan {
                plan_id: PlanId::generate(),
                digest: "reviewed".into(),
                expires_at: Timestamp::now()
                    .checked_add(std::time::Duration::from_secs(60))
                    .unwrap(),
                impact: Impact {
                    changes: json!({
                        "game":"hill","environment":"prod","group":"play-hill",
                        "release_id":"published","previous_release":"earlier",
                        "room":{"host":"play-hill.localhost","minimum":2,"capacity":6},
                        "requested_secrets":["scores"],"secrets":[]
                    }),
                    approvals: vec!["ops.production".into()],
                    warnings: vec!["Needs a free port.".into()],
                    recovery: vec!["Launch the previous release.".into()],
                    ..Impact::default()
                },
            },
        };
        rsx! {
                crate::confirm::Confirm {
                    plan:review.plan.clone(),action:review.change.verb(),
                    scope:Scope {network:"Reef".into(),environment:"Live".into(),target:"Hill".into()},
                    sentences:review.sentences(),connected,disabled:!permitted,
                    error:(!permitted).then(||"You no longer have permission for this change.".to_owned()),
                    on_confirm:|_|{},on_cancel:|_|{}
                }
        }
    }

    #[test]
    fn opening_shows_the_room_and_reviewed_version_and_locks_if_access_is_lost() {
        let render = |connected, permitted, technical| {
            dioxus::ssr::render_element(rsx! {LaunchFixture {connected,permitted,technical}})
        };
        let visible = render(true, true, false);
        assert!(!visible.contains("Technical details") && !visible.contains("previous_release"));
        for word in [
            "What will happen",
            "Hill",
            "play-hill.localhost",
            "Players reach it with /play hill or at play-hill.localhost.",
            "The address only works on this computer.",
            "selected published version",
            "grants no service secrets",
            "Needs a free port.",
            "permission to make live changes",
        ] {
            assert!(visible.contains(word), "{word}");
        }
        assert!(visible.contains("Open to players"));
        assert!(!visible.contains("Reef · Live"));
        let html = render(true, true, true);
        let (_, technical) = html.split_once("<details").unwrap();
        for word in [
            "Reef · Live",
            "published",
            "earlier",
            "scores",
            "Launch the previous release.",
        ] {
            assert!(technical.contains(word), "{word}");
        }
        let offline = render(false, true, false);
        assert!(offline.contains("Reconnect before confirming") && offline.contains("disabled"));
        let denied = render(true, false, false);
        assert!(denied.contains("no longer have permission") && denied.contains("disabled"));
        assert!(denied.contains("Technical details") && denied.contains("previous_release"));
    }

    #[test]
    fn a_name_that_others_can_look_up_is_not_called_local() {
        assert_eq!(
            way_in("hill", "hill.example.net"),
            "Players reach it with /play hill or at hill.example.net."
        );
    }

    #[test]
    fn opening_names_the_game_and_distinguishes_a_blocked_start() {
        assert_eq!(
            opened("Sky Steps", &json!({})),
            "Sky Steps is open to players."
        );
        let message = opened("Sky Steps", &json!({"blocked":["placement"]}));
        assert!(message.contains("Check the server") && !message.contains("is open to players"));
    }

    #[test]
    fn closing_removes_only_the_selected_room_and_keeps_the_expected_revision() {
        let network = NetworkId::generate();
        let group = GroupId::generate();
        let close = Change::Close {
            group,
            host: "hill.localhost".into(),
        };
        assert!(
            close
                .message(&Value::Null)
                .contains("No one was disconnected")
        );
        let other = json!({"group":GroupId::generate(),"host":"other.localhost","capacity":4});
        let settings = json!({"revision":7,"policy":{"capacity":64,"rooms":[other,{"group":group,"host":"hill.localhost"}]}});
        assert!(close_input(network, group, "old.localhost", settings.clone()).is_err());
        assert_eq!(
            close_input(network, group, "hill.localhost", settings).unwrap(),
            json!({"network_id":network,"expected_revision":7,"policy":{"capacity":64,"rooms":[other]}})
        );
    }

    #[test]
    fn creation_cannot_turn_into_an_update_during_review() {
        let create = Change::Make {
            input: json!({"key":"hill"}),
            minimum: 2,
        };
        assert!(check_new(&create, &json!({"new":false})).is_err());
        assert!(check_new(&create, &json!({})).is_err());
        assert!(check_new(&create, &json!({"new":true})).is_ok());
    }

    #[test]
    fn an_automatic_test_needs_the_new_game_and_matching_build_map_and_seed() {
        let manifest = json!({"key":"hill","component":"built","world":"map","seed":6});
        let written = json!({"manifest":manifest});
        let mut planned = json!({"game":"hill","candidate":manifest});
        assert!(matches_creation("hill", &written, &planned));
        assert!(!matches_creation("other", &written, &planned));
        for field in ["component", "world", "seed"] {
            let mut changed = planned.clone();
            changed["candidate"][field] = json!("changed");
            assert!(!matches_creation("hill", &written, &changed));
        }
        planned["candidate"] = json!({});
        assert!(!matches_creation("hill", &written, &planned));
    }
}
