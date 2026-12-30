//! Arena matches running game builds.
//!
//! [`MatchGames`] owns one [`GameMatch`] per arena match that has a game. Each
//! [`MatchGames::step`] waits for one engine tick boundary. There it applies
//! the effects of the previous step and reads the match rosters, then delivers
//! joins, leaves, the match tick and due timers to every guest on a blocking
//! worker. One boundary per step keeps match ticks at the engine's rate.
//! Guest code never runs on the engine's tick thread, and a match whose guest
//! ended keeps its world until the arena resets or closes it. A managed server
//! closes it at once if a round was running.
//!
//! The server keeps sealed rounds until each has an atomic JSON file in
//! `results/` next to the staged builds. The node agent submits them to control
//! (`node.results`) and deletes each file once stored.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    io::{Error, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Duration,
};

use anyhow::{Context, bail};
use atoll_control::{
    DevRestart, DevRound, GamePlacement, GameRecord, GameStat, RoundEnd, SecretValue,
    ServiceSecrets,
};
use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MAX_PENDING_ROUNDS, MatchError,
    MatchStatus, PlayerAction, ProgressSink, RoundOutcome, RoundRecord, SecretSource, WorldView,
};
use atoll_kraken::{builtin::Game, client::View};
use atoll_pumpkin::{
    CommandError, CommandQueue, MatchId, MatchPlayer, RunningEngine, SceneEnd, SceneEvent,
    TickContext,
};
use atoll_store::BlobId;
use atoll_types::{InstanceId, PlayerId, ReleaseId, Timestamp};
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

/// Directory of sealed round records below the instance data directory.
pub const RESULTS_DIR: &str = "results";

// Whatever a game may commit, control accepts.
const _: () = assert!(
    atoll_game_host::MAX_PLACEMENTS == atoll_control::RESULT_PLACEMENTS
        && atoll_game_host::MAX_ROUND_STATS == atoll_control::RESULT_STATS
);

/// The game host of this process, for console lines (`game ...`).
static CURRENT: Mutex<Weak<MatchGames>> = Mutex::new(Weak::new());

#[derive(Default)]
struct Sample {
    delivery: Option<Weak<()>>,
    generation: u64,
    owner: Option<(u32, u32)>,
    inputs: Vec<atoll_game_host::MatchInput>,
    captured: BTreeMap<Uuid, i32>,
    combat_pending: bool,
    downs: BTreeMap<Uuid, i32>,
    watchers: BTreeSet<(Uuid, i32)>,
    returned: BTreeMap<Uuid, PlayerAction>,
    props: BTreeMap<u8, Option<Uuid>>,
    world: Uuid,
    players: Vec<MatchPlayer>,
    view: Option<Arc<dyn WorldView>>,
}

impl Sample {
    fn batches(
        &self,
        id: MatchId,
        game: &mut GameMatch,
        sessions: &BTreeMap<Uuid, i32>,
        departed: &BTreeMap<Uuid, i32>,
    ) -> Vec<Batch> {
        game.take_batches()
            .into_iter()
            .map(|(delivery, effects)| Batch {
                delivery: Some(delivery),
                id,
                world: Some(self.world),
                generation: Some(self.generation),
                sessions: sessions.clone(),
                departed: departed.clone(),
                effects,
            })
            .collect()
    }

    fn active(&self, game: &GameMatch) -> bool {
        self.owner == Some((game.round(), game.reloads())) && game.round_active()
    }

    fn combat_for(
        &self,
        event: &atoll_game_host::MatchInput,
        roster: &BTreeMap<Uuid, i32>,
    ) -> bool {
        use atoll_game_host::MatchInput::*;
        match event {
            Hit { player, .. } | Down { player, .. } => self
                .captured
                .get(player)
                .is_some_and(|entity| roster.get(player) == Some(entity)),
            _ => false,
        }
    }

    fn input(
        &self,
        mut event: atoll_game_host::MatchInput,
        sessions: &BTreeMap<Uuid, i32>,
    ) -> Option<atoll_game_host::MatchInput> {
        use atoll_game_host::MatchInput::*;
        let same = |id: &Uuid| {
            self.captured
                .get(id)
                .is_some_and(|entity| sessions.get(id) == Some(entity))
        };
        let target = match &mut event {
            ItemUsed { player, .. } | BlockUsed { player, .. } => player,
            Hit {
                player, attacker, ..
            }
            | Down { player, attacker } => {
                if attacker.as_ref().is_some_and(|id| !same(id)) {
                    *attacker = None;
                }
                player
            }
        };
        same(target).then_some(event)
    }
}

struct Batch {
    delivery: Option<Weak<()>>,
    generation: Option<u64>,
    id: MatchId,
    world: Option<Uuid>,
    sessions: BTreeMap<Uuid, i32>,
    // A reconnect has two different recipients in the same batch. Only
    // departure cleanup belongs to the connection from the previous sample.
    departed: BTreeMap<Uuid, i32>,
    effects: Vec<Effect>,
}

#[derive(Clone, Copy)]
struct Membership {
    handle: u32,
    entity: i32,
}

/// Durable outbox of sealed rounds: one file per record key.
#[derive(Default)]
pub struct ResultFiles {
    target: Mutex<Option<Target>>,
    #[cfg(test)]
    pub(crate) before_write: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// Where records go and which process seals them.
#[derive(Clone)]
struct Target {
    dir: PathBuf,
    instance: InstanceId,
    generation: u64,
}

impl ResultFiles {
    /// Write records into `dir` from now on, sealed as rounds of this
    /// instance and generation.
    pub fn set_dir(&self, dir: PathBuf, (instance, generation): (InstanceId, u64)) {
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = Some(Target {
            dir,
            instance,
            generation,
        });
    }

    /// Convert a round sealed by a generation of an instance to the control
    /// plane's record.
    pub fn record(round: &RoundRecord, (instance, generation): (InstanceId, u64)) -> GameRecord {
        let timestamp = |time: std::time::SystemTime| {
            let epoch = "1970-01-01T00:00:00Z".parse::<Timestamp>().ok()?;
            match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(delta) => epoch.checked_add(delta),
                Err(delta) => epoch.checked_sub(delta.duration()),
            }
        };
        let result = round.result.as_ref();
        let mut stats = Vec::new();
        let mut append =
            |player: Uuid, since: Option<Timestamp>, changes: &BTreeMap<String, i64>| {
                stats.extend(changes.iter().map(|(stat, delta)| GameStat {
                    player: player.to_string(),
                    since,
                    stat: stat.clone(),
                    delta: *delta,
                }));
            };
        if round.sessions.is_empty() {
            for (player, changes) in &round.stats {
                append(*player, None, changes);
            }
        } else {
            for session in &round.sessions {
                append(session.player, timestamp(session.since), &session.changes);
            }
        }
        GameRecord {
            key: GameRecord::key_of(
                instance,
                generation,
                &round.game,
                &round.digest,
                round.match_id,
                round.round,
            ),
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
            winner_player: result.and_then(|r| r.winner_player).map(PlayerId),
            sealed_at: round.sealed_at.and_then(timestamp),
            result_at: round.result_at.and_then(timestamp),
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
            stats,
        }
    }
}

impl ProgressSink for ResultFiles {
    fn commit(&self, round: &RoundRecord) -> Result<(), String> {
        #[cfg(test)]
        if let Some(before_write) = self.before_write.get() {
            before_write();
        }
        let Target {
            dir,
            instance,
            generation,
        } = self
            .target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or("no results directory")?;
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            let mut record = Self::record(round, (instance, generation));
            let name = blake3::hash(record.key.as_bytes()).to_hex();
            let target = dir.join(format!("{name}.json"));
            if target.is_file() {
                // The same record again is stored already. Anything else would
                // lose this round if it were answered with success.
                let previous: GameRecord = serde_json::from_slice(&fs::read(&target)?)?;
                record.sealed_at = previous.sealed_at;
                return if previous == record {
                    // A previous attempt may have failed at the directory sync.
                    fs::File::open(&dir)?.sync_all()
                } else {
                    Err(Error::other(format!(
                        "another record is stored under {}",
                        record.key
                    )))
                };
            }
            let bytes = serde_json::to_vec(&record)?;
            // Restricted permissions and automatic cleanup on write failure.
            // Backups omit the temporary file, including after a crash.
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&target)
                .map_err(|error| error.error)?;
            fs::File::open(&dir)?.sync_all()
        };
        write().map_err(|error| error.to_string())
    }
}

// The server owns accepted records until the file and directory are synced.
// Replacing or closing a guest cannot retire its outstanding results.
#[derive(Default)]
struct Results {
    files: ResultFiles,
    waiting: Mutex<VecDeque<Arc<RoundRecord>>>,
    // Serializes writers only. Remember a failure to log once per outage.
    blocked: Mutex<bool>,
    wake: tokio::sync::Notify,
}

impl Results {
    fn waiting(&self) -> std::sync::MutexGuard<'_, VecDeque<Arc<RoundRecord>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn flush(&self) -> usize {
        let mut blocked = self.blocked.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let next = self.waiting().front().cloned();
            let Some(record) = next else {
                if *blocked {
                    tracing::info!("all waiting game results were saved");
                    *blocked = false;
                }
                return 0;
            };
            if let Err(error) = self.files.commit(&record) {
                let waiting = self.waiting().len();
                if !*blocked {
                    warn!(waiting, %error, "game results are waiting for storage");
                    *blocked = true;
                }
                return waiting;
            }
            self.waiting().pop_front();
        }
    }
}

impl ProgressSink for Results {
    fn commit(&self, round: &RoundRecord) -> Result<(), String> {
        self.waiting().push_back(Arc::new(round.clone()));
        self.wake.notify_one();
        Ok(())
    }
}

/// Engine tick length: how long the driver waits when it has no boundary to
/// wait for, because no match has a game or the command queue is full.
pub const STEP: Duration = Duration::from_millis(50);

/// Shows (true) or hides an NPC or hologram of the release, by content ID, in
/// the world of a match. Returns false if the entry has no place here.
pub(crate) type FigureSwitch = Box<dyn Fn(Uuid, &str, bool) -> bool + Send + Sync>;

/// Credentials of this server generation. These stay separate from game
/// settings, match reports, and the on-disk results outbox.
struct ServerSecrets(ServiceSecrets);

impl SecretSource for ServerSecrets {
    fn expose(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(SecretValue::expose)
    }
}

#[derive(Default)]
struct Members {
    generation: Option<u64>,
    handles: HashMap<PlayerId, Membership>,
}

impl Members {
    // A game's first sample can be from a slot reset before attachment.
    // Bind setup work to that world. An explicit reset still retires all
    // earlier work, even if it races the first sample.
    fn bind(&mut self, generation: u64, game: &mut GameMatch) -> bool {
        if generation < *self.generation.get_or_insert(generation) {
            return false;
        }
        self.advance(generation, Some(game));
        true
    }

    // The tick driver can see the new world before reset finishes retiring
    // the old one. Whichever observes the swap first ends the round once.
    fn advance(&mut self, generation: u64, game: Option<&mut GameMatch>) {
        if generation <= self.generation.unwrap_or_default() {
            return;
        }
        self.generation = Some(generation);
        self.handles.clear();
        if let Some(game) = game {
            game.retire_world();
        }
    }
}

/// Game instances of the arena matches on this server.
pub struct MatchGames {
    host: GameHost,
    /// The template pin remains stable even when the host evicts retired
    /// builds. Queues use it to start new matches on the active replacement.
    pin: OnceLock<String>,
    secrets: Arc<ServerSecrets>,
    results: Arc<Results>,
    matches: Mutex<BTreeMap<MatchId, GameMatch>>,
    // Lock after matches. Keep only the final bounded lines, never a guest store.
    recent: Mutex<VecDeque<(MatchId, Vec<String>)>>,
    /// Effects of the last step, applied at the next tick boundary.
    pending: Mutex<Vec<Batch>>,
    // A caller may step manually even when the background driver is active.
    stepping: tokio::sync::Mutex<()>,
    // Guest handles of the players in `matches`. Lock `matches` first.
    members: Mutex<HashMap<MatchId, Members>>,
    figures: OnceLock<FigureSwitch>,
}

/// What one step did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StepReport {
    /// Matches that received a tick.
    pub ticked: usize,
    /// Effects of the previous step applied to the engine.
    pub applied: usize,
    /// Effects whose world or target was no longer in the match.
    pub dropped: usize,
}

impl MatchGames {
    /// Create the game host for this server.
    pub fn new(policy: HostPolicy) -> Result<Arc<Self>, atoll_game_host::BuildError> {
        Self::with_secrets(policy, ServiceSecrets::default())
    }

    /// Start a managed host with only this generation's template grants.
    pub(crate) fn with_secrets(
        policy: HostPolicy,
        secrets: ServiceSecrets,
    ) -> Result<Arc<Self>, atoll_game_host::BuildError> {
        let results = Arc::new(Results::default());
        let secrets = Arc::new(ServerSecrets(secrets));
        let host = GameHost::new(policy)?
            .with_block_states(atoll_pumpkin::game_block_state)
            .with_progress(results.clone())
            .with_secrets(secrets.clone());
        let games = Arc::new(Self {
            host,
            pin: OnceLock::new(),
            secrets,
            results,
            matches: Mutex::default(),
            recent: Mutex::default(),
            pending: Mutex::default(),
            stepping: tokio::sync::Mutex::new(()),
            members: Mutex::default(),
            figures: OnceLock::new(),
        });
        *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&games);
        Ok(games)
    }

    /// Borrow a credential granted to this server generation. Debug output
    /// hides its contents. Guest code also needs a grant in its own manifest.
    pub fn secret(&self, name: &str) -> Option<&SecretValue> {
        self.secrets.0.get(name)
    }

    /// Connect the placed NPCs and holograms of the release. The first call
    /// counts.
    pub(crate) fn set_figures(&self, switch: FigureSwitch) {
        let _ = self.figures.set(switch);
    }

    /// The durable outbox of sealed rounds.
    pub fn results(&self) -> &ResultFiles {
        &self.results.files
    }

    /// Sealed rounds still waiting for a durable file, including any write in progress.
    pub fn pending_results(&self) -> usize {
        self.results.waiting().len()
    }

    /// Wait for all sealed rounds to reach disk, or report a storage failure.
    pub async fn flush_results(&self) -> anyhow::Result<()> {
        let results = Arc::clone(&self.results);
        let waiting = tokio::task::spawn_blocking(move || results.flush()).await?;
        anyhow::ensure!(waiting == 0, "could not save {waiting} round results");
        Ok(())
    }

    /// The host that validates and activates builds.
    pub fn host(&self) -> &GameHost {
        &self.host
    }

    /// The build that a newly allocated match will receive.
    pub fn active_build(&self) -> Option<String> {
        let game = self.pin.get()?;
        Some(self.host.active(game)?.digest())
    }

    /// Skip a viewer's sample if a roster update or guest is still running.
    pub(crate) fn match_build(&self, id: MatchId) -> Option<String> {
        self.matches
            .try_lock()
            .ok()?
            .get(&id)
            .map(|game| game.build().digest())
    }

    fn active_round(id: MatchId, game: &GameMatch) -> Option<DevRound> {
        if !game.round_active() || game.status() != &MatchStatus::Running {
            return None;
        }
        Some(DevRound {
            match_id: id.0,
            round: game.round(),
            build: game.build().digest().parse().ok()?,
        })
    }

    pub(crate) fn active_rounds(&self) -> Vec<DevRound> {
        let Ok(matches) = self.matches.try_lock() else {
            return Vec::new();
        };
        matches
            .iter()
            .filter_map(|(&id, game)| Self::active_round(id, game))
            .collect()
    }

    /// Load the verified pair delivered to the current process directory.
    /// Compilation runs off the engine thread and outside the roster lock.
    pub async fn reload(
        self: &Arc<Self>,
        build: BlobId,
        manifest: BlobId,
        restart: Option<DevRestart>,
        engine: &RunningEngine,
    ) -> anyhow::Result<()> {
        let games = Arc::clone(self);
        let read_slot = engine.match_reader();
        tokio::task::spawn_blocking(move || {
            let (component, json) =
                atoll_node::read_game_reload(&std::env::current_dir()?, build, manifest)?;
            let candidate: GameManifest = serde_json::from_slice(&json)?;
            let name = games.pin.get().context("no game is staged")?;
            anyhow::ensure!(
                &candidate.game == name,
                "choose a build of the assigned game"
            );
            let staged = games.host.stage_reload(candidate, &component)?;
            let mut matches = games.lock();
            let running = if let Some(review) = restart {
                anyhow::ensure!(
                    games.pending_results() < MAX_PENDING_ROUNDS,
                    "save waiting results before restarting"
                );
                let id = MatchId(review.guest.match_id);
                let game = matches.get_mut(&id).context("unknown game match")?;
                let slot = read_slot(id).context("closed arena slot")?;
                anyhow::ensure!(
                    Self::active_round(id, game) == Some(review.guest)
                        && slot.state == atoll_pumpkin::MatchState::Running
                        && slot.resets == review.resets
                        && slot.players == review.players as usize
                        && game.players().len() == slot.players,
                    "the approved round or player count changed"
                );
                Some(game)
            } else {
                None
            };
            staged.activate(running)?;
            anyhow::Ok(())
        })
        .await??;
        // A scene belongs to the guest that started it. Its viewers get
        // their camera, HUD and title back before the new round goes on.
        if let Some(review) = restart {
            engine.end_match_scenes(MatchId(review.guest.match_id), SceneEnd::Reload);
        }
        Ok(())
    }

    fn members(&self) -> std::sync::MutexGuard<'_, HashMap<MatchId, Members>> {
        self.members.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<MatchId, GameMatch>> {
        self.matches.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run the active build of `game` in an arena match. Replaces a previous
    /// game of that match, closing it first, and continues its round number.
    pub fn attach(&self, id: MatchId, seed: u64, game: &str) -> Result<(), MatchError> {
        let instance = self.host.create_match(id.0, seed, game)?;
        self.replace(&mut self.lock(), id, instance);
        Ok(())
    }

    /// Put a game into a match. Its rounds follow those of the game it
    /// replaces, so that no result key repeats within the match. Handles belong
    /// to the replaced game: the next step gives its players new ones.
    fn replace(
        &self,
        matches: &mut BTreeMap<MatchId, GameMatch>,
        id: MatchId,
        mut game: GameMatch,
    ) {
        game.require_return_confirmation();
        if let Some(previous) = matches.get(&id) {
            game.continue_from(previous.round());
        }
        if let Some(mut previous) = matches.insert(id, game) {
            previous.close();
            self.retire(id);
        }
        self.members().entry(id).or_default().handles.clear();
    }

    /// Run a build in a match by component digest. A match without a game
    /// starts it at once. A running game switches at its next safe point. A
    /// game that ended is replaced, and the new one continues its round number.
    pub fn assign(&self, id: MatchId, seed: u64, digest: &str) -> Result<(), MatchError> {
        self.assign_selected(id, seed, Some(digest))
    }

    pub(crate) fn assign_selected(
        &self,
        id: MatchId,
        seed: u64,
        digest: Option<&str>,
    ) -> Result<(), MatchError> {
        let mut matches = self.lock();
        let build = match digest {
            Some(pin) => self.host.find(pin),
            None => self.pin.get().and_then(|game| self.host.active(game)),
        }
        .ok_or_else(|| MatchError::UnknownGame(digest.unwrap_or("default").to_owned()))?;
        if let Some(game) = matches.get_mut(&id)
            && game.status() == &MatchStatus::Running
        {
            game.assign(build);
            return Ok(());
        }
        // Refuse here, before anyone has a seat, and not at the start of the round.
        let waiting = self.pending_results();
        if waiting >= MAX_PENDING_ROUNDS {
            return Err(MatchError::Rejected(format!(
                "{waiting} results wait for the disk"
            )));
        }
        let instance = self.host.create_match_on(id.0, seed, build)?;
        self.replace(&mut matches, id, instance);
        Ok(())
    }

    /// Activate every `<name>.wasm` in `dir` with its `<name>.json` manifest
    /// and write rounds sealed by this `assignment` (instance and generation)
    /// to `results/` beside `dir`. Returns the number of activated builds. A
    /// staged build that fails validation fails the load, so a generation
    /// never opens without the game it was assigned.
    pub fn load_dir(&self, dir: &Path, assignment: (InstanceId, u64)) -> anyhow::Result<usize> {
        if let Some(parent) = dir.parent() {
            self.results().set_dir(parent.join(RESULTS_DIR), assignment);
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
            let (build, _) = self
                .host
                .activate(manifest, &bytes)
                .with_context(|| format!("activating staged game build {}", path.display()))?;
            let _ = self.pin.set(build.manifest().game.clone());
            activated += 1;
        }
        Ok(activated)
    }

    /// Seal every open round before acknowledging server shutdown.
    pub(crate) fn close_all(&self) -> anyhow::Result<()> {
        let mut matches = self.lock();
        let mut waiting = 0;
        for (&id, game) in matches.iter_mut() {
            game.close();
            self.retire(id);
            waiting += game.retry_settlement();
        }
        drop(matches);
        waiting += self.results.flush();
        anyhow::ensure!(waiting == 0, "could not save {waiting} round results");
        Ok(())
    }

    /// Matches whose guest stopped. None while a guest is running.
    pub(crate) fn stopped(&self) -> Vec<MatchId> {
        let Ok(matches) = self.matches.try_lock() else {
            return Vec::new();
        };
        matches
            .iter()
            .filter(|(_, game)| game.status() != &MatchStatus::Running)
            .map(|(&id, _)| id)
            .collect()
    }

    /// Close the game of a match, for example when the arena closes it.
    pub fn detach(&self, id: MatchId) {
        let mut matches = self.lock();
        if let Some(mut game) = matches.remove(&id) {
            game.close();
            self.retire(id);
            let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
            recent.retain(|(old, _)| *old != id);
            if recent.len() >= 16 {
                recent.pop_front();
            }
            recent.push_back((id, game.take_log()));
        }
        self.members().remove(&id);
    }

    pub(crate) fn reset(&self, id: MatchId, generation: u64) {
        let mut matches = self.lock();
        self.members()
            .entry(id)
            .or_default()
            .advance(generation, matches.get_mut(&id));
    }

    /// Publish the start only after the assigned guest accepts it. As in
    /// reload, take the games lock before looking up the arena slot.
    pub(crate) fn start_match(
        engine: &RunningEngine,
        id: MatchId,
        games: Option<&Self>,
    ) -> anyhow::Result<MatchId> {
        let Some(games) = games else {
            return Ok(engine.start_match(id)?.id);
        };
        let mut matches = games.lock();
        let mut provisional = false;
        let result = engine.start_match_if(id, |generation, view| {
            let Some(game) = matches.get_mut(&id) else {
                // Slots without an assigned guest can also host plain maps.
                return true;
            };
            if !games
                .members()
                .entry(id)
                .or_default()
                .bind(generation, game)
            {
                return false;
            }
            game.set_world(view);
            if !game.round_active() {
                provisional = true;
                game.begin_sample();
            }
            games.start_game(game)
        });
        if provisional && let Some(game) = matches.get_mut(&id) {
            game.finish_sample(result.is_ok());
        }
        result?;
        Ok(id)
    }

    /// Start the next round of a match's game.
    pub fn start_round(&self, id: MatchId) -> bool {
        self.lock()
            .get_mut(&id)
            .is_some_and(|game| self.start_game(game))
    }

    fn start_game(&self, game: &mut GameMatch) -> bool {
        let waiting = self.pending_results();
        if !game.round_active() && waiting >= MAX_PENDING_ROUNDS {
            warn!(
                waiting,
                "save waiting results before starting another round"
            );
            return false;
        }
        game.start_round()
    }

    /// End the current round at a safe point for hot reload.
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

    /// Deliver a signal from a player to the running match they are in. The
    /// match must run the build with this component digest. The payload is the
    /// player's handle in that match, in decimal.
    pub fn signal_from(&self, player: PlayerId, component: &str, name: &str) -> anyhow::Result<()> {
        self.signal_player(player, None, name, |digest| digest == component)
    }

    // Keep the roster, active build and handle stable until the guest callback.
    // A queued scene signal must never follow a player into a different match.
    fn signal_player(
        &self,
        player: PlayerId,
        slot: Option<MatchId>,
        name: &str,
        allowed: impl FnOnce(&str) -> bool,
    ) -> anyhow::Result<()> {
        let mut matches = self.lock();
        let (id, game) = matches
            .iter_mut()
            .find(|(id, game)| {
                slot.is_none_or(|slot| slot == **id)
                    && game.status() == &MatchStatus::Running
                    && game.players().contains(&player.0)
            })
            .context("the player is in no match with a running game")?;
        anyhow::ensure!(
            allowed(&game.build().digest()),
            "this game build does not accept the event"
        );
        let handle = self
            .members()
            .get(id)
            .and_then(|members| members.handles.get(&player))
            .copied();
        let handle = handle.context("the player has no handle in this match")?;
        anyhow::ensure!(
            game.try_signal(name, &handle.handle.to_string()),
            "the game could not take this signal"
        );
        Ok(())
    }

    /// Run `inspect` on a match's game.
    pub fn with<T>(&self, id: MatchId, inspect: impl FnOnce(&GameMatch) -> T) -> Option<T> {
        self.lock().get(&id).map(inspect)
    }

    /// Bounded diagnostics of a live game or one of the last 16 detached games.
    pub fn log(&self, id: MatchId) -> Option<Vec<String>> {
        let matches = self.lock();
        if let Some(game) = matches.get(&id) {
            return Some(game.log());
        }
        self.recent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(slot, _)| *slot == id)
            .map(|(_, lines)| lines.clone())
    }

    /// Status of a match's game.
    pub fn status(&self, id: MatchId) -> Option<MatchStatus> {
        self.with(id, |game| game.status().clone())
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Vec<Batch>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // Called with matches locked. Replace pending writes by a teardown
    // barrier, even if the departing game was the last attached game.
    fn retire(&self, id: MatchId) {
        let mut pending = self.pending();
        pending.retain(|batch| batch.id != id);
        pending.push(Batch {
            delivery: None,
            id,
            world: None,
            generation: None,
            sessions: BTreeMap::new(),
            departed: BTreeMap::new(),
            effects: vec![Effect::Clear(None)],
        });
    }

    /// One game tick for every match: apply the effects of the previous step,
    /// sync rosters and run the guests. Waits for one tick boundary. Returns
    /// none without waiting if no match has a game.
    pub async fn step(
        self: &Arc<Self>,
        commands: &CommandQueue,
    ) -> Result<Option<StepReport>, CommandError> {
        let _step = self.stepping.lock().await;
        let ids: Vec<_> = self
            .lock()
            .iter()
            .map(|(&id, game)| {
                let owner = (game.round_active() && game.accepts_input())
                    .then(|| (game.round(), game.reloads()));
                (id, owner, game.ready_for_input_batch(), game.delivery())
            })
            .collect();
        if ids.is_empty() && self.pending().is_empty() {
            return Ok(None);
        }
        let games = Arc::clone(self);
        let (_, (queued, applied, rosters, dropped)) = commands
            .try_enqueue(move |ctx| {
                // Taken here, so a full queue leaves them for the next step.
                let effects = std::mem::take(&mut *games.pending());
                let queued: usize = effects.iter().map(|batch| batch.effects.len()).sum();
                let mut dropped = Drops::default();
                let mut returned = HashMap::new();
                let applied = apply(
                    ctx,
                    effects,
                    games.figures.get(),
                    &mut dropped,
                    &mut returned,
                );
                let rosters = ids
                    .into_iter()
                    .filter_map(|(id, owner, ready, delivery)| {
                        let (generation, ctx) = ctx.pin_match(id)?;
                        let actions = ctx.game_actions(id)?;
                        let (inputs, captured, combat_pending) = actions.capture(owner, ready);
                        Some((
                            id,
                            Sample {
                                delivery: Some(delivery),
                                generation,
                                owner,
                                inputs,
                                captured,
                                combat_pending,
                                downs: actions.pending_downs(),
                                watchers: actions.watchers(),
                                returned: returned.remove(&id).unwrap_or_default(),
                                props: actions.props(),
                                world: actions.world(),
                                players: ctx.match_players(id)?,
                                view: ctx.game_world(id),
                            },
                        ))
                    })
                    .collect::<HashMap<_, _>>();
                (queued, applied, rosters, dropped)
            })?
            .wait()
            .await?;
        let games = Arc::clone(self);
        let ticked = tokio::task::spawn_blocking(move || {
            // Access the diagnostic ring only off the engine thread.
            dropped.record(&games);
            games.run(&rosters)
        })
        .await
        .map_err(|_| CommandError::Closed)?;
        Ok(Some(StepReport {
            ticked,
            applied,
            dropped: queued - applied,
        }))
    }

    fn run(&self, rosters: &HashMap<MatchId, Sample>) -> usize {
        let mut matches = self.lock();
        let mut ticked = 0;
        let mut effects = Vec::new();
        for (id, game) in matches.iter_mut() {
            if game.status() != &MatchStatus::Running {
                if !game.take_effects().is_empty() {
                    self.retire(*id);
                }
                continue;
            }
            // The game can be attached after the driver collected its IDs.
            // Leave its initial effects and roster intact until the first sample.
            let Some(sample) = rosters.get(id) else {
                continue;
            };
            let mut members = self.members();
            let members = members.entry(*id).or_default();
            if sample
                .delivery
                .as_ref()
                .is_some_and(|lease| lease.strong_count() == 0)
                || sample.view.as_ref().is_some_and(|view| !view.current())
                || !members.bind(sample.generation, game)
            {
                continue;
            }
            game.set_props(sample.props.clone());
            if let Some(view) = &sample.view {
                game.set_world(Arc::clone(view));
            }
            game.begin_sample();
            let present = &sample.players;
            let sessions: BTreeMap<_, _> = present.iter().map(|p| (p.uuid, p.entity)).collect();
            let gone: Vec<_> = game
                .players()
                .into_iter()
                .filter(|uuid| {
                    members
                        .handles
                        .get(&PlayerId(*uuid))
                        .is_none_or(|member| sessions.get(uuid) != Some(&member.entity))
                })
                .collect();
            // Even a player-left callback may score for a surviving member.
            // Reconcile the roles observed at this boundary before it runs.
            game.confirm_returns(&sample.returned);
            for player in present.iter().filter(|p| !gone.contains(&p.uuid)) {
                if !sample.watchers.contains(&(player.uuid, player.entity)) {
                    game.rollback_watch(player.uuid);
                }
                game.set_position(player.uuid, player.position);
                game.set_condition(player.uuid, player.look, player.health[0], player.health[1]);
            }
            // A blow belongs to the handles that fought, even if a different
            // connection for the same account has already arrived. Joining
            // will discard private effects intended for the old connection.
            let mut prior = BTreeMap::new();
            let waiting = sample.combat_pending && sample.active(game);
            if waiting || (!gone.is_empty() && sample.active(game)) {
                prior = members
                    .handles
                    .iter()
                    .map(|(id, m)| (id.0, m.entity))
                    .collect();
                let combat = sample
                    .inputs
                    .iter()
                    .filter(|event| sample.combat_for(event, &prior))
                    .filter_map(|event| sample.input(event.clone(), &prior));
                if waiting {
                    game.continue_combat(combat, &gone);
                } else {
                    game.inputs(combat);
                }
            }
            if waiting || !game.players_left(&gone) {
                // Retain the roster until every pending blow has run.
                if !waiting {
                    game.tick();
                }
                if game.finish_sample(true) {
                    ticked += 1;
                    if let MatchStatus::Ended(reason) = game.status() {
                        warn!(match_id = id.0, %reason, "match game stopped");
                        game.take_effects();
                        self.retire(*id);
                    } else {
                        effects.extend(sample.batches(*id, game, &prior, &BTreeMap::new()));
                    }
                }
                continue;
            }
            let departed: BTreeMap<_, _> = gone
                .into_iter()
                .filter_map(|id| {
                    members
                        .handles
                        .remove(&PlayerId(id))
                        .map(|m| (id, m.entity))
                })
                .collect();
            let known: BTreeSet<_> = game.players().into_iter().collect();
            for player in present
                .iter()
                .filter(|player| !known.contains(&player.uuid))
            {
                if let Some(handle) = game.player_joined_at(
                    player.uuid,
                    &player.name,
                    player.position,
                    player.look,
                    player.health,
                ) {
                    members.handles.insert(
                        PlayerId(player.uuid),
                        Membership {
                            handle,
                            entity: player.entity,
                        },
                    );
                }
            }
            {
                if sample.active(game) {
                    for player in present {
                        game.set_downed(
                            player.uuid,
                            sample.downs.get(&player.uuid) == Some(&player.entity),
                        );
                    }
                    game.inputs(
                        sample
                            .inputs
                            .iter()
                            .filter(|event| !sample.combat_for(event, &prior))
                            .filter_map(|event| sample.input(event.clone(), &sessions)),
                    );
                }
            }
            game.tick();
            if !game.finish_sample(true) {
                continue;
            }
            ticked += 1;
            if let MatchStatus::Ended(reason) = game.status() {
                warn!(match_id = id.0, %reason, "match game stopped");
                game.take_effects();
                self.retire(*id);
                continue;
            }
            effects.extend(sample.batches(*id, game, &sessions, &departed));
        }
        // Publish before releasing matches, so detach cannot race a stale batch.
        self.pending().extend(effects);
        ticked
    }

    /// Step at every tick boundary until the engine's queue closes.
    pub fn spawn(self: &Arc<Self>, commands: CommandQueue) -> tokio::task::JoinHandle<()> {
        let games = Arc::clone(self);
        tokio::spawn(async move {
            let ticks = async {
                loop {
                    match games.step(&commands).await {
                        // The step waited for a boundary.
                        Ok(Some(_)) => {}
                        Ok(None) | Err(CommandError::Full) => tokio::time::sleep(STEP).await,
                        Err(CommandError::Closed) => break,
                    }
                }
            };
            let storage = async {
                loop {
                    games.results.wake.notified().await;
                    while games.pending_results() != 0 {
                        if games.flush_results().await.is_err() {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            };
            tokio::select! {
                () = ticks => {}
                () = storage => {}
            }
        })
    }
}

// Scene events name the signal only. Where several game definitions share
// the same component, only declarations common to all of them are unambiguous.
type SceneDeclarations = BTreeMap<String, BTreeSet<String>>;

fn declarations<'a>(games: impl Iterator<Item = &'a Game>) -> SceneDeclarations {
    let mut declared = SceneDeclarations::new();
    for game in games {
        declared
            .entry(game.component.to_string())
            .and_modify(|names| names.retain(|name| game.has_event(name)))
            .or_insert_with(|| game.events.iter().cloned().collect());
    }
    declared.retain(|_, names| !names.is_empty());
    declared
}

/// Forward permitted viewer cues to the games of this release. The engine
/// checks the viewer's emit permission and captures the slot at the cue.
pub(crate) fn scene_events(
    engine: &RunningEngine,
    games: Option<&Arc<MatchGames>>,
    pinned: Option<&(View, ReleaseId)>,
) -> Option<mpsc::Sender<SceneEvent>> {
    let games = games?;
    let (view, release) = pinned?;
    let declared = declarations(
        view.iter::<Game>()
            .filter_map(|(id, game)| (view.release_for(id) == Some(*release)).then_some(game)),
    );
    if declared.is_empty() {
        return None;
    }
    let (sender, events) = mpsc::channel(128);
    tokio::spawn(deliver_scene_events(
        Arc::downgrade(games),
        declared,
        events,
        engine.scene_event_check(),
    ));
    Some(sender)
}

// Await each blocking worker so signals from simultaneous cues keep their
// order without running guest code on the engine or executor thread.
async fn deliver_scene_events(
    games: Weak<MatchGames>,
    declared: SceneDeclarations,
    mut events: mpsc::Receiver<SceneEvent>,
    current: impl Fn(&SceneEvent) -> bool + Clone + Send + 'static,
) {
    let declared = Arc::new(declared);
    while let Some(event) = events.recv().await {
        let Some(games) = games.upgrade() else {
            return;
        };
        let declared = Arc::clone(&declared);
        let current = current.clone();
        let result = tokio::task::spawn_blocking(move || {
            games.signal_player(event.player, Some(event.slot), &event.name, |digest| {
                current(&event)
                    && declared
                        .get(digest)
                        .is_some_and(|names| names.contains(&event.name))
            })
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => tracing::debug!(%reason, "scene signal rejected"),
            Err(error) => {
                warn!(%error, "scene signal worker stopped");
                return;
            }
        }
    }
}

/// Keep at most eight distinct delivery failures per match per boundary.
/// No per-match guest locks are taken while applying packets.
#[derive(Default)]
struct Drops(HashMap<MatchId, Vec<String>>);

impl Drops {
    fn note(&mut self, id: MatchId, reason: &str) {
        let lines = self.0.entry(id).or_default();
        if lines.len() < 8 && !lines.iter().any(|line| line == reason) {
            lines.push(reason.into());
        }
    }

    fn record(self, games: &MatchGames) {
        if self.0.is_empty() {
            return;
        }
        let mut matches = games.lock();
        for (id, lines) in self.0 {
            if let Some(game) = matches.get_mut(&id) {
                for reason in lines {
                    game.dropped_effect(&reason);
                }
            }
        }
    }
}

// Only names already validated as public resource keys enter the log.
// In particular, never attach the text of a private player message.
fn delivery_label(effect: &Effect) -> std::borrow::Cow<'static, str> {
    use atoll_game_host::{Presentation, play::PropChange};
    match effect {
        Effect::Present(Presentation::Play { name, .. }) => format!("sound {name}").into(),
        Effect::Present(Presentation::Prop { slot, change, .. }) => match change {
            PropChange::Show(body) => format!("prop {slot} ({})", body.item).into(),
            PropChange::Glide { .. } => format!("glide of prop {slot}").into(),
            PropChange::Remove => format!("removal of prop {slot}").into(),
        },
        Effect::Present(_) => "display or environment change".into(),
        Effect::Player(_) => "player change".into(),
        Effect::SetBlock { .. } => "block change".into(),
        Effect::Teleport { .. } => "teleport".into(),
        Effect::Equip { .. } => "kit".into(),
        Effect::Figure { .. } => "figure".into(),
        _ => "effect".into(),
    }
}

/// Apply the validated effects of every match. Returns how many reached their
/// target.
fn apply(
    ctx: &TickContext<'_>,
    effects: Vec<Batch>,
    figures: Option<&FigureSwitch>,
    dropped: &mut Drops,
    returned: &mut HashMap<MatchId, BTreeMap<Uuid, PlayerAction>>,
) -> usize {
    let mut applied = 0;
    for Batch {
        delivery,
        id,
        world,
        generation,
        sessions,
        departed,
        effects,
    } in effects
    {
        let Some((current, ctx)) = ctx.pin_match(id) else {
            dropped.note(id, "batch because the match is unavailable");
            continue;
        };
        if generation.is_some_and(|generation| generation != current) {
            dropped.note(id, "batch because the world changed");
            continue;
        }
        let ctx = ctx.for_sessions(sessions, delivery);
        let Some(actions) = ctx.game_actions(id) else {
            dropped.note(id, "batch because the match is unavailable");
            continue;
        };
        if world.is_some_and(|old| actions.world() != old) {
            dropped.note(id, "batch because the world changed");
            continue;
        }
        let current = |player: Uuid| actions.recipient(player);
        for effect in effects {
            if !actions.live() {
                actions.clear(None);
                dropped.note(id, "batch because the game or round changed");
                break;
            }
            if !effect.targets_current(current) {
                dropped.note(id, "effect because the connection changed");
                continue;
            }
            let name = delivery_label(&effect);
            let done = match effect {
                Effect::Present(cue) => actions.present(cue),
                Effect::Player(
                    action @ (PlayerAction::Watch { player, .. }
                    | PlayerAction::Revive { player, .. }),
                ) => {
                    let receipts = returned.entry(id).or_default();
                    receipts.remove(&player);
                    let done = actions.player(action.clone());
                    if done && !matches!(action, PlayerAction::Watch { enabled: true, .. }) {
                        receipts.insert(player, action);
                    }
                    done
                }
                Effect::Player(action) => actions.player(action),
                Effect::RoundEnded => {
                    actions.end_round();
                    true
                }
                Effect::Clear(Some(player)) => {
                    if let Some(&entity) = departed.get(&player) {
                        actions.clear_departed(player, entity);
                    }
                    true
                }
                Effect::Clear(None) => {
                    actions.clear(None);
                    true
                }
                Effect::Broadcast { text } => actions.broadcast(text).is_some(),
                Effect::Message { player, text } => ctx.message_match_player(id, player, &text),
                Effect::Teleport { player, to } => actions.teleport(player, to),
                Effect::SetBlock { pos, state } => ctx.set_block_in_match(id, pos, state).is_some(),
                Effect::Equip { player, slots, .. } => {
                    let stacks: Vec<_> = slots
                        .iter()
                        .map(|slot| (slot.slot, slot.item.as_str(), slot.count))
                        .collect();
                    ctx.equip_in_match(id, player, &stacks)
                }
                Effect::Figure { entry, shown } => match (figures, ctx.match_world_id(id)) {
                    (Some(switch), Some(world)) => {
                        actions.reserve_figure() && switch(world, &entry, shown)
                    }
                    _ => false,
                },
                // Scores stay in the game host until scoreboards are rendered.
                Effect::Score { .. } => true,
            };
            if !done {
                dropped.note(id, &name);
            }
            applied += usize::from(done);
        }
    }
    applied
}

/// Run an operator console line of the form `game ...` (relayed with
/// `instance.console.send`). Returns false for other lines.
///
/// - `game log <match>`: print its bounded diagnostics for the operator.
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
            let games = CURRENT
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .upgrade();
            MatchGames::start_match(engine, id, games.as_deref())?;
        }
        "log" => {
            let games = CURRENT
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .upgrade()
                .context("no game host")?;
            let lines = games.log(id).context("no game in that match")?;
            // Only on explicit operator request. Quote guest text as a field.
            for line in lines {
                tracing::info!(match_id = id.0, ?line, "game log");
            }
        }
        other => bail!("unknown game command {other}"),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_props_name_the_slot_and_item_with_a_separate_limit_per_match() {
        use atoll_game_host::{
            Presentation,
            play::{PropBody, PropChange, PropTransform},
        };
        let mut drops = Drops::default();
        let item = atoll_types::ContentId::generate().to_string();
        for slot in 0..32 {
            let missing = Effect::Present(Presentation::Prop {
                slot,
                viewer: None,
                change: PropChange::Show(PropBody {
                    item: item.clone(),
                    at: [0., 64., 0.],
                    yaw: 0.,
                    pitch: 0.,
                    scale: 1.,
                    full_bright: false,
                    transform: PropTransform::Fixed,
                }),
            });
            let label = delivery_label(&missing);
            drops.note(MatchId(1), &label);
            drops.note(MatchId(1), &label);
        }
        drops.note(MatchId(2), "another delivery");
        let log = &drops.0[&MatchId(1)];
        assert_eq!(log.len(), 8);
        assert_eq!(log[7], format!("prop 7 ({item})"));
        assert_eq!(drops.0[&MatchId(2)], ["another delivery"]);
    }

    #[test]
    fn drained_input_never_moves_to_a_returning_player() {
        use atoll_game_host::MatchInput;
        let player = Uuid::from_u128(1);
        let attacker = Uuid::from_u128(2);
        let sample = Sample {
            captured: [(player, 1), (attacker, 2)].into(),
            ..Sample::default()
        };
        let click = MatchInput::BlockUsed {
            player,
            pos: [0; 3],
        };
        let down = MatchInput::Down {
            player,
            attacker: Some(attacker),
        };
        let changed = [(player, 3), (attacker, 2)].into();
        assert_eq!(sample.input(click, &changed), None);
        assert_eq!(sample.input(down.clone(), &changed), None);
        assert_eq!(
            sample.input(down, &[(player, 1), (attacker, 3)].into()),
            Some(MatchInput::Down {
                player,
                attacker: None
            })
        );
    }

    fn seat(uuid: Uuid, name: &str, entity: i32) -> MatchPlayer {
        MatchPlayer {
            uuid,
            name: name.into(),
            entity,
            health: [20.; 2],
            look: [0., 0., 1.],
            position: [0.; 3],
        }
    }

    async fn last_tick(id: MatchId, player: Uuid, other: Uuid) -> anyhow::Result<Arc<MatchGames>> {
        use atoll_game_host::{Capability, testing};
        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests = tokio::task::spawn_blocking(move || testing::fixtures(&target))
            .await?
            .map_err(anyhow::Error::msg)?;
        let games = MatchGames::new(HostPolicy::default())?;
        let mut manifest = GameManifest::new("last-hit", "1").with_setting("round_ticks", "1");
        manifest.capabilities.extend(Capability::ALL);
        games.host().activate(manifest, &fs::read(guests.play)?)?;
        games.attach(id, 1, "last-hit")?;
        let before = Sample {
            players: vec![seat(player, "Runner", 1), seat(other, "Chaser", 2)],
            ..Sample::default()
        };
        games.run(&HashMap::from([(id, before)]));
        assert!(games.start_round(id));
        Ok(games)
    }

    #[tokio::test]
    async fn a_last_blow_scores_on_the_departing_seat_and_cannot_reach_its_replacement()
    -> anyhow::Result<()> {
        use atoll_game_host::MatchInput;
        let id = MatchId(1);
        let player = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let attacker = Some(other);
        let games = last_tick(id, player, other).await?;
        let after = Sample {
            owner: Some((1, 0)),
            players: vec![seat(player, "Runner", 3)],
            captured: [(player, 1), (other, 2)].into(),
            inputs: vec![
                MatchInput::Hit {
                    player,
                    attacker,
                    damage: 22.,
                },
                MatchInput::Down { player, attacker },
            ],
            ..Sample::default()
        };
        games.run(&HashMap::from([(id, after)]));
        let results = games.results.waiting();
        assert_eq!(results.len(), 1);
        let result = results[0].result.as_ref().context("missing verdict")?;
        assert_eq!(result.winner.as_deref(), Some("pursuer"));
        for batch in games.pending().iter() {
            for effect in &batch.effects {
                assert!(!matches!(effect, Effect::Message { player: to, text }
                    if *to == player && matches!(text.as_str(), "hit" | "down")));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_deadline_waits_for_the_seventeenth_hit_even_when_its_attacker_has_left()
    -> anyhow::Result<()> {
        use atoll_game_host::MatchInput;
        let id = MatchId(1);
        let player = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let games = last_tick(id, player, other).await?;
        let tick = games.lock()[&id].tick_count();
        let step = |inputs, combat_pending| {
            let sample = Sample {
                owner: Some((1, 0)),
                players: vec![seat(player, "Runner", 1)],
                captured: [(player, 1), (other, 2)].into(),
                inputs,
                combat_pending,
                ..Sample::default()
            };
            games.run(&HashMap::from([(id, sample)]));
        };
        step(
            vec![
                MatchInput::Hit {
                    player,
                    attacker: None,
                    damage: 1.
                };
                16
            ],
            true,
        );
        assert_eq!(games.lock()[&id].tick_count(), tick);
        assert!(games.results.waiting().is_empty());
        step(
            vec![MatchInput::Hit {
                player,
                attacker: Some(other),
                damage: 2.,
            }],
            false,
        );
        assert_eq!(games.lock()[&id].tick_count(), tick + 1);
        let results = games.results.waiting();
        assert_eq!(results.len(), 1);
        let result = results[0].result.as_ref().context("missing verdict")?;
        assert_eq!(result.winner.as_deref(), Some("pursuer"));
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_revive_blocks_input_until_the_arena_confirms_the_retry() -> anyhow::Result<()>
    {
        use atoll_game_host::{Capability, MatchInput, testing};

        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests = tokio::task::spawn_blocking(move || testing::fixtures(&target))
            .await?
            .map_err(anyhow::Error::msg)?;
        let games = MatchGames::new(HostPolicy::default())?;
        let mut manifest = GameManifest::new("watch", "1");
        manifest.capabilities.extend(Capability::ALL);
        games.host().activate(manifest, &fs::read(guests.play)?)?;
        let id = MatchId(1);
        let player = Uuid::from_u128(1);
        games.attach(id, 1, "watch")?;
        let step = |click: bool, watching: bool, returned| {
            let sample = Sample {
                owner: Some((1, 0)),
                players: vec![MatchPlayer {
                    uuid: player,
                    name: "One".into(),
                    entity: 7,
                    health: [20.; 2],
                    look: [0., 0., 1.],
                    position: [0.; 3],
                }],
                captured: [(player, 7)].into(),
                watchers: if watching {
                    [(player, 7)].into()
                } else {
                    BTreeSet::new()
                },
                inputs: if click {
                    vec![MatchInput::BlockUsed {
                        player,
                        pos: [0; 3],
                    }]
                } else {
                    Vec::new()
                },
                returned,
                ..Sample::default()
            };
            games.run(&HashMap::from([(id, sample)]));
            std::mem::take(&mut *games.pending())
                .into_iter()
                .flat_map(|batch| batch.effects)
                .collect::<Vec<_>>()
        };
        step(false, false, BTreeMap::new());
        assert!(games.start_round(id));
        games.signal(id, "watch", "One");
        step(false, false, BTreeMap::new());
        // The arena refused the first entry. This player can still act.
        assert!(matches!(step(true, false, BTreeMap::new()).as_slice(),
            [Effect::Message { player: recipient, text }] if *recipient == player && text == "block used"
        ));
        games.signal(id, "watch", "One");
        step(false, false, BTreeMap::new());
        assert!(step(true, true, BTreeMap::new()).is_empty());
        games.signal(id, "revive", "One");
        let request = step(false, true, BTreeMap::new());
        let [Effect::Player(revive @ PlayerAction::Revive { .. })] = request.as_slice() else {
            anyhow::bail!("missing revive request");
        };
        // The first delivery was refused. Only the retry should be queued,
        // even though the same sample also carried a click for this player.
        assert_eq!(step(true, true, BTreeMap::new()), request);
        let accepted = step(true, false, [(player, revive.clone())].into());
        assert!(matches!(accepted.as_slice(),
            [Effect::Message { player: recipient, text }] if *recipient == player && text == "block used"
        ));
        assert!(step(false, false, BTreeMap::new()).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn scene_signals_stay_in_order_and_in_the_declared_match() -> anyhow::Result<()> {
        use atoll_game_host::testing;
        use atoll_types::ContentId;
        use serde_json::json;

        // Share the SDK guest build with the menu and integration tests.
        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests = tokio::task::spawn_blocking(move || testing::fixtures(&target))
            .await?
            .map_err(anyhow::Error::msg)?;
        let games = MatchGames::new(HostPolicy::default())?;
        let (build, _) = games
            .host()
            .activate(GameManifest::new("fixture", "1"), &fs::read(guests.first)?)?;
        let (here, there) = (MatchId(1), MatchId(2));
        games.attach(here, 1, "fixture")?;
        games.attach(there, 2, "fixture")?;
        let viewer = PlayerId(Uuid::from_u128(1));
        let departing = PlayerId(Uuid::from_u128(2));
        let member = |id: PlayerId| MatchPlayer {
            entity: 1,
            health: [20.0; 2],
            look: [0.0, 0.0, 1.0],
            uuid: id.0,
            name: "Viewer".into(),
            position: [0.; 3],
        };
        let sample = |players| Sample {
            players,
            ..Sample::default()
        };
        games.run(&HashMap::from([(
            here,
            sample(vec![member(viewer), member(departing)]),
        )]));

        let game: Game = serde_json::from_value(json!({
            "component": build.digest(),
            "map": {"id": ContentId::generate(), "revision": 1,
                "spawns": {"start": {"purpose": "start", "team": null}}, "regions": []},
            "players": {"min": 1, "max": 2},
            "initial_phase": "run", "phases": {"run": []},
            "events": ["arrive", "leave", "ambiguous"], "settings_schema": {}
        }))?;
        let mut shared = game.clone();
        shared.events.retain(|name| name != "ambiguous");
        let mut other_build = game.clone();
        other_build.component = "ab".repeat(32).parse()?;
        other_build.events = vec!["other".into()];
        let declared = declarations([&game, &shared, &other_build].into_iter());
        let (send, receive) = mpsc::channel(8);
        // A valid name from the previous world must not reach this round,
        // even with the same player, match slot, game and guest handle.
        send.try_send(SceneEvent {
            player: viewer,
            slot: here,
            resets: 0,
            entity_id: 1,
            name: "arrive".into(),
        })?;
        for (slot, player, name) in [
            (here, viewer, "arrive"),
            (there, viewer, "arrive"),
            (here, departing, "arrive"),
            (here, viewer, "ambiguous"),
            (here, viewer, "other"),
            (here, viewer, "unknown"),
            (here, viewer, "leave"),
        ] {
            send.try_send(SceneEvent {
                player,
                slot,
                resets: 1,
                entity_id: 1,
                name: name.into(),
            })
            .map_err(|_| anyhow::anyhow!("scene event queue full"))?;
        }
        drop(send);
        // A transfer after enqueue must neither deliver to the old match
        // nor redirect a queued signal to the player's new match.
        games.run(&HashMap::from([
            (here, sample(vec![member(viewer)])),
            (there, sample(vec![member(departing)])),
        ]));
        deliver_scene_events(Arc::downgrade(&games), declared, receive, |event| {
            event.resets == 1
        })
        .await;
        let signals = |game: &GameMatch| {
            game.log()
                .into_iter()
                .filter(|line| line.starts_with("signal "))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            games.with(here, signals).unwrap(),
            ["signal arrive", "signal leave"]
        );
        assert!(games.with(there, signals).unwrap().is_empty());
        Ok(())
    }

    /// One player leaves while the world is replaced, another comes in.
    #[tokio::test]
    async fn a_player_who_leaves_during_a_reset_leaves_the_game_once() -> anyhow::Result<()> {
        use atoll_game_host::testing;

        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .context("target directory")?
            .join("tmp");
        let guests = tokio::task::spawn_blocking(move || testing::fixtures(&target))
            .await?
            .map_err(anyhow::Error::msg)?;
        let games = MatchGames::new(HostPolicy::default())?;
        games
            .host()
            .activate(GameManifest::new("fixture", "1"), &fs::read(guests.first)?)?;
        let id = MatchId(1);
        games.attach(id, 1, "fixture")?;
        let run = |generation, players: &[u128]| {
            let players = players
                .iter()
                .map(|&player| MatchPlayer {
                    entity: player as i32,
                    look: [0., 0., 1.],
                    health: [20.; 2],
                    uuid: Uuid::from_u128(player),
                    name: format!("P{player}"),
                    position: [0.; 3],
                })
                .collect();
            games.run(&HashMap::from([(
                id,
                Sample {
                    generation,
                    players,
                    ..Sample::default()
                },
            )]));
        };
        let roster = || {
            let mut players = games.with(id, GameMatch::players).unwrap_or_default();
            players.sort();
            players
        };
        let lines = |start: &str| {
            games.with(id, |game| {
                let log = game.log();
                log.iter().filter(|line| line.starts_with(start)).count()
            })
        };
        run(0, &[1, 2]);
        assert!(games.start_round(id));
        games.reset(id, 1);
        assert!(roster().is_empty());
        // A roster read before the swap still names everybody.
        run(0, &[1, 2]);
        assert!(roster().is_empty());
        run(1, &[1, 3]);
        assert_eq!(roster(), [Uuid::from_u128(1), Uuid::from_u128(3)]);
        assert_eq!(lines("left "), Some(2));
        assert_eq!(lines("joined "), Some(4));
        assert_eq!(lines("round 1 ended aborted"), Some(1));
        assert_eq!(games.pending_results(), 1);
        games.signal(id, "last-line", "");
        let last = games.log(id).context("live log")?;
        assert!(last.iter().any(|line| line == "signal last-line"));
        games.detach(id);
        assert!(games.status(id).is_none());
        assert_eq!(games.log(id), Some(last));
        Ok(())
    }

    fn round(winner: &str) -> RoundRecord {
        RoundRecord {
            result_at: None,
            sessions: vec![],
            sealed_at: Some(std::time::UNIX_EPOCH + Duration::from_secs(60)),
            match_id: 1,
            game: "ring".into(),
            version: "1".into(),
            digest: "ab".repeat(32),
            round: 1,
            outcome: RoundOutcome::Finished,
            result: Some(atoll_game_host::RoundResult {
                winner: Some(winner.into()),
                winner_player: None,
                placements: Vec::new(),
                summary: String::new(),
            }),
            stats: BTreeMap::new(),
        }
    }

    #[test]
    fn a_failed_write_cannot_make_an_old_round_look_new() {
        let root = tempfile::tempdir().unwrap();
        let files = ResultFiles::default();
        let key = (InstanceId::generate(), 1);
        let record = round("red");
        let blocked = root.path().join("blocked");
        fs::write(&blocked, []).unwrap();
        files.set_dir(blocked, key);
        assert!(files.commit(&record).is_err());
        let dir = root.path().join("available");
        files.set_dir(dir.clone(), key);
        files.commit(&record).unwrap();
        let file = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let stored: GameRecord = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(
            stored.sealed_at,
            Some("1970-01-01T00:01:00Z".parse().unwrap())
        );
    }

    #[test]
    fn every_generation_and_replica_writes_its_own_file() {
        let root = tempfile::tempdir().unwrap();
        let files = ResultFiles::default();
        let (first, second) = (InstanceId::generate(), InstanceId::generate());
        for origin in [(first, 1), (first, 2), (second, 1)] {
            files.set_dir(root.path().to_owned(), origin);
            files.commit(&round("red")).unwrap();
            // The host offers a record again after an error.
            files.commit(&round("red")).unwrap();
        }
        let mut keys: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| {
                let bytes = fs::read(entry.unwrap().path()).unwrap();
                serde_json::from_slice::<GameRecord>(&bytes).unwrap().key
            })
            .collect();
        keys.sort();
        let mut expected: Vec<_> = [(first, 1), (first, 2), (second, 1)]
            .iter()
            .map(|(instance, generation)| {
                format!("{instance}/{generation}/ring/{}/1/1", "ab".repeat(32))
            })
            .collect();
        expected.sort();
        assert_eq!(keys, expected);
    }

    #[test]
    fn a_different_record_under_a_stored_key_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let files = ResultFiles::default();
        files.set_dir(root.path().to_owned(), (InstanceId::generate(), 1));
        files.commit(&round("red")).unwrap();
        let error = files.commit(&round("blue")).unwrap_err();
        assert!(error.contains("another record"), "{error}");
    }
}
