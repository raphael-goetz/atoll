//! The child process of the game lab. It reads a job from its directory, runs
//! the component there, and writes one JSON line per event to its output.
//!
//! A test plays the scenario tick by tick without a server first, twice for
//! the objective and twice for the failure path. Then a real arena server
//! loads the map on a loopback port and bots play the objective on it.

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, bail};
use atoll_control::GameRecord;
use atoll_game_host::{BuildError, GameHost, GameManifest, HostPolicy, MatchStatus};
use atoll_ops::games::{
    Act, Check, Expect, Finding, GuestManifest, Moment, MomentKind, Part, Scenario, Step,
};
use atoll_pumpkin::{Distro, Engine, EngineConfig, MatchTemplate, RunningEngine};
use atoll_server::games::MatchGames;
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::InstanceId;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::broadcast::error::RecvError,
    task::{JoinSet, block_in_place},
    time::{Instant, sleep},
};

use super::simulation::{self, Ears, Fault, Round, Timeline};

/// Hidden command of the executable.
pub(crate) const COMMAND: &str = "game-probe";
pub(super) const JOB: &str = "job.json";
pub(super) const COMPONENT: &str = "game.wasm";
pub(super) const WORLD: &str = "world";

/// Longest round on the server.
const PLAY: Duration = Duration::from_secs(12 * 60);
/// A walk that a teleport ends this early starts again: the message that
/// started it overtook the teleport.
const EARLY: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(25);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Job {
    /// Start one match and stop it.
    Check { manifest: GuestManifest },
    /// Play the scenario.
    Play {
        manifest: GuestManifest,
        scenario: Scenario,
        seed: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Line {
    Progress(u8),
    Done(Box<Finding>),
}

fn say(line: &Line) -> anyhow::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, line)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

/// Run the job in `dir`.
pub(crate) async fn run(dir: &Path) -> anyhow::Result<()> {
    // The host holds the other end. When it is gone, nobody wants the answer.
    std::thread::spawn(|| {
        let _ = io::stdin().lock().read_to_end(&mut Vec::new());
        std::process::exit(3);
    });
    let finding = answer(dir).await.unwrap_or_else(|error| {
        // The causes can name files of this host, so they stay out of the
        // report. The host drops this stream.
        eprintln!("{error:#}");
        Finding::failed(format!("this host could not run the game: {error}"), None)
    });
    say(&Line::Done(Box::new(finding.bounded())))
}

async fn answer(dir: &Path) -> anyhow::Result<Finding> {
    let job: Job = serde_json::from_slice(&fs::read(dir.join(JOB))?)?;
    let component = fs::read(dir.join(COMPONENT))?;
    Ok(match job {
        Job::Check { manifest } => match block_in_place(|| activate(&manifest, &component)) {
            Ok(_) => Finding {
                startup: Check::pass("a match started"),
                playability: Check::fail("did not run"),
                limit: None,
                timeline: Vec::new(),
            },
            Err(finding) => *finding,
        },
        Job::Play {
            manifest,
            scenario,
            seed,
        } => test(dir, &manifest, &component, &scenario, seed).await?,
    })
}

fn guest(manifest: &GuestManifest) -> Result<GameManifest, Box<Finding>> {
    serde_json::to_value(manifest)
        .and_then(serde_json::from_value)
        .map_err(|error| Box::new(Finding::failed(format!("invalid manifest: {error}"), None)))
}

fn refused(error: &BuildError) -> Box<Finding> {
    let detail = error.to_string();
    // A trial start reports its limit as text only.
    let limited = matches!(error, BuildError::Trial(_))
        && (detail.contains("fuel budget") || detail.contains("memory limit"));
    let limit = limited.then(|| detail.clone());
    Box::new(Finding::failed(detail, limit))
}

/// Load a component with every check of an arena, including one start. Like
/// every call of a guest it must not run on an async thread: what a guest
/// prints, for example the message of a panic, goes through a blocking call.
fn activate(manifest: &GuestManifest, component: &[u8]) -> Result<GameHost, Box<Finding>> {
    let host = GameHost::new(HostPolicy::default()).map_err(|error| refused(&error))?;
    host.activate(guest(manifest)?, component)
        .map_err(|error| refused(&error))?;
    Ok(host)
}

/// What the simulation proved.
struct Simulated {
    result: Result<Round, Fault>,
    timeline: Vec<Moment>,
}

fn simulate(
    host: &GameHost,
    manifest: &GuestManifest,
    scenario: &Scenario,
    seed: u64,
) -> Simulated {
    let play = |steps: &[Step], timeline: &mut Timeline| {
        simulation::play(
            host,
            &manifest.game,
            seed,
            scenario,
            steps,
            &manifest.settings,
            timeline,
        )
    };
    let mut objective = Timeline::new(Part::Objective, 100);
    let mut failure = Timeline::new(Part::Failure, 60);
    let mut result = play(&scenario.steps, &mut objective).and_then(|round| {
        proved(&round, scenario, true)?;
        let again = play(&scenario.steps, &mut Timeline::new(Part::Objective, 0))?;
        same(&round, &again, "objective")?;
        Ok(round)
    });
    if result.is_ok() {
        let failed = play(&scenario.failure, &mut failure).and_then(|round| {
            proved(&round, scenario, false)?;
            let again = play(&scenario.failure, &mut Timeline::new(Part::Failure, 0))?;
            same(&round, &again, "failure path")
        });
        if let Err(fault) = failed {
            result = Err(fault);
        }
    }
    let mut timeline = objective.moments;
    timeline.append(&mut failure.moments);
    Simulated { result, timeline }
}

fn fault<T>(detail: impl Into<String>) -> Result<T, Fault> {
    Err(Fault {
        detail: detail.into(),
        limit: None,
    })
}

/// Whether the winner is the one the scenario expects.
fn expected(expect: &Expect, winner: Option<&str>) -> bool {
    match expect {
        Expect::Winner { name } => {
            winner.is_some_and(|winner| name.as_deref().is_none_or(|name| name == winner))
        }
        Expect::Opponents { winner: name, .. } => winner == Some(name.as_str()),
    }
}

fn failure_winner(expect: &Expect) -> Option<&str> {
    match expect {
        Expect::Winner { .. } => None,
        Expect::Opponents { opponent, .. } => Some(opponent),
    }
}

fn proved(round: &Round, scenario: &Scenario, objective: bool) -> Result<(), Fault> {
    let path = if objective { "steps" } else { "failure" };
    if round.timers > 0 {
        return fault(format!(
            "{} timers still run after the round of {path}",
            round.timers
        ));
    }
    let winner = round.winner.as_deref();
    if objective && !expected(&scenario.expect, winner) {
        let ended = winner.map_or_else(|| "nobody won".into(), |winner| format!("{winner} won"));
        return match round.stuck {
            Some(step) => fault(format!("{ended}, and the bots were stuck at {path}/{step}")),
            None => fault(format!("{ended} instead of the expected winner")),
        };
    }
    let opponent = failure_winner(&scenario.expect);
    if !objective && winner != opponent {
        return fault(format!(
            "{} won on the failure path, expected {}",
            winner.unwrap_or("nobody"),
            opponent.unwrap_or("nobody")
        ));
    }
    if let Some(step) = round.stuck {
        return fault(format!("the round ended with the bots at {path}/{step}"));
    }
    Ok(())
}

#[test]
fn each_side_must_win_its_own_script() {
    let mut scenario = Scenario {
        players: 2,
        steps: Vec::new(),
        expect: Expect::Opponents {
            winner: "inside".into(),
            opponent: "outside".into(),
        },
        failure: Vec::new(),
    };
    let round = |winner: Option<&str>| Round {
        winner: winner.map(str::to_owned),
        ticks: 1,
        stuck: None,
        timers: 0,
        digest: blake3::hash(&[]),
    };
    let inside = round(Some("inside"));
    let outside = round(Some("outside"));
    let draw = round(None);
    assert!(proved(&inside, &scenario, true).is_ok());
    assert!(proved(&inside, &scenario, false).is_err());
    assert!(proved(&outside, &scenario, true).is_err());
    assert!(proved(&outside, &scenario, false).is_ok());
    assert!(proved(&draw, &scenario, false).is_err());
    scenario.expect = Expect::Winner {
        name: Some("inside".into()),
    };
    assert!(proved(&draw, &scenario, false).is_ok());
    assert!(proved(&outside, &scenario, false).is_err());
}

fn same(first: &Round, again: &Round, what: &str) -> Result<(), Fault> {
    if first == again {
        return Ok(());
    }
    fault(format!(
        "a replay of the {what} with the same seed had other effects"
    ))
}

async fn test(
    dir: &Path,
    manifest: &GuestManifest,
    component: &[u8],
    scenario: &Scenario,
    seed: u64,
) -> anyhow::Result<Finding> {
    let host = match block_in_place(|| activate(manifest, component)) {
        Ok(host) => host,
        Err(finding) => return Ok(*finding),
    };
    say(&Line::Progress(5))?;
    let simulated = block_in_place(|| simulate(&host, manifest, scenario, seed));
    drop(host);
    say(&Line::Progress(40))?;

    let ticks = simulated.result.as_ref().ok().map(|round| round.ticks);
    let server = on_server(dir, manifest, component, scenario, seed, ticks).await?;
    let mut timeline = simulated.timeline;
    timeline.extend(server.timeline);
    let (playability, limit) = match (simulated.result, server.played) {
        (Err(fault), _) => (Check::fail(fault.detail), fault.limit),
        (Ok(round), Some(Ok(()))) => (
            Check::pass(format!(
                "{} won after {} ticks and on a server, {} won on the failure path, replays agree",
                round.winner.as_deref().unwrap_or("nobody"),
                round.ticks,
                failure_winner(&scenario.expect).unwrap_or("nobody")
            )),
            None,
        ),
        (Ok(_), Some(Err(fault))) => (
            Check::fail(format!("on a server: {}", fault.detail)),
            fault.limit,
        ),
        (Ok(_), None) => (Check::fail("did not run on a server"), None),
    };
    Ok(Finding {
        startup: server.startup,
        playability,
        limit: limit.or(server.limit),
        timeline,
    })
}

struct Served {
    startup: Check,
    limit: Option<String>,
    /// Absent if the round was not played.
    played: Option<Result<(), Fault>>,
    timeline: Vec<Moment>,
}

fn arena(dir: &Path) -> EngineConfig {
    let mut config = Distro::Arena.settings();
    config.data_dir = dir.join("server");
    config.port = 0;
    config.online_mode = false;
    config.april_fools = false;
    config.view_distance = 2;
    config.simulation_distance = 2;
    config
}

/// Start a round on a real server. Play it to its end if the simulation took
/// `ticks`; otherwise only see whether it starts.
async fn on_server(
    dir: &Path,
    manifest: &GuestManifest,
    component: &[u8],
    scenario: &Scenario,
    seed: u64,
    ticks: Option<u64>,
) -> anyhow::Result<Served> {
    let server = Engine::start(arena(dir))
        .await
        .context("starting a server")?;
    let games = MatchGames::new(HostPolicy::default())?;
    let served = match guest(manifest) {
        Ok(guest) => {
            block_in_place(|| games.host().activate(guest, component))?;
            host_round(dir, &server, &games, manifest, scenario, seed, ticks).await
        }
        Err(finding) => bail!("{}", finding.startup.detail),
    };
    let stopped = server.shutdown().await;
    let served = served?;
    stopped.context("stopping the server")?;
    Ok(served)
}

async fn host_round(
    dir: &Path,
    server: &RunningEngine,
    games: &Arc<MatchGames>,
    manifest: &GuestManifest,
    scenario: &Scenario,
    seed: u64,
    ticks: Option<u64>,
) -> anyhow::Result<Served> {
    // Results end in the directory that is deleted with the run.
    let results = dir.join("results");
    games
        .results()
        .set_dir(results.clone(), (InstanceId::generate(), 1));
    let id = server
        .create_match(MatchTemplate {
            map: "test".into(),
            map_id: None,
            revision: 1,
            snapshot: Some(dir.join(WORLD)),
        })
        .await
        .context("loading the map")?
        .id;
    if let Err(error) = block_in_place(|| games.attach(id, seed, &manifest.game)) {
        let fault = Fault::start(error);
        return Ok(Served {
            startup: Check::fail(fault.detail),
            limit: fault.limit,
            played: None,
            timeline: Vec::new(),
        });
    }
    let driver = games.spawn(server.commands());
    let log = Log::new();
    let mut players = Vec::new();
    for index in 0..usize::from(scenario.players) {
        let name = simulation::name(index);
        server.place_player(simulation::offline_uuid(&name), id)?;
        let bot = Bot::connect(server.local_addr(), BotOptions::named(name.clone()))
            .await
            .context("connecting a bot")?;
        players.push(Player::new(bot, name, index == 0, log.clone()));
    }
    // The game learns about its players at the next tick.
    let status = || games.status(id).unwrap_or(MatchStatus::Running);
    let joined = Instant::now() + Duration::from_secs(10);
    while games.with(id, |game| game.players().len()) < Some(players.len())
        && status() == MatchStatus::Running
        && Instant::now() < joined
    {
        sleep(POLL).await;
    }
    say(&Line::Progress(50))?;
    log.note(MomentKind::Transition, "round started");
    block_in_place(|| games.start_round(id));
    // A round that breaks on its first ticks did not start.
    sleep(Duration::from_secs(1)).await;
    let (startup, limit) = match status() {
        MatchStatus::Running => (Check::pass("a server started a round with bots"), None),
        MatchStatus::Ended(reason) => {
            let fault = Fault::ended(&reason);
            (Check::fail(fault.detail), fault.limit)
        }
    };
    let played = match ticks {
        Some(ticks) if startup.passed => {
            let expected = Duration::from_millis(ticks.saturating_mul(50));
            let limit = (expected * 2 + Duration::from_secs(60)).min(PLAY);
            let deadline = Instant::now() + limit;
            let steps = play(&mut players, scenario, manifest, deadline).await;
            // The last message can arrive before the round is sealed.
            while steps.is_ok()
                && status() == MatchStatus::Running
                && games.with(id, |game| game.round_active()) == Some(true)
                && Instant::now() < deadline
            {
                sleep(POLL).await;
            }
            Some(match status() {
                MatchStatus::Ended(reason) => Err(Fault::ended(&reason)),
                MatchStatus::Running => {
                    steps.and_then(|()| verdict(&results, scenario, limit, &log))
                }
            })
        }
        _ => None,
    };
    driver.abort();
    block_in_place(|| games.detach(id));
    say(&Line::Progress(90))?;
    Ok(Served {
        startup,
        limit,
        played,
        timeline: log.take(),
    })
}

/// Compare the sealed result with the expected winner.
fn verdict(results: &Path, scenario: &Scenario, limit: Duration, log: &Log) -> Result<(), Fault> {
    let sealed = fs::read_dir(results).ok().and_then(|files| {
        files
            .filter_map(|file| file.ok().map(|file| file.path()))
            .find(|path| path.extension().is_some_and(|kind| kind == "json"))
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<GameRecord>(&bytes).ok())
    });
    let Some(record) = sealed else {
        return Err(Fault {
            detail: "the round never ended".into(),
            limit: Some(format!("time: {} seconds", limit.as_secs())),
        });
    };
    let winner = record.winner.as_deref();
    let shown = winner.unwrap_or("nobody");
    log.note(MomentKind::Transition, &format!("round ended, {shown} won"));
    if expected(&scenario.expect, winner) {
        Ok(())
    } else {
        fault(format!("{shown} won instead of the expected winner"))
    }
}

/// The timeline of the run on the server, shared by the listeners.
#[derive(Clone)]
struct Log(Arc<Mutex<Timeline>>, Instant);

impl Log {
    fn new() -> Self {
        let timeline = Timeline::new(Part::Server, 80);
        Self(Arc::new(Mutex::new(timeline)), Instant::now())
    }

    fn note(&self, kind: MomentKind, text: &str) {
        // Ticks of 50 ms since the bots connected.
        let tick = u64::try_from(self.1.elapsed().as_millis() / 50).unwrap_or(u64::MAX);
        let mut timeline = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        timeline.note(tick, kind, text);
    }

    fn take(&self) -> Vec<Moment> {
        let mut timeline = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut timeline.moments)
    }
}

// The simulation looks along each walk. A position-only packet leaves
// the server's view pointing along the previous corridor.
fn walk_view([a, b, c]: [f64; 3], [x, y, z]: [f64; 3]) -> Option<(f32, f32)> {
    let (dx, dy, dz) = (x - a, y - b, z - c);
    let horizontal = dx.hypot(dz);
    (horizontal > 0.0 || dy != 0.0).then(|| {
        (
            -dx.atan2(dz).to_degrees() as f32,
            -dy.atan2(horizontal).to_degrees() as f32,
        )
    })
}

#[test]
fn a_short_approach_faces_the_wall_and_a_stop_preserves_aim() {
    let at = [0.5, 64.0, 0.5];
    assert_eq!(walk_view(at, at), None);
    assert_eq!(walk_view(at, [0.625, 64.0, 0.5]), Some((-90.0, 0.0)));
    assert_eq!(walk_view(at, [0.5, 64.0, 0.625]), Some((0.0, 0.0)));
    assert_eq!(walk_view(at, [0.5, 65.0, 1.5]), Some((0.0, -45.0)));
}

struct Player {
    bot: Bot,
    facing: (f32, f32),
    ears: Arc<Mutex<Ears>>,
    listener: tokio::task::JoinHandle<()>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

impl Player {
    /// Listen to everything a bot is told. Only the first bot writes to the
    /// timeline, or every message to all would be there once per bot.
    fn new(mut bot: Bot, name: String, writes: bool, log: Log) -> Self {
        let ears = Arc::new(Mutex::new(Ears::default()));
        let (heard, mut events) = (ears.clone(), bot.events().resubscribe());
        let listener = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(BotEvent::SystemMessage(text)) => {
                        if writes {
                            log.note(MomentKind::Message, &format!("to {name}: {text}"));
                        }
                        heard
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(&text);
                    }
                    Ok(BotEvent::Disconnect { reason }) => {
                        log.note(
                            MomentKind::Transition,
                            &format!("{name} was disconnected: {reason}"),
                        );
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        Self {
            bot,
            facing: (0.0, 0.0),
            ears,
            listener,
        }
    }

    fn told(&self, text: &str) -> bool {
        let ears = self.ears.lock().unwrap_or_else(PoisonError::into_inner);
        ears.told(text)
    }

    async fn act(&mut self, act: &Act, manifest: &GuestManifest) -> Result<(), BotError> {
        match act {
            Act::Walk { to } => {
                let Some([x, y, z]) = to.position(&manifest.settings) else {
                    return Ok(());
                };
                if let Some(view) = walk_view(self.bot.position(), [x, y, z]) {
                    self.facing = view;
                    self.bot.look(self.facing.0, self.facing.1).await?;
                }
                let started = Instant::now();
                loop {
                    match self.bot.move_to(x, y, z).await {
                        // The game moved the bot, which ends the walk.
                        Err(BotError::MovementInterrupted) if started.elapsed() >= EARLY => {
                            return Ok(());
                        }
                        Err(BotError::MovementInterrupted) => {}
                        done => return done,
                    }
                }
            }
            Act::Hear { text } => loop {
                {
                    let mut ears = self.ears.lock().unwrap_or_else(PoisonError::into_inner);
                    if ears.hear(text) {
                        return Ok(());
                    }
                }
                sleep(POLL).await;
            },
            Act::Wait { ticks } => {
                sleep(Duration::from_millis(u64::from(*ticks) * 50)).await;
                Ok(())
            }
        }
    }
}

/// Let the bots do the steps of the objective, together at each step.
async fn play(
    players: &mut Vec<Player>,
    scenario: &Scenario,
    manifest: &GuestManifest,
    deadline: Instant,
) -> Result<(), Fault> {
    let shared = Arc::new(manifest.clone());
    for (index, step) in scenario.steps.iter().enumerate() {
        let mut acting = JoinSet::new();
        let mut idle = Vec::new();
        for (place, mut player) in std::mem::take(players).into_iter().enumerate() {
            if step.told.as_ref().is_some_and(|text| !player.told(text)) {
                idle.push((place, player));
                continue;
            }
            let (act, manifest) = (step.act.clone(), shared.clone());
            acting.spawn(async move {
                let done = tokio::time::timeout_at(deadline, player.act(&act, &manifest)).await;
                (place, player, done)
            });
        }
        let mut failed = None;
        while let Some(finished) = acting.join_next().await {
            let Ok((place, player, done)) = finished else {
                return fault("a bot stopped");
            };
            idle.push((place, player));
            match done {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failed = Some((error.to_string(), None)),
                Err(_) => {
                    failed = Some((
                        "out of time".to_owned(),
                        Some("time of the round on a server".to_owned()),
                    ));
                }
            }
        }
        idle.sort_by_key(|(place, _)| *place);
        players.extend(idle.into_iter().map(|(_, player)| player));
        if let Some((why, limit)) = failed {
            return Err(Fault {
                detail: format!("the bots stopped at steps/{index}: {why}"),
                limit,
            });
        }
    }
    Ok(())
}
