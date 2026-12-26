//! Arena matches running game builds.
//!
//! [`MatchGames`] owns one [`GameMatch`] per arena match that has a game. Each
//! [`MatchGames::step`] waits for one engine tick boundary. There it applies
//! the effects of the previous step and reads the match rosters, then delivers
//! joins, leaves, the match tick and due timers to every guest on a blocking
//! worker. One boundary per step keeps match ticks at the engine's rate.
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
    io::{Error, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Duration,
};

use anyhow::{Context, bail};
use atoll_control::{GamePlacement, GameRecord, GameStat, RoundEnd};
use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MatchError, MatchStatus, ProgressSink,
    RoundOutcome, RoundRecord,
};
use atoll_pumpkin::{CommandError, CommandQueue, MatchId, MatchPlayer, RunningEngine, TickContext};
use atoll_types::{InstanceId, PlayerId, Timestamp};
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

/// Durable outbox of sealed rounds: one file per record key.
#[derive(Default)]
pub struct ResultFiles {
    target: Mutex<Option<Target>>,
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
                    Ok(())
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

/// Engine tick length: how long the driver waits when it has no boundary to
/// wait for, because no match has a game or the command queue is full.
pub const STEP: Duration = Duration::from_millis(50);

/// Shows (true) or hides an NPC or hologram of the release, by content ID, in
/// the world of a match. Returns false if the entry has no place here.
pub(crate) type FigureSwitch = Box<dyn Fn(Uuid, &str, bool) -> bool + Send + Sync>;

/// Game instances of the arena matches on this server.
pub struct MatchGames {
    host: GameHost,
    results: Arc<ResultFiles>,
    matches: Mutex<BTreeMap<MatchId, GameMatch>>,
    /// Effects of the last step, applied at the next tick boundary.
    pending: Mutex<Vec<(MatchId, Vec<Effect>)>>,
    // Guest handles of the players in `matches`. Lock `matches` first.
    handles: Mutex<HashMap<(MatchId, PlayerId), u32>>,
    figures: OnceLock<FigureSwitch>,
}

/// What one step did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StepReport {
    /// Matches that received a tick.
    pub ticked: usize,
    /// Effects of the previous step applied to the engine.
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
            pending: Mutex::default(),
            handles: Mutex::default(),
            figures: OnceLock::new(),
        });
        *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&games);
        Ok(games)
    }

    /// Connect the placed NPCs and holograms of the release. The first call
    /// counts.
    pub(crate) fn set_figures(&self, switch: FigureSwitch) {
        let _ = self.figures.set(switch);
    }

    /// The durable outbox of sealed rounds.
    pub fn results(&self) -> &ResultFiles {
        &self.results
    }

    /// The host that validates and activates builds.
    pub fn host(&self) -> &GameHost {
        &self.host
    }

    fn handles(&self) -> std::sync::MutexGuard<'_, HashMap<(MatchId, PlayerId), u32>> {
        self.handles.lock().unwrap_or_else(PoisonError::into_inner)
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
        if let Some(previous) = matches.get(&id) {
            game.continue_from(previous.round());
        }
        if let Some(mut previous) = matches.insert(id, game) {
            previous.close();
        }
        self.handles().retain(|(of, _), _| *of != id);
    }

    /// Run a build in a match by component digest. A match without a game
    /// starts it at once. A running game switches at its next safe point. A
    /// game that ended is replaced, and the new one continues its round number.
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
            self.results.set_dir(parent.join(RESULTS_DIR), assignment);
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
        let mut matches = self.lock();
        if let Some(mut game) = matches.remove(&id) {
            game.close();
        }
        self.handles().retain(|(of, _), _| *of != id);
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

    /// Deliver a signal from a player to the running match they are in. The
    /// match must run the build with this component digest. The payload is the
    /// player's handle in that match, in decimal.
    pub fn signal_from(&self, player: PlayerId, component: &str, name: &str) -> anyhow::Result<()> {
        let mut matches = self.lock();
        let (id, game) = matches
            .iter_mut()
            .find(|(_, game)| {
                game.status() == &MatchStatus::Running && game.players().contains(&player.0)
            })
            .context("the player is in no match with a running game")?;
        anyhow::ensure!(
            game.build().digest() == component,
            "the player's match runs another game or build"
        );
        let handle = self.handles().get(&(*id, player)).copied();
        let handle = handle.context("the player has no handle in this match")?;
        game.signal(name, &handle.to_string());
        Ok(())
    }

    /// Run `inspect` on a match's game.
    pub fn with<T>(&self, id: MatchId, inspect: impl FnOnce(&GameMatch) -> T) -> Option<T> {
        self.lock().get(&id).map(inspect)
    }

    /// Status of a match's game.
    pub fn status(&self, id: MatchId) -> Option<MatchStatus> {
        self.with(id, |game| game.status().clone())
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Vec<(MatchId, Vec<Effect>)>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One game tick for every match: apply the effects of the previous step,
    /// sync rosters and run the guests. Waits for one tick boundary. Returns
    /// none without waiting if no match has a game.
    pub async fn step(
        self: &Arc<Self>,
        commands: &CommandQueue,
    ) -> Result<Option<StepReport>, CommandError> {
        let ids: Vec<MatchId> = self.lock().keys().copied().collect();
        if ids.is_empty() && self.pending().is_empty() {
            return Ok(None);
        }
        let games = Arc::clone(self);
        let (_, (queued, applied, rosters)) = commands
            .try_enqueue(move |ctx| {
                // Taken here, so a full queue leaves them for the next step.
                let effects = std::mem::take(&mut *games.pending());
                let queued: usize = effects.iter().map(|(_, effects)| effects.len()).sum();
                let applied = apply(ctx, effects, games.figures.get());
                let rosters = ids
                    .into_iter()
                    .filter_map(|id| Some((id, ctx.match_players(id)?)))
                    .collect::<HashMap<_, _>>();
                (queued, applied, rosters)
            })?
            .wait()
            .await?;
        let games = Arc::clone(self);
        let ticked = tokio::task::spawn_blocking(move || {
            let (ticked, effects) = games.run(&rosters);
            *games.pending() = effects;
            ticked
        })
        .await
        .map_err(|_| CommandError::Closed)?;
        Ok(Some(StepReport {
            ticked,
            applied,
            dropped: queued - applied,
        }))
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
                self.handles().remove(&(*id, PlayerId(gone)));
            }
            let known: BTreeSet<_> = game.players().into_iter().collect();
            for player in present
                .iter()
                .filter(|player| !known.contains(&player.uuid))
            {
                if let Some(handle) = game.player_joined(player.uuid, &player.name) {
                    self.handles().insert((*id, PlayerId(player.uuid)), handle);
                }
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

    /// Step at every tick boundary until the engine's queue closes.
    pub fn spawn(self: &Arc<Self>, commands: CommandQueue) -> tokio::task::JoinHandle<()> {
        let games = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match games.step(&commands).await {
                    // The step waited for a boundary.
                    Ok(Some(_)) => {}
                    Ok(None) | Err(CommandError::Full) => tokio::time::sleep(STEP).await,
                    Err(CommandError::Closed) => break,
                }
            }
        })
    }
}

/// Apply the validated effects of every match. Returns how many reached their
/// target.
fn apply(
    ctx: &TickContext<'_>,
    effects: Vec<(MatchId, Vec<Effect>)>,
    figures: Option<&FigureSwitch>,
) -> usize {
    let mut applied = 0;
    for (id, effects) in effects {
        for effect in effects {
            let done = match effect {
                Effect::Broadcast { text } => {
                    ctx.broadcast_to_match(id, text);
                    true
                }
                Effect::Message { player, text } => ctx.message_match_player(id, player, &text),
                Effect::Teleport { player, to } => ctx.teleport_in_match(id, player, to),
                Effect::SetBlock { pos, state } => ctx.set_block_in_match(id, pos, state).is_some(),
                Effect::Equip { player, slots, .. } => {
                    let stacks: Vec<_> = slots
                        .iter()
                        .map(|slot| (slot.slot, slot.item.as_str(), slot.count))
                        .collect();
                    ctx.equip_in_match(id, player, &stacks)
                }
                Effect::Figure { entry, shown } => match (figures, ctx.match_world_id(id)) {
                    (Some(switch), Some(world)) => switch(world, &entry, shown),
                    _ => false,
                },
                // Scores stay in the game host until scoreboards are rendered.
                Effect::Score { .. } => true,
            };
            applied += usize::from(done);
        }
    }
    applied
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

#[cfg(test)]
mod tests {
    use super::*;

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
