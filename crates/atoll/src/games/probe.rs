//! The child process of the game lab. It reads a job from its directory, runs
//! the component there, and writes one JSON line per event to its output.
//!
//! A test plays the scenario tick by tick without a server first, twice for
//! the objective and twice for the failure path. Then a real arena server
//! loads the map on a loopback port and bots play the objective on it.

use std::{
    collections::{BTreeMap, BTreeSet},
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
    Act, Check, Expect, Finding, GuestManifest, Moment, MomentKind, Part, Scenario, Step, Trial,
    TrialItems,
};
use atoll_pumpkin::{
    CommandQueue, Distro, Engine, EngineConfig, MatchId, MatchTemplate, RunningEngine,
};
use atoll_server::games::MatchGames;
use atoll_testkit::{Bot, BotError, BotEvent, BotOptions};
use atoll_types::InstanceId;
use atoll_wire::{effects::Effect, hud::HudPacket, items::ItemPacket, sounds::SoundPacket};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{broadcast::error::RecvError, watch},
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
    Play(Box<Play>),
}

// The parent has already exported the world and component. Keep their blob
// IDs out of the probe protocol so existing play jobs still deserialize.
#[derive(Serialize, Deserialize)]
pub(super) struct Play {
    manifest: GuestManifest,
    scenario: Scenario,
    seed: u64,
    #[serde(default)]
    dynamic_light: bool,
    #[serde(default)]
    items: Option<TrialItems>,
}

impl From<Trial> for Job {
    fn from(trial: Trial) -> Self {
        Self::Play(Box::new(Play {
            manifest: trial.manifest,
            scenario: trial.scenario,
            seed: trial.seed,
            dynamic_light: trial.dynamic_light,
            items: trial.items,
        }))
    }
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
            Ok(host) => Finding {
                startup: Check::pass("a match started"),
                playability: Check::fail("did not run"),
                limit: None,
                timeline: import_warnings(&host, &manifest),
            },
            Err(finding) => *finding,
        },
        Job::Play(trial) => test(dir, &trial, &component).await?,
    })
}

/// Surface every missing grant at validation time, even when the
/// scenario never reaches the code that uses the interface.
fn import_warnings(host: &GameHost, manifest: &GuestManifest) -> Vec<Moment> {
    let Some(build) = host.active(&manifest.game) else {
        return Vec::new();
    };
    build
        .ungranted_imports()
        .iter()
        .map(|cap| Moment {
            part: Part::Objective,
            tick: 0,
            kind: MomentKind::Message,
            text: format!(
                "The component imports {cap} without a grant. Calls to {cap} will be denied."
            ),
        })
        .collect()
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
    let host = GameHost::new(HostPolicy::default())
        .map_err(|error| refused(&error))?
        .with_block_states(atoll_pumpkin::game_block_state);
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
    objective.moments = import_warnings(host, manifest);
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

async fn test(dir: &Path, trial: &Play, component: &[u8]) -> anyhow::Result<Finding> {
    let (manifest, scenario, seed) = (&trial.manifest, &trial.scenario, trial.seed);
    let host = match block_in_place(|| activate(manifest, component)) {
        Ok(host) => host,
        Err(finding) => return Ok(*finding),
    };
    say(&Line::Progress(5))?;
    let simulated = block_in_place(|| simulate(&host, manifest, scenario, seed));
    drop(host);
    say(&Line::Progress(40))?;

    let ticks = simulated.result.as_ref().ok().map(|round| round.ticks);
    let server = on_server(dir, trial, component, ticks).await?;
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
    trial: &Play,
    component: &[u8],
    ticks: Option<u64>,
) -> anyhow::Result<Served> {
    let (manifest, scenario, seed) = (&trial.manifest, &trial.scenario, trial.seed);
    let items = trial
        .items
        .as_ref()
        .map(|items| items.registry())
        .transpose()?;
    let mut config = arena(dir);
    config.capabilities.dynamic_light = trial.dynamic_light;
    let server = Engine::start(config).await.context("starting a server")?;
    let games = MatchGames::new(HostPolicy::default())?;
    let served = async {
        if let Some(items) = items {
            server.install_items(Arc::new(items), "en").await?;
        }
        let guest =
            guest(manifest).map_err(|finding| anyhow::anyhow!("{}", finding.startup.detail))?;
        block_in_place(|| games.host().activate(guest, component))?;
        host_round(dir, &server, &games, manifest, scenario, seed, ticks).await
    }
    .await;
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
    let commands = server.commands();
    let marker = uuid::Uuid::new_v4().to_string();
    let log = Log::new();
    let mut players = Vec::new();
    let status = || games.status(id).unwrap_or(MatchStatus::Running);
    for index in 0..usize::from(scenario.players) {
        let name = simulation::name(index);
        server.place_player(simulation::offline_uuid(&name), id)?;
        let options = BotOptions {
            observe_effects: true,
            observe_sounds: true,
            ..BotOptions::named(name.clone())
        };
        let bot = Bot::connect(server.local_addr(), options)
            .await
            .context("connecting a bot")?;
        players.push(Player::new(bot, name, log.clone(), marker.clone()));
        // Subscribe before the first join callback, in script order. A game
        // can give the first player a special role, and hit targets use it.
        tokio::time::timeout(Duration::from_secs(10), async {
            while games.with(id, |game| game.players().len()) < Some(players.len())
                && status() == MatchStatus::Running
            {
                games.step(&commands).await?;
            }
            anyhow::Ok(())
        })
        .await
        .context("a bot did not join the match in time")??;
    }
    say(&Line::Progress(50))?;
    log.note(MomentKind::Transition, "round started");
    block_in_place(|| games.start_round(id));
    // The first step collects round-start effects. The next applies them to
    // the engine. A selector such as `told` can now use the actual delivery.
    games.step(&commands).await?;
    games.step(&commands).await?;
    observe_boundary(&commands, id, &marker, &mut players).await?;
    let (startup, limit) = match status() {
        MatchStatus::Running => (Check::pass("a server started a round with bots"), None),
        MatchStatus::Ended(reason) => {
            let fault = Fault::ended(&reason);
            (Check::fail(fault.detail), fault.limit)
        }
    };
    let driver = games.spawn(commands.clone());
    let played = match ticks {
        Some(ticks) if startup.passed => {
            let expected = Duration::from_millis(ticks.saturating_mul(50));
            let limit = (expected * 2 + Duration::from_secs(60)).min(PLAY);
            let deadline = Instant::now() + limit;
            let steps = play(&mut players, scenario, manifest, deadline).await;
            // The last message can arrive before the round is sealed and saved.
            while steps.is_ok()
                && status() == MatchStatus::Running
                && (games.with(id, |game| game.round_active()) == Some(true)
                    || games.pending_results() != 0)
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
    let _ = driver.await;
    // The round can be sealed while its last effects are still pending.
    // Apply those before detach replaces pending work with cleanup.
    games.step(&commands).await?;
    block_in_place(|| games.detach(id));
    if let Some(lines) = games.log(id) {
        for line in lines {
            log.diagnostic(&line);
        }
    }
    games.step(&commands).await?;
    observe_boundary(&commands, id, &marker, &mut players).await?;
    say(&Line::Progress(90))?;
    Ok(Served {
        startup,
        limit,
        played,
        timeline: log.take(),
    })
}

/// Each bot receives this private marker after the game's packets on the
/// same socket. Wait for its listener, including on an otherwise quiet bot.
async fn observe_boundary(
    commands: &CommandQueue,
    id: MatchId,
    marker: &str,
    players: &mut [Player],
) -> anyhow::Result<()> {
    let marker = marker.to_owned();
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_, sent) = commands
            .try_enqueue(move |ctx| ctx.broadcast_to_match(id, marker))?
            .wait()
            .await?;
        if sent != players.len() {
            bail!("a bot left the match before receiving the game's output");
        }
        for player in players {
            player
                .observed
                .changed()
                .await
                .context("a bot stopped listening")?;
        }
        anyhow::Ok(())
    })
    .await
    .context("a bot did not receive the game's output in time")?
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
    if record.outcome != atoll_control::RoundEnd::Finished {
        return fault("the objective round was aborted");
    }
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
struct Log(Arc<Mutex<Live>>, Instant);

struct Live {
    timeline: Timeline,
    names: BTreeMap<i32, String>,
}

impl Log {
    fn new() -> Self {
        let live = Live {
            timeline: Timeline::new(Part::Server, 80),
            names: BTreeMap::new(),
        };
        Self(Arc::new(Mutex::new(live)), Instant::now())
    }

    fn register(&self, entity: i32, name: &str) {
        let mut live = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        live.names.insert(entity, name.into());
    }

    fn diagnostic(&self, line: &str) {
        let tick = u64::try_from(self.1.elapsed().as_millis() / 50).unwrap_or(u64::MAX);
        let mut live = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        live.timeline.diagnostic(tick, line);
    }

    fn note(&self, kind: MomentKind, text: &str) {
        // Ticks of 50 ms since the bots connected.
        let tick = u64::try_from(self.1.elapsed().as_millis() / 50).unwrap_or(u64::MAX);
        let mut live = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        live.timeline.note(tick, kind, text);
    }

    fn effect(&self, viewer: &str, effect: Effect, glowing: &mut BTreeSet<i32>) {
        let player = |id| {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .names
                .get(&id)
                .cloned()
        };
        match effect {
            Effect::Particles { kind, count } => self.note(
                MomentKind::Particles,
                &format!("{viewer} sees {count} {kind} particles"),
            ),
            Effect::Spawned {
                kind: "lightning_bolt",
                ..
            } => self.note(MomentKind::Rules, &format!("{viewer} sees lightning")),
            Effect::Condition {
                entity_id,
                name,
                active,
            } => {
                let Some(subject) = player(entity_id) else {
                    return;
                };
                let what = match active {
                    Some((level, ticks)) => format!("{name} level {level} for {ticks} ticks"),
                    None => format!("{name} removed"),
                };
                self.note(
                    MomentKind::Player,
                    &format!("{viewer} sees {what} on {subject}"),
                );
            }
            Effect::Flags {
                entity_id,
                glowing: on,
            } => {
                let Some(subject) = player(entity_id) else {
                    return;
                };
                // Ordinary movement can also update these flags. Report
                // only the moments the outline appears or disappears.
                if on && glowing.insert(entity_id) {
                    self.note(MomentKind::Player, &format!("{viewer} sees {subject} glow"));
                } else if !on && glowing.remove(&entity_id) {
                    self.note(
                        MomentKind::Player,
                        &format!("{viewer} sees {subject} stop glowing"),
                    );
                }
            }
            Effect::Damage { entity_id } => {
                if let Some(subject) = player(entity_id) {
                    self.note(
                        MomentKind::Player,
                        &format!("{viewer} sees {subject} take damage"),
                    );
                }
            }
            _ => {}
        }
    }

    fn take(&self) -> Vec<Moment> {
        let mut live = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut live.timeline, Timeline::new(Part::Server, 80)).moments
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
    observed: watch::Receiver<()>,
    listener: tokio::task::JoinHandle<()>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

/// Only an exact system marker acknowledges the boundary. It must not
/// appear in the report or satisfy a guest message selector.
fn notice<'a>(
    event: &'a BotEvent,
    marker: &str,
    arrived: &watch::Sender<()>,
) -> Option<(MomentKind, &'static str, &'a str)> {
    match event {
        BotEvent::SystemMessage(text) if text == marker => {
            arrived.send_replace(());
            None
        }
        BotEvent::SystemMessage(text) => Some((MomentKind::Message, "message", text)),
        BotEvent::Heard(SoundPacket::Play { name, .. }) => Some((MomentKind::Sound, "sound", name)),
        BotEvent::Hud(packet) => {
            let (kind, text) = match packet {
                HudPacket::Title(text) => ("title", text),
                HudPacket::Subtitle(text) => ("subtitle", text),
                HudPacket::ActionBar(text) => ("action bar", text),
                HudPacket::BossAdded { title, .. } | HudPacket::BossTitle { title, .. } => {
                    ("boss bar", title)
                }
                _ => return None,
            };
            Some((MomentKind::Screen, kind, text))
        }
        _ => None,
    }
}

impl Player {
    /// Keep a private stream per bot. A title visible only to the second bot
    /// must neither disappear from the report nor unblock the first one.
    fn new(mut bot: Bot, name: String, log: Log, marker: String) -> Self {
        log.register(bot.entity_id(), &name);
        let ears = Arc::new(Mutex::new(Ears::default()));
        let (heard, mut events) = (ears.clone(), bot.events().resubscribe());
        let (arrived, observed) = watch::channel(());
        let listener = tokio::spawn(async move {
            let mut glowing = BTreeSet::new();
            let mut displays = BTreeMap::new();
            loop {
                match events.recv().await {
                    Ok(BotEvent::Heard(SoundPacket::Stop { name: sound, .. })) => log.note(
                        MomentKind::Sound,
                        &format!("{name} stops {}", sound.as_deref().unwrap_or("all sounds")),
                    ),
                    Ok(BotEvent::Hud(HudPacket::ClearTitles)) => {
                        log.note(MomentKind::Screen, &format!("{name} clears the title"))
                    }
                    Ok(BotEvent::Hud(HudPacket::BossRemoved(_))) => {
                        log.note(MomentKind::Screen, &format!("{name} loses a boss bar"))
                    }
                    Ok(BotEvent::Effect(effect)) => log.effect(&name, effect, &mut glowing),
                    Ok(BotEvent::DisplaySpawned {
                        entity_id,
                        uuid,
                        position,
                    }) => {
                        if let Some(slot) = atoll_pumpkin::game_prop_slot(uuid) {
                            displays.insert(entity_id, (slot, position));
                        }
                    }
                    Ok(BotEvent::DisplayData { entity_id, data }) => {
                        let Some(&(slot, anchor)) = displays.get(&entity_id) else {
                            continue;
                        };
                        let Some(offset) = data.translation else {
                            continue;
                        };
                        let target = std::array::from_fn(|i| anchor[i] + f64::from(offset[i]));
                        let mut ears = heard.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(item) = data.item {
                            log.note(
                                MomentKind::Figure,
                                &format!("prop {slot} to {name}: {item} at {target:?}"),
                            );
                            ears.props.insert(slot, (item, target));
                        } else if let Some((_, at)) = ears.props.get_mut(&slot) {
                            *at = target;
                            let ticks = data.duration.unwrap_or_default();
                            log.note(
                                MomentKind::Figure,
                                &format!(
                                    "prop {slot} for {name} moves to {target:?} in {ticks} ticks"
                                ),
                            );
                        }
                    }
                    Ok(BotEvent::EntitiesRemoved(ids)) => {
                        for id in ids {
                            glowing.remove(&id);
                            if let Some((slot, _)) = displays.remove(&id) {
                                heard
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .props
                                    .remove(&slot);
                                log.note(
                                    MomentKind::Figure,
                                    &format!("remove prop {slot} for {name}"),
                                );
                            }
                        }
                    }
                    Ok(BotEvent::Item(ItemPacket::Cooldown { group, ticks })) => log.note(
                        MomentKind::Kit,
                        &format!("{name} sees a {ticks} tick cooldown on {group}"),
                    ),
                    Ok(BotEvent::GameMode(mode)) => log.note(
                        MomentKind::Player,
                        &format!("{name} enters game mode {mode}"),
                    ),
                    Ok(BotEvent::Disconnect { reason }) => {
                        log.note(
                            MomentKind::Transition,
                            &format!("{name} was disconnected: {reason}"),
                        );
                        break;
                    }
                    Ok(event) => {
                        if let Some((kind, label, text)) = notice(&event, &marker, &arrived) {
                            log.note(kind, &format!("{label} to {name}: {text}"));
                            heard
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(text);
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        log.note(
                            MomentKind::Transition,
                            &format!("{name} missed game output"),
                        );
                        break;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        Self {
            bot,
            facing: (0.0, 0.0),
            ears,
            observed,
            listener,
        }
    }

    fn told(&self, text: &str) -> bool {
        let ears = self.ears.lock().unwrap_or_else(PoisonError::into_inner);
        ears.told(text)
    }

    async fn act(
        &mut self,
        act: &Act,
        manifest: &GuestManifest,
        sequence: i32,
        target: Option<i32>,
    ) -> Result<(), BotError> {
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
                if self.observed.has_changed().is_err() {
                    return Err(BotError::Closed);
                }
                {
                    let mut ears = self.ears.lock().unwrap_or_else(PoisonError::into_inner);
                    if ears.hear(text) {
                        return Ok(());
                    }
                }
                sleep(POLL).await;
            },
            Act::SeeProp { slot, item, at } => {
                let destination = at.as_ref().and_then(|p| p.position(&manifest.settings));
                loop {
                    if self.observed.has_changed().is_err() {
                        return Err(BotError::Closed);
                    }
                    if self
                        .ears
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .sees_prop(*slot, item.as_deref(), destination)
                    {
                        return Ok(());
                    }
                    sleep(POLL).await;
                }
            }
            Act::Wait { ticks } => {
                sleep(Duration::from_millis(u64::from(*ticks) * 50)).await;
                Ok(())
            }
            Act::UseItem { slot } => {
                let offhand = *slot == 40;
                if !offhand {
                    self.bot.select_hotbar(i16::from(*slot)).await?;
                }
                self.bot.use_item(i32::from(offhand), sequence).await
            }
            Act::UseBlock { at } => {
                let pos = at
                    .block(&manifest.settings)
                    .ok_or(atoll_wire::WireError::Invalid("invalid block target"))?;
                self.bot.use_item_on(pos, sequence).await?;
                self.bot
                    .use_item_on_with_hand(pos, sequence + 1, true)
                    .await
            }
            Act::Hit { .. } => {
                let entity =
                    target.ok_or(atoll_wire::WireError::Invalid("invalid player target"))?;
                self.bot.attack(entity).await
            }
        }
    }
}

/// A vanilla block click can send a second packet with the next sequence
/// number. Leave that number free so consecutive script steps always count
/// as separate clicks, even in the same tick. A script has at most 256 steps.
fn click_sequence(step: usize) -> i32 {
    i32::try_from((step + 1) * 2).unwrap_or(i32::MAX)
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
        let target = match step.act {
            Act::Hit { target } => usize::from(target)
                .checked_sub(1)
                .and_then(|i| players.get(i))
                .map(|p| p.bot.entity_id()),
            _ => None,
        };
        let sequence = click_sequence(index);
        let mut acting = JoinSet::new();
        let mut idle = Vec::new();
        for (place, mut player) in std::mem::take(players).into_iter().enumerate() {
            if target == Some(player.bot.entity_id())
                || step.told.as_ref().is_some_and(|text| !player.told(text))
            {
                idle.push((place, player));
                continue;
            }
            let (act, manifest) = (step.act.clone(), shared.clone());
            acting.spawn(async move {
                let done = tokio::time::timeout_at(
                    deadline,
                    player.act(&act, &manifest, sequence, target),
                )
                .await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scripted_click_leaves_room_for_the_block_click_follow_up() {
        for step in 1..256 {
            let follow_up = click_sequence(step - 1) + 1;
            assert!(click_sequence(step) > follow_up);
        }
    }

    #[test]
    fn only_a_private_system_marker_acknowledges_delivery() {
        let (arrived, mut observed) = watch::channel(());
        let packet = |event: &BotEvent| notice(event, "marker", &arrived).is_some();
        assert!(packet(&BotEvent::Hud(HudPacket::Title("marker".into()))));
        assert!(packet(&BotEvent::SystemMessage("a marker".into())));
        for _ in 0..2 {
            assert!(matches!(observed.has_changed(), Ok(false)));
            assert!(!packet(&BotEvent::SystemMessage("marker".into())));
            assert!(matches!(observed.has_changed(), Ok(true)));
            drop(observed.borrow_and_update());
        }
    }

    #[test]
    fn a_full_server_timeline_preserves_the_latest_delivery_diagnostics() {
        let log = Log::new();
        for _ in 0..100 {
            log.note(MomentKind::Message, "ordinary");
        }
        for _ in 0..20 {
            log.note(MomentKind::Transition, "transition");
        }
        for n in 0..32 {
            log.diagnostic(&format!("Dropped prop {n}"));
        }
        let moments = log.take();
        assert_eq!(moments.len(), 80);
        assert_eq!(moments[72].text, "Game log: Dropped prop 24");
        assert_eq!(moments[79].text, "Game log: Dropped prop 31");
    }

    #[test]
    fn the_server_timeline_names_both_the_subject_and_the_viewer() {
        let log = Log::new();
        let mut glowing = BTreeSet::new();
        log.register(5, "Bot1");
        log.register(7, "Bot2");
        let flags = |glowing| Effect::Flags {
            entity_id: 5,
            glowing,
        };
        for on in [false, true, true, false] {
            log.effect("Bot2", flags(on), &mut glowing);
        }
        let speed = Effect::Condition {
            entity_id: 5,
            name: "minecraft:speed",
            active: Some((2, 40)),
        };
        log.effect("Bot1", speed, &mut glowing);
        let texts: Vec<_> = log.take().into_iter().map(|m| m.text).collect();
        assert_eq!(
            texts,
            [
                "Bot2 sees Bot1 glow",
                "Bot2 sees Bot1 stop glowing",
                "Bot1 sees minecraft:speed level 2 for 40 ticks on Bot1",
            ]
        );
    }

    use atoll_game_host::{RoundOutcome, RoundRecord, RoundResult};
    use atoll_server::games::ResultFiles;

    #[test]
    fn an_aborted_objective_cannot_pass_with_the_expected_winner() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let scenario = Scenario {
            players: 1,
            steps: vec![],
            expect: Expect::Winner {
                name: Some("red".into()),
            },
            failure: vec![],
        };
        let mut round = RoundRecord {
            sealed_at: None,
            result_at: None,
            sessions: vec![],
            match_id: 1,
            game: "fixture".into(),
            version: "1".into(),
            digest: "ab".repeat(32),
            round: 1,
            outcome: RoundOutcome::Aborted,
            result: Some(RoundResult {
                winner: Some("red".into()),
                winner_player: None,
                placements: vec![],
                summary: String::new(),
            }),
            stats: Default::default(),
        };
        for outcome in [RoundOutcome::Aborted, RoundOutcome::Finished] {
            round.outcome = outcome;
            let record = ResultFiles::record(&round, (InstanceId::generate(), 1));
            fs::write(dir.path().join("round.json"), serde_json::to_vec(&record)?)?;
            let result = verdict(dir.path(), &scenario, PLAY, &Log::new());
            assert_eq!(result.is_ok(), outcome == RoundOutcome::Finished);
        }
        Ok(())
    }
}
