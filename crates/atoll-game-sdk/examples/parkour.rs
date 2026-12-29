//! Parkour: a reference course with per-player runs and best times.
//!
//! Every player starts on the spawn inside the start zone. A run starts when
//! the player leaves the start zone and is timed in match ticks. Checkpoint
//! zones must be reached in order; the finish zone ends the run once every
//! checkpoint was reached. A player who drops below the fall height returns to
//! the last checkpoint reached (or the spawn) and keeps the running time.
//! Running players see their time every `progress` ticks. After a finish the
//! player goes back to the spawn for the next run.
//!
//! The round ends when every player finished `runs` runs or after
//! `time_limit` ticks. If every player leaves, it ends as soon as one of them
//! had finished a run. The committed result ranks the players still present by
//! their best time of the round. Each new best time is recorded when its run
//! finishes, as the statistic `best_ticks` (one total per player and round),
//! so a player who leaves keeps it. `game.results.best` with
//! `stat = best_ticks` reads a player's best time over every stored round,
//! across server restarts.
//!
//! The course takes [`MAX_PLAYERS`] players at a time, which keeps the busiest
//! tick within the host's limits per callback. Anyone who joins after that is
//! told so and takes the next place that frees up.
//!
//! Everything comes from the game definition (CMS settings): `spawn`
//! (`x y z`), the zones `start`, `checkpoint.1` to `checkpoint.N` and
//! `finish` (`x1 y1 z1 x2 y2 z2`), `fall_y` (a height), `runs` (1),
//! `progress` ticks (20), `time_limit` ticks (12000), `grace` ticks after a
//! fall (10), and the texts `text.ready`, `text.start`, `text.timer`
//! (`{ticks}`), `text.checkpoint` (`{n}`, `{ticks}`), `text.fall` (`{n}`),
//! `text.finish` (`{player}`, `{ticks}`), `text.best` (`{ticks}`),
//! `text.done` and `text.full` (`{max}`). Other statistics: `runs` and `falls`.
//! Capabilities: messages, teleport, stats, results, positions.

use std::collections::{BTreeMap, BTreeSet};

use atoll_game_sdk::{
    Ctx, Game, PlayerId, RoundOutcome, Vec3,
    cooldowns::{Cooldowns, Countdown},
    error_name,
    progress::{Outcome, add_stat},
    zones::Zone,
};

/// Players on the course at once. The host allows 64 effects per callback and
/// a finished run costs three, so 21 players may even finish in one tick.
const MAX_PLAYERS: usize = 21;

#[derive(Clone, Copy, Debug, Default)]
enum Run {
    /// Waiting for the player to stand in the start zone.
    #[default]
    Unarmed,
    /// In the start zone; leaving it starts a run.
    Armed,
    /// Timed run since `started`; `reached` checkpoints so far.
    Running { started: u64, reached: usize },
}

#[derive(Clone, Copy, Debug, Default)]
struct Runner {
    run: Run,
    finished: u32,
    best: Option<u64>,
}

struct Parkour {
    spawn: Vec3,
    start: Zone,
    checkpoints: Vec<Zone>,
    finish: Zone,
    fall_y: f64,
    runs: u32,
    progress: u64,
    grace: u64,
    clock: Countdown,
    falls: Cooldowns,
    runners: BTreeMap<PlayerId, Runner>,
    /// Players with a place on the course, at most [`MAX_PLAYERS`].
    places: BTreeSet<PlayerId>,
    /// Best time and completed runs by name this round, retained across handle changes.
    times: BTreeMap<String, (u64, u32)>,
    live: bool,
}

/// `{name}` placeholders replaced in a CMS text.
fn text(ctx: &Ctx, key: &str, default: &str, values: &[(&str, &str)]) -> String {
    let mut text = ctx.setting(key).unwrap_or(default).to_owned();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

fn position(spec: &str) -> Option<Vec3> {
    let values: Vec<f64> = spec
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match values.as_slice() {
        [x, y, z] if values.iter().all(|v| v.is_finite()) => Some(Vec3 {
            x: *x,
            y: *y,
            z: *z,
        }),
        _ => None,
    }
}

fn zone(ctx: &Ctx, key: &str) -> Result<Zone, String> {
    ctx.setting(key)
        .and_then(Zone::parse)
        .ok_or(format!("setting {key} needs x1 y1 z1 x2 y2 z2"))
}

impl Parkour {
    fn step(&mut self, ctx: &Ctx, player: PlayerId, at: Vec3) {
        let now = ctx.tick();
        let mut runner = self.runners.get(&player).copied().unwrap_or_default();
        if runner.finished >= self.runs {
            return;
        }
        runner.run = match runner.run {
            Run::Unarmed if self.start.contains(&at) => Run::Armed,
            Run::Armed if !self.start.contains(&at) => {
                let _ = ctx.send(player, &text(ctx, "text.start", "run started", &[]));
                Run::Running {
                    started: now,
                    reached: 0,
                }
            }
            Run::Running { started, reached } => {
                let ticks = now.saturating_sub(started);
                if at.y < self.fall_y {
                    if self.falls.try_use(now, player, "fall", self.grace).is_ok() {
                        if let Err(error) = add_stat(player, "falls", 1) {
                            ctx.log(&format!("stat refused: {}", error_name(error)));
                        }
                        let back = reached
                            .checked_sub(1)
                            .map_or(self.spawn, |last| self.checkpoints[last].centre());
                        let _ = ctx.teleport(player, back);
                        let _ = ctx.send(
                            player,
                            &text(
                                ctx,
                                "text.fall",
                                "back to checkpoint {n}",
                                &[("n", &reached.to_string())],
                            ),
                        );
                    }
                    runner.run
                } else if reached < self.checkpoints.len()
                    && self.checkpoints[reached].contains(&at)
                {
                    let _ = ctx.send(
                        player,
                        &text(
                            ctx,
                            "text.checkpoint",
                            "checkpoint {n} at {ticks}",
                            &[
                                ("n", &(reached + 1).to_string()),
                                ("ticks", &ticks.to_string()),
                            ],
                        ),
                    );
                    Run::Running {
                        started,
                        reached: reached + 1,
                    }
                } else if reached == self.checkpoints.len() && self.finish.contains(&at) {
                    self.finished(ctx, player, &mut runner, ticks);
                    Run::Unarmed
                } else {
                    if self.progress > 0 && ticks > 0 && ticks.is_multiple_of(self.progress) {
                        let _ = ctx.send(
                            player,
                            &text(
                                ctx,
                                "text.timer",
                                "{ticks}",
                                &[("ticks", &ticks.to_string())],
                            ),
                        );
                    }
                    runner.run
                }
            }
            run => run,
        };
        self.runners.insert(player, runner);
    }

    /// Restore completed runs. An interrupted run starts over at the spawn.
    fn ready(&mut self, ctx: &Ctx, player: PlayerId) {
        let mut runner = Runner::default();
        if let Some(&(best, finished)) = ctx.name(player).and_then(|n| self.times.get(n)) {
            runner.best = Some(best);
            runner.finished = finished;
        }
        self.runners.insert(player, runner);
        if runner.finished >= self.runs {
            let _ = ctx.send(player, &text(ctx, "text.done", "course done", &[]));
            return;
        }
        let _ = ctx.teleport(player, self.spawn);
        let _ = ctx.send(player, &text(ctx, "text.ready", "go when ready", &[]));
    }

    fn finished(&mut self, ctx: &Ctx, player: PlayerId, runner: &mut Runner, ticks: u64) {
        runner.finished += 1;
        if let Err(error) = add_stat(player, "runs", 1) {
            ctx.log(&format!("stat refused: {}", error_name(error)));
        }
        let name = ctx.name(player).unwrap_or("a player").to_owned();
        let _ = ctx.broadcast(&text(
            ctx,
            "text.finish",
            "{player} finished in {ticks}",
            &[("player", &name), ("ticks", &ticks.to_string())],
        ));
        let held = runner.best;
        let best = held.map_or(ticks, |old| old.min(ticks));
        runner.best = Some(best);
        self.times.insert(name, (best, runner.finished));
        if held.is_none_or(|best| ticks < best) {
            // The round's total of the statistic is the best time, so a faster
            // run records the difference.
            let value = |ticks: u64| i64::try_from(ticks).unwrap_or(i64::MAX);
            let change = value(ticks) - held.map_or(0, value);
            if let Err(error) = add_stat(player, "best_ticks", change) {
                ctx.log(&format!("stat refused: {}", error_name(error)));
            }
            let _ = ctx.send(
                player,
                &text(
                    ctx,
                    "text.best",
                    "new best {ticks}",
                    &[("ticks", &ticks.to_string())],
                ),
            );
        }
        if runner.finished < self.runs {
            let _ = ctx.teleport(player, self.spawn);
        } else {
            let _ = ctx.send(player, &text(ctx, "text.done", "course done", &[]));
        }
    }

    fn conclude(&mut self, ctx: &Ctx) {
        self.live = false;
        let mut times: Vec<(u64, PlayerId)> = self
            .runners
            .iter()
            .filter_map(|(player, runner)| Some((runner.best?, *player)))
            .collect();
        times.sort_unstable();
        let fastest = times
            .first()
            .and_then(|(_, player)| ctx.name(*player))
            .map(str::to_owned);
        let mut outcome = fastest
            .as_deref()
            .map_or_else(Outcome::draw, Outcome::winner);
        let mut rank = 0;
        let mut previous = None;
        for (index, (ticks, player)) in times.iter().enumerate() {
            if previous != Some(*ticks) {
                rank = u32::try_from(index + 1).unwrap_or(u32::MAX);
                previous = Some(*ticks);
            }
            outcome = outcome.place(*player, rank, i32::try_from(*ticks).unwrap_or(i32::MAX));
        }
        let outcome = outcome.summary(&format!("{} players finished", times.len()));
        if let Err(error) = outcome.commit() {
            ctx.log(&format!("result refused: {}", error_name(error)));
        }
        if let Err(error) = ctx.finish_round() {
            ctx.log(&format!("finish refused: {}", error_name(error)));
        }
    }
}

impl Game for Parkour {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        let spawn = ctx
            .setting("spawn")
            .and_then(position)
            .ok_or("spawn needs x y z")?;
        let start = zone(ctx, "start")?;
        if !start.contains(&spawn) {
            return Err("the spawn lies outside the start zone".into());
        }
        let mut checkpoints = Vec::new();
        while let Some(spec) = ctx.setting(&format!("checkpoint.{}", checkpoints.len() + 1)) {
            checkpoints.push(Zone::parse(spec).ok_or(format!(
                "checkpoint.{} needs x1 y1 z1 x2 y2 z2",
                checkpoints.len() + 1
            ))?);
        }
        let fall_y: f64 = ctx
            .setting("fall_y")
            .and_then(|value| value.parse().ok())
            .ok_or("fall_y needs a height")?;
        Ok(Self {
            spawn,
            start,
            checkpoints,
            finish: zone(ctx, "finish")?,
            fall_y,
            runs: ctx.setting_or::<u32>("runs", 1).max(1),
            progress: ctx.setting_or("progress", 20),
            grace: ctx.setting_or("grace", 10),
            clock: Countdown::new(ctx.setting_or("time_limit", 12_000)),
            falls: Cooldowns::new(),
            runners: BTreeMap::new(),
            places: BTreeSet::new(),
            times: BTreeMap::new(),
            live: false,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.runners.clear();
        self.falls.clear();
        self.times.clear();
        for player in self.places.clone() {
            self.ready(ctx, player);
        }
        self.clock.reset();
        self.clock.start(ctx.tick());
        self.live = true;
    }

    fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
        if self.places.len() < MAX_PLAYERS {
            self.places.insert(player);
            if self.live {
                self.ready(ctx, player);
            }
            return;
        }
        let _ = ctx.send(
            player,
            &text(
                ctx,
                "text.full",
                "The course is full: at most {max} players. You take the next free place.",
                &[("max", &MAX_PLAYERS.to_string())],
            ),
        );
    }

    fn player_left(&mut self, ctx: &Ctx, player: PlayerId) {
        self.runners.remove(&player);
        self.falls.clear_player(player);
        if !self.places.remove(&player) {
            return;
        }
        let next = ctx.players().find(|other| !self.places.contains(other));
        if let Some(next) = next {
            self.places.insert(next);
            if self.live {
                self.ready(ctx, next);
            }
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        if !self.live {
            return;
        }
        if self.clock.expired(ctx.tick()) {
            self.conclude(ctx);
            return;
        }
        for player in self.places.clone() {
            if let Ok(at) = ctx.position(player) {
                self.step(ctx, player, at);
            }
        }
        // An empty course waits for players unless there is a time to keep.
        let done = if self.places.is_empty() {
            !self.times.is_empty()
        } else {
            self.places.iter().all(|player| {
                self.runners
                    .get(player)
                    .is_some_and(|runner| runner.finished >= self.runs)
            })
        };
        if done {
            self.conclude(ctx);
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        self.live = false;
        if outcome == RoundOutcome::Aborted {
            ctx.log("round aborted");
        }
    }
}

atoll_game_sdk::export_game!(Parkour);
