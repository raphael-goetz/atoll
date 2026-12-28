//! One button takes a changed rule to the players: save, bot test, publish
//! and open. The app frame owns the chain, so other pages do not stop it.
//!
//! Every round of the chain reads the true state of the game and takes the
//! next step from there. A chain that ended early, in another tab or with a
//! reload, therefore goes on where it stopped, and a step that somebody else
//! already took is not taken twice. The server refuses a stale plan.
use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, Plan};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    allowed,
    bots::{self, TEST},
    changes::{self, Draft, Pins},
    game_route,
    model::{Game, Report},
    publication::Publication,
};
use crate::{confirm, instances::read, workspace::Session};

pub(super) const SAVE: &str = "game.scaffold";
pub(super) const PUBLISH: &str = "game.publish";
pub(super) const LAUNCH: &str = "game.launch";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Goal {
    /// Players keep the version they have until the new one runs.
    Update,
    /// Nobody can join yet.
    Open,
}

/// What the first dialog showed, and what the chain may do without asking.
#[derive(Clone)]
pub(super) struct Order {
    pub goal: Goal,
    pub key: String,
    pub name: String,
    /// Unsaved rules and the saved game they were made from.
    pub save: Option<(Value, Box<Game>)>,
    pub candidate: Option<Value>,
    pub draft: Option<Draft>,
    /// Set once the version exists. Later drafts no longer matter then.
    pub release: Option<String>,
    /// Players needed to start, for a game that opens.
    pub minimum: Option<u32>,
    /// The address the dialog promised.
    pub host: Option<String>,
    /// The one question that a person answered with yes.
    approved: Option<Question>,
}

impl Order {
    pub(super) fn new(goal: Goal, game: &Game, draft: Option<Draft>) -> Self {
        Self {
            goal,
            key: game.key.clone(),
            name: game.name.clone(),
            save: None,
            candidate: game.candidate.clone(),
            release: if draft.is_none() {
                game.release_id.clone()
            } else {
                None
            },
            draft,
            minimum: None,
            host: None,
            approved: None,
        }
    }

    /// Whether the game still is the one that the dialog showed.
    fn check(&self, game: &Game, draft: Option<&Draft>) -> Result<(), Stop> {
        let same = match &self.release {
            Some(release) => game.release_id.as_ref() == Some(release),
            None => {
                game.candidate == self.candidate
                    && match (draft, &self.draft) {
                        (Some(now), Some(then)) => now.id == then.id && now.version == then.version,
                        // Somebody else already published this very version.
                        (None, Some(_)) => game.release_id.is_some(),
                        _ => false,
                    }
            }
        };
        if same { Ok(()) } else { Err(Stop::Changed) }
    }
}

/// A plan that the first dialog did not cover.
#[derive(Clone)]
pub(super) struct Question {
    pub operation: &'static str,
    pub input: Value,
    pub plan: Plan,
    pub action: &'static str,
    pub lines: Vec<String>,
}

#[derive(Clone)]
pub(super) enum Stop {
    /// A check failed. Nothing changed for players.
    Problem(Box<Report>),
    /// Somebody changed the game in the meantime.
    Changed,
    /// The version waits for a reviewer.
    Sent,
    /// Somebody else has to take this step.
    Missing(&'static str),
    Ask(Box<Question>),
    /// The new version did not start and players keep the one before.
    NotStarted,
    Failed(ApiError),
}

impl From<ApiError> for Stop {
    fn from(error: ApiError) -> Self {
        Self::Failed(error)
    }
}

#[derive(Clone)]
pub(super) enum Step {
    Checking,
    Saving,
    Waiting,
    Playing(Option<u8>),
    Publishing,
    Starting,
    /// The number of the version that players have now.
    Done(Option<u64>),
    Stopped(Stop),
}

impl Step {
    /// Each step changes what the page shows. Progress within one does not.
    pub(super) fn station(&self) -> usize {
        match self {
            Self::Checking | Self::Saving => 0,
            Self::Waiting | Self::Playing(_) => 1,
            Self::Publishing => 2,
            Self::Starting => 3,
            Self::Done(_) => 4,
            Self::Stopped(_) => 5,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.station() < 4
    }

    pub(super) fn words(&self, goal: Goal) -> String {
        match self {
            Self::Checking => "Checking the game".into(),
            Self::Saving => "Saving the rules".into(),
            Self::Waiting => "Waiting for a test server".into(),
            Self::Playing(None) => "Bots are playing".into(),
            Self::Playing(Some(percent)) => format!("Bots are playing · {percent}%"),
            Self::Publishing => "Publishing".into(),
            Self::Starting if goal == Goal::Open => "Opening to players".into(),
            Self::Starting => "Starting the new version".into(),
            Self::Done(_) if goal == Goal::Open => "Open to players".into(),
            Self::Done(Some(number)) => format!("Players have version {number}"),
            Self::Done(None) => "Players have the new version".into(),
            Self::Stopped(stop) => stop.words(goal),
        }
    }
}

impl Stop {
    pub(super) fn words(&self, goal: Goal) -> String {
        match self {
            Self::Problem(_) => "The bots found a problem. Nothing changed for players.".into(),
            Self::Changed => {
                "Someone changed this game while the update ran. Nothing more was done. Check the changes and start again.".into()
            }
            Self::Sent => {
                "Sent for review. A reviewer needs to approve this version in Content.".into()
            }
            Self::Missing(operation) => missing(operation).into(),
            Self::Ask(_) => "One thing needs your answer before this goes on.".into(),
            Self::NotStarted if goal == Goal::Open => {
                "The server didn’t start, so players can’t join yet. Check the server and try again.".into()
            }
            Self::NotStarted => {
                "The new version didn’t start. Players keep the version they have.".into()
            }
            Self::Failed(error) => super::read_message(error),
        }
    }
}

/// Who has to go on when a right is missing.
pub(super) fn missing(operation: &str) -> &'static str {
    match operation {
        SAVE => "You can’t save rules. Ask someone who may change games.",
        TEST => "You can’t start a bot test. Ask someone who may change content.",
        PUBLISH => "This version is ready. Ask someone who may publish content to go on from here.",
        _ => "This version is published. Ask someone who may manage servers to open it to players.",
    }
}

#[derive(Clone)]
pub(super) struct Run {
    pub goal: Goal,
    pub step: Step,
    /// How often the chain saved the open form.
    pub saves: u32,
    order: Order,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Chains {
    runs: Signal<BTreeMap<String, Run>>,
    /// The game on screen shows its own progress. Others leave a message.
    viewing: Signal<Option<String>>,
    start: Callback<Order>,
}

/// The frame of the workspace provides the chains and keeps them running.
pub(crate) fn provide() {
    let session = use_context::<Session>();
    let feedback = use_context::<crate::actions::Feedback>();
    let mut runs = use_signal(BTreeMap::<String, Run>::new);
    let viewing = use_signal(|| None);
    let start = use_callback(move |order: Order| {
        let key = order.key.clone();
        // A second click on the way to the first one's dialog ends here.
        if runs.peek().get(&key).is_some_and(|run| run.step.active()) {
            return;
        }
        let saves = runs.peek().get(&key).map_or(0, |run| run.saves);
        runs.write().insert(
            key.clone(),
            Run {
                goal: order.goal,
                step: Step::Checking,
                saves,
                order: order.clone(),
            },
        );
        spawn(async move {
            let mut worker = Worker {
                client: (session.client).peek().clone(),
                session,
                runs,
                order,
                tested: false,
            };
            let step = match worker.run().await {
                Ok(number) => Step::Done(number),
                Err(stop) => Step::Stopped(stop),
            };
            if let Step::Stopped(Stop::Failed(error)) = &step
                && error.code == ErrorCode::Unauthorized
            {
                session.expired.call(());
            }
            let Order { goal, name, .. } = worker.order.clone();
            if viewing.peek().as_ref() != Some(&key) {
                let text = format!("{name}: {}", step.words(goal));
                let page = game_route(session.network, &key, "overview");
                if matches!(step, Step::Done(_)) {
                    feedback.saved(text, page);
                } else {
                    feedback.attention(text, page);
                }
            }
            if let Some(run) = runs.write().get_mut(&key) {
                run.step = step;
                run.order = worker.order;
            }
        });
    });
    use_context_provider(|| Chains {
        runs,
        viewing,
        start,
    });
}

impl Chains {
    pub(super) fn get(self, key: &str) -> Option<Run> {
        self.runs.read().get(key).cloned()
    }

    pub(super) fn active(self, key: &str) -> bool {
        self.runs
            .read()
            .get(key)
            .is_some_and(|run| run.step.active())
    }

    pub(super) fn start(self, order: Order) {
        self.start.call(order);
    }

    /// Yes to the one question of a stopped chain.
    pub(super) fn agree(self, key: &str) {
        let order = self.runs.peek().get(key).and_then(|run| match &run.step {
            Step::Stopped(Stop::Ask(question)) => {
                let mut order = run.order.clone();
                order.approved = Some((**question).clone());
                Some(order)
            }
            _ => None,
        });
        if let Some(order) = order {
            self.start.call(order);
        }
    }

    /// Put away the result of a finished chain.
    pub(super) fn dismiss(mut self, key: &str) {
        let finished = self
            .runs
            .peek()
            .get(key)
            .is_some_and(|run| !run.step.active());
        if finished {
            self.runs.write().remove(key);
        }
    }
}

/// While mounted, the page of this game reports its chain itself.
pub(super) fn use_viewing(key: &str) -> Chains {
    let chains = use_context::<Chains>();
    let mut viewing = chains.viewing;
    let key = use_hook(|| {
        viewing.set(Some(key.to_owned()));
        key.to_owned()
    });
    use_drop(move || {
        if viewing.try_peek().is_ok_and(|on| on.as_ref() == Some(&key)) {
            viewing.set(None);
        }
        // An unanswered question or a stop stays until somebody saw it.
        let seen = chains.runs.try_peek().is_ok_and(|runs| {
            runs.get(&key)
                .is_some_and(|run| matches!(run.step, Step::Done(_)))
        });
        if seen {
            chains.dismiss(&key);
        }
    });
    chains
}

/// Another request may be on its way in a different tab. Try a refused step
/// again from the new state before giving up.
const CONFLICTS: u8 = 4;
/// Lost answers in a row while the chain only watches.
const MISSES: u8 = 4;

struct Worker {
    client: Client,
    session: Session,
    runs: Signal<BTreeMap<String, Run>>,
    order: Order,
    tested: bool,
}

#[derive(Debug, PartialEq)]
enum Next {
    Test,
    Publish,
    Launch(String),
    /// Somebody already opened it and its server is on the way.
    Wait(String),
    Done,
}

fn next(game: &Game, release: Option<&String>) -> Next {
    let Some(release) = release else {
        return if game.releasable {
            Next::Publish
        } else {
            Next::Test
        };
    };
    if game.serves(release) {
        return Next::Done;
    }
    if game.starting(release) {
        return Next::Wait(release.clone());
    }
    // The published version may have passed on an earlier Atoll only. Its
    // draft is gone, so the candidate of the game still is that version.
    if game.draft_id.is_none() && !game.releasable {
        return Next::Test;
    }
    Next::Launch(release.clone())
}

impl Worker {
    fn step(&mut self, step: Step) {
        if let Some(run) = self.runs.write().get_mut(&self.order.key) {
            run.step = step;
        }
    }

    fn input(&self) -> Value {
        json!({"key":self.order.key})
    }

    async fn look(&self) -> Result<(Game, Option<Draft>), Stop> {
        let game: Game = read(&self.client, "game.get", &self.input()).await?;
        let draft = match &game.draft_id {
            Some(id) => Some(Draft::load(&self.client, id).await?),
            None => None,
        };
        Ok((game, draft))
    }

    async fn run(&mut self) -> Result<Option<u64>, Stop> {
        if self.order.save.is_some() {
            self.save().await?;
        }
        let mut conflicts = 0;
        loop {
            let (game, draft) = self.look().await?;
            self.order.check(&game, draft.as_ref())?;
            if self.order.release.is_none() && draft.is_none() {
                self.order.release.clone_from(&game.release_id);
            }
            self.order.draft = draft;
            let result = match next(&game, self.order.release.as_ref()) {
                Next::Test => self.test(&game).await,
                Next::Publish => self.publish().await,
                Next::Launch(release) => self.launch(&release).await,
                Next::Wait(release) => {
                    self.step(Step::Starting);
                    match self.arrive(&release).await {
                        // Another version was on its way. This one is next.
                        Err(Stop::NotStarted) => Ok(()),
                        other => other,
                    }
                }
                Next::Done => return Ok(self.number().await),
            };
            match result {
                Err(Stop::Failed(error))
                    if error.code == ErrorCode::Conflict && conflicts < CONFLICTS =>
                {
                    conflicts += 1;
                    pause(500).await;
                }
                other => other?,
            }
        }
    }

    /// The plan of the next step. A plan that a person just agreed to is
    /// used as it is, any other one is compared with what they already know.
    async fn plan(
        &mut self,
        operation: &'static str,
        input: Value,
    ) -> Result<(Value, Plan, bool), Stop> {
        if !allowed(self.session, operation) {
            return Err(Stop::Missing(operation));
        }
        if let Some(yes) = self
            .order
            .approved
            .take_if(|yes| yes.operation == operation)
        {
            return Ok((yes.input, yes.plan, true));
        }
        let plan = self.client.plan(operation, &input).await?;
        Ok((input, plan, false))
    }

    /// Only a plan that somebody saw carries their confirmation. The server
    /// refuses all others as soon as they need an approval.
    async fn apply(
        &self,
        operation: &str,
        input: &Value,
        plan: &Plan,
        seen: bool,
    ) -> Result<Value, ApiError> {
        let mut client = self.client.clone();
        if seen {
            client = client.confirm(&plan.digest);
        }
        Ok(client
            .apply::<Value>(operation, input, plan.plan_id, None)
            .await?
            .output)
    }

    async fn save(&mut self) -> Result<(), Stop> {
        let Some((input, base)) = self.order.save.clone() else {
            return Ok(());
        };
        self.step(Step::Saving);
        let (input, plan, seen) = self.plan(SAVE, input).await?;
        let (game, before) = self.look().await?;
        if plan.impact.changes["new"] != false
            || game.form() != base.form()
            || game.candidate != base.candidate
            || before != self.order.draft
        {
            return Err(Stop::Changed);
        }
        if !seen && confirm::asks(SAVE, &plan) {
            return Err(Stop::Ask(Box::new(Question {
                operation: SAVE,
                input,
                plan,
                action: "Save rules",
                lines: vec!["Save the rules and go on with the update.".into()],
            })));
        }
        let had = changes::pins(&self.client, before.as_ref()).await?;
        let written = self.apply(SAVE, &input, &plan, seen).await?;
        self.order.save = None;
        if let Some(name) = input["name"].as_str() {
            self.order.name = name.into();
        }
        if let Some(run) = self.runs.write().get_mut(&self.order.key) {
            run.saves += 1;
        }
        // The draft must be the one before plus exactly what was just written.
        let (game, after) = self.look().await?;
        let has = changes::pins(&self.client, after.as_ref()).await?;
        let ours = matches_manifest(&game, &written)
            && only_wrote(had, &has, &written)
            && before
                .is_none_or(|before| after.as_ref().is_some_and(|after| after.id == before.id));
        if !ours {
            return Err(Stop::Changed);
        }
        self.order.release = if after.is_none() {
            game.release_id.clone()
        } else {
            None
        };
        self.order.candidate = game.candidate;
        self.order.draft = after;
        Ok(())
    }

    async fn test(&mut self, game: &Game) -> Result<(), Stop> {
        if self.tested {
            let reason = game
                .blocked_by
                .clone()
                .unwrap_or_else(|| "The test stopped before it could finish. Try again.".into());
            return Err(ApiError::new(ErrorCode::Unavailable, reason).into());
        }
        self.step(Step::Waiting);
        let (input, plan, seen) = self.plan(TEST, self.input()).await?;
        if Some(&plan.impact.changes["candidate"]) != self.order.candidate.as_ref() {
            return Err(Stop::Changed);
        }
        if !seen && confirm::asks(TEST, &plan) {
            return Err(Stop::Ask(Box::new(Question {
                operation: TEST,
                input,
                plan,
                action: "Test with bots",
                lines: vec!["Let the bots play this version and go on with the update.".into()],
            })));
        }
        let mut client = self.client.clone();
        if seen {
            client = client.confirm(&plan.digest);
        }
        let known = game.reports.first().map(|report| report.id.clone());
        let job = match bots::start(&client, self.session.network, game, &plan).await? {
            Some(job) => Some(job),
            None => bots::running(&self.client).await?,
        };
        let followed = self.follow(job, known).await;
        self.tested = true;
        // A test of a version that is gone can also end with an error.
        let (game, draft) = self.look().await?;
        self.order.check(&game, draft.as_ref())?;
        followed?;
        match game.current_report() {
            Some(report) if !report.passed() => Err(Stop::Problem(Box::new(report.clone()))),
            _ => Ok(()),
        }
    }

    /// Watch the test until it ends or a new report shows that somebody
    /// else's test of the same version was faster.
    async fn follow(&mut self, job: Option<Value>, known: Option<String>) -> Result<(), Stop> {
        let mut misses = 0;
        let mut round = 0_u32;
        loop {
            let seen = self.watch(job.as_ref(), known.as_ref(), round).await;
            match seen {
                Ok(true) => return Ok(()),
                Ok(false) => misses = 0,
                Err(error) if error.retryable && misses < MISSES => misses += 1,
                Err(error) => return Err(error.into()),
            }
            round = round.wrapping_add(1);
            pause(1_500).await;
        }
    }

    async fn watch(
        &mut self,
        job: Option<&Value>,
        known: Option<&String>,
        round: u32,
    ) -> Result<bool, ApiError> {
        if let Some(receipt) = job {
            let job: bots::Job = read(&self.client, "job.get", receipt).await?;
            match job.state.as_str() {
                "queued" => self.step(Step::Waiting),
                "running" => self.step(Step::Playing(Some(job.progress))),
                "committed" => return Ok(true),
                _ => {
                    return Err(job.diagnostic.unwrap_or_else(|| {
                        ApiError::new(
                            ErrorCode::Internal,
                            "The test stopped before it could finish. Try again.",
                        )
                    }));
                }
            }
        } else {
            self.step(Step::Playing(None));
            if bots::running(&self.client).await?.is_none() {
                return Ok(true);
            }
        }
        if round % 3 != 2 {
            return Ok(false);
        }
        let game: Game = read(&self.client, "game.get", &self.input()).await?;
        Ok(game.candidate == self.order.candidate
            && game
                .current_report()
                .is_some_and(|report| Some(&report.id) != known))
    }

    async fn publish(&mut self) -> Result<(), Stop> {
        self.step(Step::Publishing);
        if self
            .order
            .draft
            .as_ref()
            .is_some_and(|draft| draft.status == "in_review")
        {
            return Err(Stop::Sent);
        }
        let planned = self.plan(PUBLISH, self.input()).await;
        // The plan belongs to one version of the draft. Read the draft after
        // it, so that no change can hide between the two.
        let (game, draft) = self.look().await?;
        self.order.check(&game, draft.as_ref())?;
        if draft.is_none() {
            // Another tab was faster with this very version.
            return Ok(());
        }
        let (input, plan, seen) = planned?;
        let changes = &plan.impact.changes;
        if Some(&changes["candidate"]) != self.order.candidate.as_ref()
            || changes["draft_id"].as_str() != draft.as_ref().map(|draft| draft.id.as_str())
        {
            return Err(Stop::Changed);
        }
        if !seen {
            let publication = Publication::load(&self.client, &self.order.key, changes).await?;
            if publication.review || confirm::asks(PUBLISH, &plan) {
                return Err(Stop::Ask(Box::new(Question {
                    operation: PUBLISH,
                    input,
                    plan,
                    action: publication.action(),
                    lines: publication.sentences(),
                })));
            }
        }
        let output = self.apply(PUBLISH, &input, &plan, seen).await?;
        match output["release_id"].as_str() {
            Some(release) => {
                self.order.release = Some(release.into());
                Ok(())
            }
            None => Err(Stop::Sent),
        }
    }

    async fn launch(&mut self, release: &str) -> Result<(), Stop> {
        self.step(Step::Starting);
        let mut input = json!({"key":self.order.key,"release":release});
        if let Some(minimum) = self.order.minimum {
            input["room"] = json!({"minimum":minimum});
        }
        let (mut input, mut plan, seen) = self.plan(LAUNCH, input).await?;
        if !seen {
            // A launch without room settings goes back to the defaults of the
            // game. Keep what somebody chose for the room.
            if self.order.minimum.is_none()
                && let Some(room) = kept_room(&plan.impact.changes)
            {
                input["room"] = room;
                plan = self.client.plan(LAUNCH, &input).await?;
            }
            let changes = &plan.impact.changes;
            let elsewhere = self
                .order
                .host
                .as_deref()
                .is_some_and(|host| changes["room"]["host"] != host);
            let secrets = changes["requested_secrets"]
                .as_array()
                .is_some_and(|names| !names.is_empty());
            if confirm::asks(LAUNCH, &plan) || elsewhere || secrets {
                let lines = super::actions::launch_sentences(changes, true);
                return Err(Stop::Ask(Box::new(Question {
                    operation: LAUNCH,
                    input,
                    plan,
                    action: "Open to players",
                    lines,
                })));
            }
        }
        self.apply(LAUNCH, &input, &plan, seen).await?;
        self.arrive(release).await
    }

    /// Wait until new rounds use this version.
    async fn arrive(&self, release: &str) -> Result<(), Stop> {
        let mut misses = 0;
        let mut round = 0_u32;
        loop {
            match read::<Game>(&self.client, "game.get", &self.input()).await {
                Ok(game) => {
                    misses = 0;
                    if game.serves(release) {
                        return Ok(());
                    }
                    if !game.starting(release) {
                        return Err(Stop::NotStarted);
                    }
                }
                Err(error) if error.retryable && misses < MISSES => misses += 1,
                Err(error) => return Err(error.into()),
            }
            // Rounds in progress can hold a rollout for many minutes.
            round = round.saturating_add(1);
            pause(if round < 60 { 1_500 } else { 10_000 }).await;
        }
    }

    async fn number(&self) -> Option<u64> {
        let input = json!({"release_id":self.order.release});
        let release: Value = read(&self.client, "kraken.release.get", &input)
            .await
            .ok()?;
        release["generation"].as_u64()
    }
}

/// Room settings that a new version should keep, if they differ from its own.
fn kept_room(changes: &Value) -> Option<Value> {
    let (before, now) = (&changes["previous_room"], &changes["room"]);
    let minimum = before["minimum"].as_u64()?;
    let countdown = before["countdown_seconds"].as_u64()?;
    if now["minimum"] == minimum && now["countdown_seconds"] == countdown {
        return None;
    }
    // The default minimum is the least that the game can start with.
    let least = now["minimum"].as_u64()?;
    let most = now["capacity"].as_u64()?;
    let minimum = minimum.min(most).max(least);
    Some(json!({"minimum":minimum,"countdown_seconds":countdown}))
}

fn matches_manifest(game: &Game, written: &Value) -> bool {
    let candidate = game.candidate.as_ref().unwrap_or(&Value::Null);
    ["world", "component", "seed"]
        .iter()
        .all(|&part| !candidate[part].is_null() && candidate[part] == written["manifest"][part])
}

fn only_wrote(mut expected: Pins, now: &Pins, written: &Value) -> bool {
    for entry in written["entries"].as_array().into_iter().flatten() {
        if let Some(id) = entry["id"].as_str() {
            expected.insert(id.into(), entry["revision"].as_u64());
        }
    }
    expected == *now
}

/// Browser timers do not run in native tests, which have a real clock.
async fn pause(millis: u32) {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    tokio::time::sleep(std::time::Duration::from_millis(u64::from(millis / 30))).await;
    #[cfg(not(all(test, not(target_arch = "wasm32"))))]
    crate::live::wait(millis).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::{game, open};

    fn draft(version: u64) -> Draft {
        Draft {
            id: "draft".into(),
            version,
            status: json!("editing"),
        }
    }

    #[test]
    fn a_changed_draft_or_another_version_stops_the_chain() {
        let mut game = game();
        let mut order = Order::new(Goal::Update, &game, Some(draft(3)));
        assert!(order.check(&game, Some(&draft(3))).is_ok());
        assert!(matches!(
            order.check(&game, Some(&draft(4))),
            Err(Stop::Changed)
        ));
        let candidate = game.candidate.replace(json!({"world":"second"}));
        assert!(order.check(&game, Some(&draft(3))).is_err());
        game.candidate = candidate;
        // Another tab published this version, so the chain goes on with it.
        game.draft_id = None;
        assert!(order.check(&game, None).is_err());
        game.release_id = Some("six".into());
        assert!(order.check(&game, None).is_ok());
        // From here on only a newer publication gets in the way.
        order.release = Some("six".into());
        assert!(order.check(&game, Some(&draft(9))).is_ok());
        game.release_id = Some("seven".into());
        assert!(order.check(&game, None).is_err());
    }

    #[test]
    fn each_round_takes_the_next_missing_step_only() {
        let mut game = open("five", "five");
        game.draft_id = Some("draft".into());
        assert_eq!(next(&game, None), Next::Test);
        game.releasable = true;
        assert_eq!(next(&game, None), Next::Publish);
        game.draft_id = None;
        game.release_id = Some("six".into());
        let six = Some("six".to_owned());
        assert_eq!(next(&game, six.as_ref()), Next::Launch("six".into()));
        // The same version on a newer Atoll needs one more test first.
        game.releasable = false;
        assert_eq!(next(&game, six.as_ref()), Next::Test);
        game.live.as_mut().unwrap().release_id = six.clone();
        assert_eq!(next(&game, six.as_ref()), Next::Done);
        game.live.as_mut().unwrap().state = "rolling_out".into();
        assert!(!game.serves("six") && game.starting("six"));
        assert_eq!(next(&game, six.as_ref()), Next::Wait("six".into()));
        game.live.as_mut().unwrap().state = "halted".into();
        assert!(!game.serves("six") && !game.starting("six"));
    }

    #[test]
    fn saving_may_change_only_what_it_reports() {
        let written = json!({"entries":[{"id":"b","revision":4}]});
        let before = Pins::from([("a".into(), Some(1))]);
        let mut now = before.clone();
        assert!(!only_wrote(before.clone(), &now, &written));
        now.insert("b".into(), Some(4));
        assert!(only_wrote(before.clone(), &now, &written));
        now.insert("c".into(), Some(1));
        assert!(!only_wrote(before, &now, &written));
        // Rules that change no entry open no draft.
        assert!(only_wrote(
            Pins::new(),
            &Pins::new(),
            &json!({"entries":[]})
        ));
    }

    #[test]
    fn a_new_version_keeps_the_room_that_somebody_set_up() {
        let mut changes = json!({
            "previous_room":{"minimum":4,"countdown_seconds":10},
            "room":{"minimum":1,"capacity":8,"countdown_seconds":2}
        });
        assert_eq!(
            kept_room(&changes),
            Some(json!({"minimum":4,"countdown_seconds":10}))
        );
        changes["room"]["capacity"] = json!(3);
        assert_eq!(kept_room(&changes).unwrap()["minimum"], 3);
        changes["previous_room"] = json!({"minimum":1,"countdown_seconds":2});
        assert_eq!(kept_room(&changes), None);
        changes["previous_room"] = Value::Null;
        assert_eq!(kept_room(&changes), None);
    }

    #[test]
    fn every_step_has_short_words() {
        let update = |step: Step| step.words(Goal::Update);
        assert_eq!(update(Step::Playing(Some(50))), "Bots are playing · 50%");
        assert_eq!(update(Step::Publishing), "Publishing");
        assert_eq!(update(Step::Starting), "Starting the new version");
        assert_eq!(update(Step::Done(Some(6))), "Players have version 6");
        assert_eq!(Step::Starting.words(Goal::Open), "Opening to players");
        for operation in [SAVE, TEST, PUBLISH, LAUNCH] {
            assert!(missing(operation).contains("Ask someone who may"));
        }
    }
}
