//! Arena matches running game builds.
//!
//! [`MatchGames`] owns one [`GameMatch`] per arena match that has a game. Each
//! [`MatchGames::step`] reads the match rosters at a tick boundary, delivers
//! joins, leaves, the match tick and due timers to every guest on a blocking
//! worker, then applies the validated effects at the next tick boundary.
//! Guest code never runs on the engine's tick thread, and a match whose guest
//! ended keeps its world until the arena resets or closes it.
//!
//! Sealed round records go to [`ResultFiles`]: one JSON file per record in
//! `results/` next to the staged builds, written atomically before the host
//! drops it from the match outbox. The node agent submits them to control
//! (`node.results`) and deletes each file once stored.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use anyhow::{Context, bail};
use atoll_control::{GamePlacement, GameRecord, GameStat, RoundEnd};
use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MatchError, MatchStatus, ProgressSink,
    RoundOutcome, RoundRecord,
};
use atoll_pumpkin::{CommandError, CommandQueue, MatchId, MatchPlayer, RunningEngine};
use tracing::warn;
use uuid::Uuid;

/// Directory of sealed round records below the instance data directory.
pub const RESULTS_DIR: &str = "results";

/// The game host of this process, for console lines (`game ...`).
static CURRENT: Mutex<Weak<MatchGames>> = Mutex::new(Weak::new());

/// Durable outbox of sealed rounds: one file per record key.
#[derive(Default)]
pub struct ResultFiles {
    dir: Mutex<Option<PathBuf>>,
}

impl ResultFiles {
    /// Write records into `dir` from now on.
    pub fn set_dir(&self, dir: PathBuf) {
        *self.dir.lock().unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }

    /// Convert a sealed round to the control plane's record.
    pub fn record(round: &RoundRecord) -> GameRecord {
        let result = round.result.as_ref();
        GameRecord {
            key: round.key(),
            match_id: round.match_id,
            game: round.game.clone(),
            version: round.version.clone(),
            digest: round.digest.clone(),
            round: round.round,
            outcome: match round.outcome {
                RoundOutcome::Finished => RoundEnd::Finished,
                RoundOutcome::Aborted => RoundEnd::Aborted,
            },
            winner: result.and_then(|r| r.winner.clone()),
            summary: result.map(|r| r.summary.clone()).unwrap_or_default(),
            placements: result
                .map(|r| {
                    r.placements
                        .iter()
                        .map(|p| GamePlacement {
                            player: p.player.to_string(),
                            rank: p.rank,
                            score: p.score,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            stats: round
                .stats
                .iter()
                .flat_map(|(player, stats)| {
                    stats.iter().map(|(stat, delta)| GameStat {
                        player: player.to_string(),
                        stat: stat.clone(),
                        delta: *delta,
                    })
                })
                .collect(),
        }
    }
}

impl ProgressSink for ResultFiles {
    fn commit(&self, round: &RoundRecord) -> Result<(), String> {
        let dir = self
            .dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or("no results directory")?;
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            let name = blake3::hash(round.key().as_bytes()).to_hex();
            let target = dir.join(format!("{name}.json"));
            if target.is_file() {
                return Ok(());
            }
            let partial = dir.join(format!("{name}.partial"));
            let mut file = fs::File::create(&partial)?;
            file.write_all(&serde_json::to_vec(&Self::record(round))?)?;
            file.sync_all()?;
            fs::rename(&partial, &target)?;
            fs::File::open(&dir)?.sync_all()
        };
        write().map_err(|error| error.to_string())
    }
}

/// Engine tick length. One game tick is delivered per step.
pub const STEP: Duration = Duration::from_millis(50);

/// Game instances of the arena matches on this server.
pub struct MatchGames {
    host: GameHost,
    results: Arc<ResultFiles>,
    matches: Mutex<BTreeMap<MatchId, GameMatch>>,
}

/// What one step did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StepReport {
    /// Matches that received a tick.
    pub ticked: usize,
    /// Effects applied to the engine.
    pub applied: usize,
    /// Effects whose target was no longer in the match.
    pub dropped: usize,
}

impl MatchGames {
    /// Create the game host for this server.
    pub fn new(policy: HostPolicy) -> Result<Arc<Self>, atoll_game_host::BuildError> {
        let results = Arc::new(ResultFiles::default());
        let games = Arc::new(Self {
            host: GameHost::new(policy)?.with_progress(results.clone()),
            results,
            matches: Mutex::default(),
        });
        *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&games);
        Ok(games)
    }

    /// The durable outbox of sealed rounds.
    pub fn results(&self) -> &ResultFiles {
        &self.results
    }

    /// The host that validates and activates builds.
    pub fn host(&self) -> &GameHost {
        &self.host
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<MatchId, GameMatch>> {
        self.matches.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run the active build of `game` in an arena match. Replaces a previous
    /// game of that match, closing it first.
    pub fn attach(&self, id: MatchId, seed: u64, game: &str) -> Result<(), MatchError> {
        let instance = self.host.create_match(id.0, seed, game)?;
        if let Some(mut previous) = self.lock().insert(id, instance) {
            previous.close();
        }
        Ok(())
    }

    /// Run a build in a match by component digest. A match without a game
    /// starts it at once. A running game switches at its next safe point.
    pub fn assign(&self, id: MatchId, seed: u64, digest: &str) -> Result<(), MatchError> {
        let build = self
            .host
            .find(digest)
            .ok_or_else(|| MatchError::UnknownGame(digest.to_owned()))?;
        let mut matches = self.lock();
        if let Some(game) = matches.get_mut(&id)
            && game.status() == &MatchStatus::Running
        {
            game.assign(build);
            return Ok(());
        }
        let instance = self.host.create_match_on(id.0, seed, build)?;
        if let Some(mut previous) = matches.insert(id, instance) {
            previous.close();
        }
        Ok(())
    }

    /// Activate every `<name>.wasm` in `dir` with its `<name>.json` manifest
    /// and write sealed rounds to `results/` beside `dir`. Returns the number
    /// of activated builds. A staged build that fails validation fails the
    /// load, so a generation never opens without the game it was assigned.
    pub fn load_dir(&self, dir: &Path) -> anyhow::Result<usize> {
        if let Some(parent) = dir.parent() {
            self.results.set_dir(parent.join(RESULTS_DIR));
        }
        let mut activated = 0;
        let mut entries: Vec<_> = fs::read_dir(dir)
            .context("reading the game build directory")?
            .collect::<Result<_, _>>()
            .context("reading the game build directory")?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "wasm") {
                continue;
            }
            let manifest: GameManifest = serde_json::from_slice(
                &fs::read(path.with_extension("json")).context("reading a game manifest")?,
            )
            .context("parsing a game manifest")?;
            let bytes = fs::read(&path).context("reading a game component")?;
            self.host
                .activate(manifest, &bytes)
                .with_context(|| format!("activating staged game build {}", path.display()))?;
            activated += 1;
        }
        Ok(activated)
    }

    /// Close the game of a match, for example when the arena closes it.
    pub fn detach(&self, id: MatchId) {
        if let Some(mut game) = self.lock().remove(&id) {
            game.close();
        }
    }

    /// Start the next round of a match's game.
    pub fn start_round(&self, id: MatchId) {
        if let Some(game) = self.lock().get_mut(&id) {
            game.start_round();
        }
    }

    /// End the current round, for example before an arena reset. This is a
    /// safe point for hot reload.
    pub fn end_round(&self, id: MatchId, outcome: RoundOutcome) {
        if let Some(game) = self.lock().get_mut(&id) {
            game.end_round(outcome);
        }
    }

    /// Deliver a named signal to a match's game.
    pub fn signal(&self, id: MatchId, name: &str, payload: &str) {
        if let Some(game) = self.lock().get_mut(&id) {
            game.signal(name, payload);
        }
    }

    /// Run `inspect` on a match's game.
    pub fn with<T>(&self, id: MatchId, inspect: impl FnOnce(&GameMatch) -> T) -> Option<T> {
        self.lock().get(&id).map(inspect)
    }

    /// Status of a match's game.
    pub fn status(&self, id: MatchId) -> Option<MatchStatus> {
        self.with(id, |game| game.status().clone())
    }

    /// One game tick for every match: sync rosters, run guests, apply effects.
    pub async fn step(
        self: &Arc<Self>,
        commands: &CommandQueue,
    ) -> Result<StepReport, CommandError> {
        let ids: Vec<MatchId> = self.lock().keys().copied().collect();
        if ids.is_empty() {
            return Ok(StepReport::default());
        }
        let (_, rosters) = commands
            .try_enqueue(move |ctx| {
                ids.into_iter()
                    .filter_map(|id| Some((id, ctx.match_players(id)?)))
                    .collect::<HashMap<_, _>>()
            })?
            .wait()
            .await?;
        let games = Arc::clone(self);
        let (ticked, effects) = tokio::task::spawn_blocking(move || games.run(&rosters))
            .await
            .map_err(|_| CommandError::Closed)?;
        let queued: usize = effects.iter().map(|(_, effects)| effects.len()).sum();
        let (_, applied) = commands
            .try_enqueue(move |ctx| {
                let mut applied = 0;
                for (id, effects) in effects {
                    for effect in effects {
                        let done = match effect {
                            Effect::Broadcast { text } => {
                                ctx.broadcast_to_match(id, text);
                                true
                            }
                            Effect::Message { player, text } => {
                                ctx.message_match_player(id, player, &text)
                            }
                            Effect::Teleport { player, to } => {
                                ctx.teleport_in_match(id, player, to)
                            }
                            Effect::SetBlock { pos, state } => {
                                ctx.set_block_in_match(id, pos, state).is_some()
                            }
                            Effect::Equip { player, slots, .. } => {
                                let stacks: Vec<_> = slots
                                    .iter()
                                    .map(|slot| (slot.slot, slot.item.as_str(), slot.count))
                                    .collect();
                                ctx.equip_in_match(id, player, &stacks)
                            }
                            // Scores stay in the game host until scoreboards are rendered.
                            Effect::Score { .. } => true,
                        };
                        applied += usize::from(done);
                    }
                }
                applied
            })?
            .wait()
            .await?;
        Ok(StepReport {
            ticked,
            applied,
            dropped: queued - applied,
        })
    }

    fn run(
        &self,
        rosters: &HashMap<MatchId, Vec<MatchPlayer>>,
    ) -> (usize, Vec<(MatchId, Vec<Effect>)>) {
        let mut matches = self.lock();
        let mut ticked = 0;
        let mut effects = Vec::new();
        for (id, game) in matches.iter_mut() {
            if game.status() != &MatchStatus::Running {
                continue;
            }
            let present = rosters.get(id).map(Vec::as_slice).unwrap_or_default();
            let uuids: BTreeSet<_> = present.iter().map(|player| player.uuid).collect();
            for gone in game
                .players()
                .into_iter()
                .filter(|uuid| !uuids.contains(uuid))
            {
                game.player_left(gone);
            }
            let known: BTreeSet<_> = game.players().into_iter().collect();
            for player in present
                .iter()
                .filter(|player| !known.contains(&player.uuid))
            {
                game.player_joined(player.uuid, &player.name);
            }
            for player in present {
                game.set_position(player.uuid, player.position);
            }
            game.tick();
            ticked += 1;
            if let MatchStatus::Ended(reason) = game.status() {
                warn!(match_id = id.0, %reason, "match game stopped");
            }
            effects.push((*id, game.take_effects()));
        }
        (ticked, effects)
    }

    /// Step every [`STEP`] until the engine's queue closes.
    pub fn spawn(self: &Arc<Self>, commands: CommandQueue) -> tokio::task::JoinHandle<()> {
        let games = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(STEP);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                match games.step(&commands).await {
                    Ok(_) | Err(CommandError::Full) => {}
                    Err(CommandError::Closed) => break,
                }
            }
        })
    }
}

/// Run an operator console line of the form `game ...` (relayed with
/// `instance.console.send`). Returns false for other lines.
///
/// - `game place <match> <uuid>...`: the players enter the match on join.
/// - `game start <match>`: start the match and the next round of its game.
pub(crate) async fn console(engine: &RunningEngine, line: &str) -> anyhow::Result<bool> {
    let mut words = line.split_whitespace();
    if words.next() != Some("game") {
        return Ok(false);
    }
    let verb = words.next().unwrap_or_default();
    let id = MatchId(
        words
            .next()
            .and_then(|id| id.parse().ok())
            .context("name a match number")?,
    );
    match verb {
        "place" => {
            for player in words {
                let player: Uuid = player.parse().context("name players by UUID")?;
                engine.place_player(player, id)?;
            }
        }
        "start" => {
            engine.start_match(id)?;
            let games = CURRENT
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .upgrade();
            if let Some(games) = games {
                games.start_round(id);
            }
        }
        other => bail!("unknown game command {other}"),
    }
    Ok(true)
}
