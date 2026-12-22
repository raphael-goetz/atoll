//! Arena matches running game builds.
//!
//! [`MatchGames`] owns one [`GameMatch`] per arena match that has a game. Each
//! [`MatchGames::step`] reads the match rosters at a tick boundary, delivers
//! joins, leaves, the match tick and due timers to every guest on a blocking
//! worker, then applies the validated effects at the next tick boundary.
//! Guest code never runs on the engine's tick thread, and a match whose guest
//! ended keeps its world until the arena resets or closes it.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context;
use atoll_game_host::{
    Effect, GameHost, GameManifest, GameMatch, HostPolicy, MatchError, MatchStatus, RoundOutcome,
};
use atoll_pumpkin::{CommandError, CommandQueue, MatchId, MatchPlayer};
use atoll_types::PlayerId;
use tracing::warn;

/// Engine tick length. One game tick is delivered per step.
pub const STEP: Duration = Duration::from_millis(50);

/// Game instances of the arena matches on this server.
pub struct MatchGames {
    host: GameHost,
    matches: Mutex<BTreeMap<MatchId, GameMatch>>,
    // Guest handles of the players in `matches`. Lock `matches` first.
    handles: Mutex<HashMap<(MatchId, PlayerId), u32>>,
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
        Ok(Arc::new(Self {
            host: GameHost::new(policy)?,
            matches: Mutex::default(),
            handles: Mutex::default(),
        }))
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

    /// Activate every `<name>.wasm` in `dir` with its `<name>.json` manifest.
    /// Returns the number of activated builds. Invalid builds are skipped
    /// with a warning and leave the previous build of their game active.
    pub fn load_dir(&self, dir: &Path) -> anyhow::Result<usize> {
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
            match self.host.activate(manifest, &bytes) {
                Ok(_) => activated += 1,
                Err(error) => warn!(%error, "game build rejected"),
            }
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
