//! One button takes a changed rule to the players: save, bot test, publish
//! and open. The app frame owns the chain, so other pages do not stop it.
//!
//! Every round of the chain reads the true state of the game and takes the
//! next step from there. A chain that ended early, in another tab or with a
//! reload, therefore goes on where it stopped, and a step that somebody else
//! already took is not taken twice. The server refuses a stale plan.
use std::collections::BTreeMap;

use atoll_client::Client;
use atoll_types::{ApiError, ErrorCode, NetworkId, Plan};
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
const CANCEL: &str = "job.cancel";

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
    /// The address and the version that players had when the dialog opened.
    live: (Option<String>, Option<String>),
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
            live: (
                game.host().map(str::to_owned),
                game.live.as_ref().and_then(|live| live.release_id.clone()),
            ),
            approved: None,
        }
    }

    /// Whether the open game still is the one of the dialog. Somebody may
    /// have closed it or gone back to an earlier version for a good reason.
    fn undoes(&self, changes: &Value, release: &str) -> bool {
        let (host, version) = &self.live;
        let players = changes["previous_release"].as_str();
        self.goal == Goal::Update
            && (changes["previous_room"]["host"].as_str() != host.as_deref()
                || (players != version.as_deref() && players != Some(release)))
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
    /// Somebody closed the game or opened another version in the meantime.
    /// With the number of the version that players now do not get.
    Undone(Option<u64>),
    /// The person who started it took it back while the bots played.
    Halted,
    /// The rules are saved, but no bot can play the game as it is.
    Repair,
    /// The bot test ended without a result, with the reason if it has one.
    NoResult(Option<String>),
    /// The version waits for a reviewer.
    Sent,
    /// Somebody else has to take this step.
    Missing(&'static str, Hands),
    Ask(Box<Question>),
    /// The new version did not start and players keep the one before.
    NotStarted,
    /// Somebody stopped the servers of the game, so nobody can play.
    Off,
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
            Self::Undone(number) => {
                let version = number
                    .map_or_else(|| "The new version".to_owned(), |n| format!("Version {n}"));
                format!("Someone closed this game or opened another version while the update ran. {version} is published, but players don’t have it.")
            }
            Self::Halted => {
                "You stopped this. Nothing changed for players, and the rules stay saved.".into()
            }
            Self::Repair => {
                "The rules are saved, but the game has a problem and needs repair first. Overview lists what is wrong. Nothing changed for players.".into()
            }
            Self::NoResult(reason) => {
                let reason = reason.as_deref().unwrap_or("Try again.");
                format!("The bot test ended without a result. Nothing changed for players. {reason}")
            }
            Self::Sent => {
                "Sent for review. A reviewer needs to approve this version in Content.".into()
            }
            Self::Missing(operation, hands) => missing(operation, *hands).into(),
            Self::Ask(_) => "One thing needs your answer before this goes on.".into(),
            Self::NotStarted if goal == Goal::Open => {
                "The server didn’t start, so players can’t join yet. Check the server and try again.".into()
            }
            Self::NotStarted => {
                "The new version didn’t start. Players keep the version they have.".into()
            }
            Self::Off => {
                "This version is published, but the game’s server is stopped, so nobody can play. Start it under View server.".into()
            }
            Self::Failed(error) => super::read_message(error),
        }
    }
}

/// In whose hands the draft is. Only its author can publish it or send it
/// for review. After the approval everybody with the right can publish it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hands {
    Own,
    Foreign,
    Approved,
}

/// Who has to go on when a right is missing.
pub(super) fn missing(operation: &str, hands: Hands) -> &'static str {
    match operation {
        SAVE => "You can’t save rules. Ask someone who may change games.",
        TEST => "You can’t start a bot test. Ask someone who may change content.",
        PUBLISH => match hands {
            Hands::Own => {
                "This version is ready. Send it for review in Content, then someone who may publish can go on from here."
            }
            Hands::Foreign => {
                "This version is ready. Whoever saved it can go on, or send it for review in Content."
            }
            Hands::Approved => {
                "This version is approved. Ask someone who may publish to go on from here."
            }
        },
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
    task: Option<dioxus::core::Task>,
    /// The bot test that this run started itself.
    job: Option<Value>,
}

impl Run {
    /// Until publishing starts, nothing has to be finished first.
    pub(super) fn can_stop(&self) -> bool {
        self.step.station() == 1
    }

    pub(super) fn release(&self) -> Option<&str> {
        self.order.release.as_deref()
    }

    /// Whether somebody has done since then what this run could not.
    pub(super) fn overtaken(&self, game: &Game) -> bool {
        let Step::Stopped(stop) = &self.step else {
            return false;
        };
        let delivered = game.draft_id.is_none()
            && game
                .release_id
                .as_ref()
                .is_some_and(|release| game.serves(release));
        // Rules that were never saved are still only in the form.
        self.order.save.is_none()
            && match stop {
                Stop::Ask(_) => false,
                Stop::Problem(_) => delivered || game.releasable,
                _ => delivered,
            }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Chains {
    runs: Signal<BTreeMap<String, Run>>,
    /// The game on screen shows its own progress. Others leave a message.
    viewing: Signal<Option<String>>,
    start: Callback<Order>,
    halt: Callback<String>,
}

/// An update that ended because its frame went away.
struct Left {
    network: Option<NetworkId>,
    account: Option<String>,
    key: String,
    name: String,
}

thread_local! {
    /// Outlives the frame. Only the same account in the same network reads it.
    static LEFT: std::cell::RefCell<Vec<Left>> = const { std::cell::RefCell::new(vec![]) };
}

/// Tell about updates that were left behind, and remember the ones that this
/// frame leaves behind.
fn use_left(runs: Signal<BTreeMap<String, Run>>) {
    let session = use_context::<Session>();
    let feedback = use_context::<crate::actions::Feedback>();
    let signed_in = use_context::<Signal<crate::auth::SignedIn>>();
    let account = use_hook(|| {
        let account = signed_in.peek().0.clone();
        let mine: Vec<_> = LEFT.with_borrow_mut(|left| {
            left.extract_if(.., |left| {
                left.network == session.network && left.account == account
            })
            .collect()
        });
        for Left { key, name, .. } in mine {
            feedback.attention(
                format!("{name}: The update stopped when you left. Look how far it came."),
                game_route(session.network, &key, "overview"),
            );
        }
        account
    });
    use_drop(move || {
        let Ok(runs) = runs.try_peek() else {
            return;
        };
        LEFT.with_borrow_mut(|left| {
            for (key, run) in runs.iter().filter(|(_, run)| run.step.active()) {
                left.push(Left {
                    network: session.network,
                    account: account.clone(),
                    key: key.clone(),
                    name: run.order.name.clone(),
                });
            }
        });
    });
}

/// The frame of the workspace provides the chains and keeps them running.
pub(crate) fn provide() {
    let session = use_context::<Session>();
    let feedback = use_context::<crate::actions::Feedback>();
    let mut runs = use_signal(BTreeMap::<String, Run>::new);
    use_left(runs);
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
                task: None,
                job: None,
            },
        );
        let running = key.clone();
        let task = spawn(async move {
            let mut worker = Worker {
                // Pages rest while their tab is hidden. An update goes on.
                client: (session.client).peek().clone().pause_reads_while(|| false),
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
        if let Some(run) = runs.write().get_mut(&running) {
            run.task = Some(task);
        }
    });
    let halt = use_callback(move |key: String| {
        let mut all = runs.write();
        let Some(run) = all.get_mut(&key).filter(|run| run.can_stop()) else {
            return;
        };
        if let Some(task) = run.task.take() {
            task.cancel();
        }
        run.step = Step::Stopped(Stop::Halted);
        // The bots only play rules that are saved.
        run.order.save = None;
        // Bots that play on change nothing for players, so a refusal here
        // needs no words.
        if let Some(job) = run.job.take().filter(|_| allowed(session, CANCEL)) {
            let client = (session.client).peek().clone();
            spawn(async move {
                if let Ok(plan) = client.plan(CANCEL, &job).await {
                    let _ = client
                        .apply::<Value>(CANCEL, &job, plan.plan_id, None)
                        .await;
                }
            });
        }
    });
    use_context_provider(|| Chains {
        runs,
        viewing,
        start,
        halt,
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

    /// Take the update back while the bots play.
    pub(super) fn stop(self, key: &str) {
        self.halt.call(key.to_owned());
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
pub(super) const MISSES: u8 = 4;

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
                    match self.arrive(&release, false).await {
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
            let approved = self.order.draft.as_ref().is_some_and(Draft::approved);
            let hands = if approved {
                Hands::Approved
            } else {
                Hands::Own
            };
            return Err(Stop::Missing(operation, hands));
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
        // The host may have done the step although its answer got lost. It
        // carries out a plan once and answers the second time from its receipt.
        let mut misses = 0;
        loop {
            let answer = client
                .apply::<Value>(operation, input, plan.plan_id, None)
                .await;
            match answer {
                Ok(answer) => return Ok(answer.output),
                Err(error) if error.retryable && misses < MISSES => misses += 1,
                Err(error) => return Err(error),
            }
            pause(1_500).await;
        }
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
        if game.candidate.is_none() {
            return Err(Stop::Repair);
        }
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
            return Err(Stop::NoResult(game.blocked_by.clone()));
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
        let jobs = match bots::start(&client, self.session.network, game, &plan).await? {
            Some(job) => {
                if let Some(run) = self.runs.write().get_mut(&self.order.key) {
                    run.job = Some(job.clone());
                }
                vec![job]
            }
            // One of these is the test of this version.
            None => bots::unfinished(&self.client).await?,
        };
        let followed = self.follow(jobs, known).await;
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
    async fn follow(&mut self, mut jobs: Vec<Value>, known: Option<String>) -> Result<(), Stop> {
        let mut misses = 0;
        let mut round = 0_u32;
        loop {
            match self.watch(&mut jobs, known.as_ref(), round).await {
                Ok(true) => return Ok(()),
                Ok(false) => misses = 0,
                Err(Stop::Failed(error)) if error.retryable && misses < MISSES => misses += 1,
                Err(stop) => return Err(stop),
            }
            round = round.wrapping_add(1);
            pause(1_500).await;
        }
    }

    async fn watch(
        &mut self,
        jobs: &mut Vec<Value>,
        known: Option<&String>,
        round: u32,
    ) -> Result<bool, Stop> {
        let only = jobs.len() == 1;
        let mut open = Vec::new();
        for receipt in jobs.iter() {
            let job: bots::Job = read(&self.client, "job.get", receipt).await?;
            if !job.finished() {
                open.push(receipt.clone());
                self.step(match job.state.as_str() {
                    "queued" if only => Step::Waiting,
                    _ => Step::Playing(only.then_some(job.progress)),
                });
            } else if only && job.state != "committed" {
                return Err(match job.diagnostic {
                    Some(error) if error.code == ErrorCode::Unauthorized => error.into(),
                    error => Stop::NoResult(
                        error
                            .filter(|error| error.code != ErrorCode::Internal)
                            .map(|error| error.message),
                    ),
                });
            }
        }
        *jobs = open;
        if jobs.is_empty() {
            return Ok(true);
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
                let (action, lines) = publication.on_the_way();
                return Err(Stop::Ask(Box::new(Question {
                    operation: PUBLISH,
                    input,
                    plan,
                    action,
                    lines,
                })));
            }
        }
        let output = self.apply(PUBLISH, &input, &plan, seen).await?;
        let Some(release) = output["release_id"].as_str() else {
            return Err(Stop::Sent);
        };
        // The host keeps the earlier release of a game that did not change.
        let (game, draft) = self.look().await?;
        let same = draft.is_none() && game.candidate == self.order.candidate;
        self.order.release = game
            .release_id
            .filter(|_| same)
            .or_else(|| Some(release.into()));
        Ok(())
    }

    async fn launch(&mut self, release: &str) -> Result<(), Stop> {
        self.step(Step::Starting);
        let mut input = json!({"key":self.order.key,"release":release});
        if let Some(minimum) = self.order.minimum {
            input["room"] = json!({"minimum":minimum});
        }
        let (input, plan, seen) = self.plan(LAUNCH, input).await?;
        if self.order.undoes(&plan.impact.changes, release) {
            return Err(Stop::Undone(self.number().await));
        }
        if !seen {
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
        self.arrive(release, true).await
    }

    /// Wait until new rounds use this version. A game that was open and has
    /// no address any more was closed in the meantime.
    async fn arrive(&self, release: &str, open: bool) -> Result<(), Stop> {
        let mut misses = 0;
        let mut round = 0_u32;
        loop {
            match read::<Game>(&self.client, "game.get", &self.input()).await {
                Ok(game) => {
                    misses = 0;
                    if game.serves(release) {
                        return Ok(());
                    }
                    if open && game.host().is_none() {
                        return Err(Stop::Undone(self.number().await));
                    }
                    if game
                        .live
                        .as_ref()
                        .is_some_and(|live| live.state == "stopped")
                    {
                        return Err(Stop::Off);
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
            author: "account".into(),
            token: false,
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
        // Nobody can play on a server that somebody stopped.
        game.live.as_mut().unwrap().state = "stopped".into();
        assert!(!game.serves("six") && !game.starting("six"));
        game.live.as_mut().unwrap().state = "waiting".into();
        assert!(game.serves("six"));
    }

    #[test]
    fn a_game_that_somebody_closed_or_took_back_is_not_opened_again() {
        let order = Order::new(Goal::Update, &open("five", "five"), None);
        let mut changes = json!({
            "previous_room":{"host":"hill.localhost"},"previous_release":"five"
        });
        assert!(!order.undoes(&changes, "six"));
        // Another tab was faster with this very version.
        changes["previous_release"] = json!("six");
        assert!(!order.undoes(&changes, "six"));
        changes["previous_release"] = json!("four");
        assert!(order.undoes(&changes, "six"));
        changes = json!({"previous_room":null,"previous_release":"five"});
        assert!(order.undoes(&changes, "six"));
        let first = Order::new(Goal::Open, &game(), None);
        assert!(!first.undoes(&changes, "six"));
        assert_eq!(
            Stop::Undone(Some(6)).words(Goal::Update),
            "Someone closed this game or opened another version while the update ran. Version 6 is published, but players don’t have it."
        );
    }

    #[test]
    fn the_version_of_the_players_leaves_the_head_with_another_one() {
        let mut game = open("six", "six");
        let run = Run {
            goal: Goal::Update,
            step: Step::Done(Some(6)),
            saves: 0,
            order: Order::new(Goal::Update, &game, None),
            task: None,
            job: None,
        };
        let shown = |game: &Game| {
            crate::games::update::headline(Some(&run), true, game, None)
                .map(dioxus::ssr::render_element)
                .is_some_and(|html| html.contains("Players have version 6"))
        };
        assert!(shown(&game) && !shown(&open("seven", "seven")));
        game.live.as_mut().unwrap().state = "draining".into();
        assert!(!shown(&game));
        game.live.as_mut().unwrap().state = "failed".into();
        assert!(!shown(&game));
    }

    #[test]
    fn a_stop_goes_away_when_somebody_finished_the_job() {
        let mut game = open("five", "five");
        game.draft_id = Some("draft".into());
        let mut run = Run {
            goal: Goal::Update,
            step: Step::Stopped(Stop::NotStarted),
            saves: 0,
            order: Order::new(Goal::Update, &game, Some(draft(3))),
            task: None,
            job: None,
        };
        assert!(!run.overtaken(&game));
        assert!(!run.overtaken(&open("five", "six")));
        assert!(run.overtaken(&open("six", "six")));
        // The form still has rules that nobody saved.
        run.order.save = Some((json!({}), Box::new(game.clone())));
        assert!(!run.overtaken(&open("six", "six")));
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
    fn a_test_without_a_result_says_why() {
        assert_eq!(
            Stop::NoResult(None).words(Goal::Update),
            "The bot test ended without a result. Nothing changed for players. Try again."
        );
        let full = Stop::NoResult(Some("The test server is full.".into()));
        assert!(
            full.words(Goal::Update)
                .ends_with("The test server is full.")
        );
    }

    #[test]
    fn every_step_has_short_words() {
        let update = |step: Step| step.words(Goal::Update);
        assert_eq!(update(Step::Playing(Some(50))), "Bots are playing · 50%");
        assert_eq!(update(Step::Publishing), "Publishing");
        assert_eq!(update(Step::Starting), "Starting the new version");
        assert_eq!(update(Step::Done(Some(6))), "Players have version 6");
        assert_eq!(Step::Starting.words(Goal::Open), "Opening to players");
        for operation in [SAVE, TEST, LAUNCH] {
            assert!(missing(operation, Hands::Own).contains("Ask someone who may"));
        }
        // Only the author can hand a draft over, and only through a review.
        assert!(missing(PUBLISH, Hands::Own).contains("Send it for review in Content"));
        assert!(missing(PUBLISH, Hands::Foreign).contains("Whoever saved it"));
        assert!(missing(PUBLISH, Hands::Approved).contains("Ask someone who may"));
    }
}
