//! The [`Game`] trait, its [`Ctx`] and the adapter behind [`crate::export_game!`].

use std::{collections::BTreeMap, str::FromStr};

#[cfg(not(target_arch = "wasm32"))]
use crate::play::Action;
use crate::{
    GameEvent, HostError, InputEvent, MatchInfo, Player, PlayerId, RoundOutcome, Vec3, play::call,
};
#[cfg(target_arch = "wasm32")]
use crate::{host, messages, teleport, timers};

/// What every callback of a match can see and do.
#[derive(Debug)]
pub struct Ctx {
    info: MatchInfo,
    tick: u64,
    round: u32,
    roster: BTreeMap<PlayerId, String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mock: crate::play::Mock,
}

impl Ctx {
    pub(crate) fn new(info: MatchInfo) -> Self {
        // Atoll's WASI wall clock starts at the epoch, 50 ms per match tick.
        // On reload the first round can start before the next tick callback.
        #[cfg(target_os = "wasi")]
        let tick = {
            let elapsed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            u64::try_from(elapsed.as_millis() / 50).unwrap_or(u64::MAX)
        };
        #[cfg(not(target_os = "wasi"))]
        let tick = 0;
        Self {
            info,
            tick,
            round: 0,
            roster: BTreeMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            mock: crate::play::Mock::default(),
        }
    }

    /// Immutable inputs of the match.
    pub fn info(&self) -> &MatchInfo {
        &self.info
    }

    /// Completed match ticks.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Current round, zero before the first.
    pub fn round(&self) -> u32 {
        self.round
    }

    /// Players in the match, by handle.
    pub fn players(&self) -> impl Iterator<Item = PlayerId> + '_ {
        self.roster.keys().copied()
    }

    /// Number of players in the match.
    pub fn player_count(&self) -> usize {
        self.roster.len()
    }

    /// Display name of a player in the match.
    pub fn name(&self, player: PlayerId) -> Option<&str> {
        self.roster.get(&player).map(String::as_str)
    }

    /// A setting from the game definition.
    pub fn setting(&self, key: &str) -> Option<&str> {
        self.info.setting(key)
    }

    /// Read a named credential for this server generation (capability `secrets`).
    pub fn secret(&self, name: &str) -> Result<crate::Secret, HostError> {
        call!(crate::secret(name), {
            let _ = name;
            Err(HostError::Denied)
        })
    }

    /// A setting parsed as `T`, or `default` when it is missing or malformed.
    pub fn setting_or<T: FromStr>(&self, key: &str, default: T) -> T {
        self.setting(key)
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(default)
    }

    /// Randomness seeded by the match seed and the current round, so every
    /// round of a replay draws the same values.
    pub fn rng(&self) -> crate::Rng {
        crate::Rng::new(
            self.info
                .seed
                .wrapping_mul(0x0100_0000_01B3)
                .wrapping_add(u64::from(self.round)),
        )
    }

    /// Finished rounds since this player's last positive change to a statistic
    /// (`stats`). Zero means last round. The server snapshots up to sixteen
    /// rounds of this game at round start. Offline replays have no history.
    pub fn rounds_since_stat(
        &self,
        player: PlayerId,
        stat: &str,
    ) -> Result<Option<u32>, HostError> {
        call!(
            crate::bindings::atoll::game::stats::rounds_since_stat(player, stat),
            Ok(self.mock.stat_ages.get(&(player, stat.to_owned())).copied())
        )
    }

    /// Write a diagnostic line to the match log.
    pub fn log(&self, line: &str) {
        call!(host::log(line), {
            let _ = self.mock.record(Action::Log(line.into()));
        });
    }

    /// Message every player (capability `messages`).
    pub fn broadcast(&self, text: &str) -> Result<(), HostError> {
        call!(
            messages::broadcast(text),
            self.mock.record(Action::Message(None, text.into()))
        )
    }

    /// Message one player (capability `messages`).
    pub fn send(&self, player: PlayerId, text: &str) -> Result<(), HostError> {
        call!(
            messages::send(player, text),
            self.mock.record(Action::Message(Some(player), text.into()))
        )
    }

    /// Move a player within the match world (capability `teleport`).
    pub fn teleport(&self, player: PlayerId, to: Vec3) -> Result<(), HostError> {
        call!(
            teleport::teleport(player, to),
            self.mock.record(Action::Teleport(player, to))
        )
    }

    /// Where a player is at the start of this tick (capability `positions`).
    pub fn position(&self, player: PlayerId) -> Result<Vec3, HostError> {
        call!(
            crate::bindings::atoll::game::positions::position(player),
            self.mock
                .positions
                .get(&player)
                .copied()
                .ok_or(HostError::InvalidHandle)
        )
    }

    /// Equip a kit with the given saved layout (`kits`). The native mock
    /// records the resolved slots so an author can check their contents.
    pub fn equip(
        &self,
        player: PlayerId,
        kit: &crate::kits::Kit,
        saved: &[(&str, u32)],
    ) -> Result<(), crate::kits::KitError> {
        call!(kit.equip(player, saved), {
            self.mock
                .record(Action::Equip(player, kit.id.clone(), kit.layout(saved)?))
                .map_err(crate::kits::KitError::Host)
        })
    }

    /// Show an NPC or hologram of the release, by content ID, at its places on
    /// this match's map (capability `figures`).
    pub fn show_figure(&self, entry: &str) -> Result<(), HostError> {
        call!(
            crate::bindings::atoll::game::figures::show(entry),
            self.mock.record(Action::Figure(entry.into(), true))
        )
    }

    /// Remove an NPC or hologram from this match (capability `figures`).
    pub fn remove_figure(&self, entry: &str) -> Result<(), HostError> {
        call!(
            crate::bindings::atoll::game::figures::remove(entry),
            self.mock.record(Action::Figure(entry.into(), false))
        )
    }

    /// Deliver [`Game::timer`] with `tag` after `ticks` match ticks
    /// (capability `timers`). Returns the timer ID for [`Ctx::cancel`].
    pub fn after(&self, ticks: u32, tag: u32) -> Result<u32, HostError> {
        call!(timers::schedule(ticks, tag), self.mock.after(ticks, tag))
    }

    /// Cancel a pending timer. Returns whether it was still pending.
    pub fn cancel(&self, timer: u32) -> Result<bool, HostError> {
        call!(timers::cancel(timer), self.mock.cancel(timer))
    }

    /// Report a result for the current round (`results`). A native test
    /// can inspect the outcome before the round finishes.
    pub fn commit(&self, outcome: crate::progress::Outcome) -> Result<(), HostError> {
        call!(outcome.commit(), self.mock.record(Action::Commit(outcome)))
    }

    /// Finish the current round. [`Game::round_ended`] follows this callback.
    pub fn finish_round(&self) -> Result<(), HostError> {
        call!(
            host::finish_round(RoundOutcome::Finished),
            self.mock.record(Action::FinishRound)
        )
    }
}

/// A game: one value per match, created when the match is created.
///
/// Callbacks arrive in match order: [`Game::new`] first, then joins, rounds,
/// ticks, timers and signals, and [`Game::round_ended`] after every round. All
/// methods but `new` have empty defaults.
pub trait Game: Sized + 'static {
    /// Create the game for a match. An error rejects the match.
    fn new(ctx: &Ctx) -> Result<Self, String>;

    /// A round started. [`Ctx::round`] is its number.
    fn round_started(&mut self, ctx: &Ctx) {
        let _ = ctx;
    }

    /// A player joined. The roster in `ctx` already contains them.
    fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
        let _ = (ctx, player);
    }

    /// A player left. The roster no longer contains them and the handle is invalid.
    fn player_left(&mut self, ctx: &Ctx, player: PlayerId) {
        let _ = (ctx, player);
    }

    /// One match tick passed. [`Ctx::tick`] is its number.
    fn tick(&mut self, ctx: &Ctx) {
        let _ = ctx;
    }

    /// A timer from [`Ctx::after`] fired.
    fn timer(&mut self, ctx: &Ctx, tag: u32) {
        let _ = (ctx, tag);
    }

    /// The host or an operator sent a named signal.
    fn signal(&mut self, ctx: &Ctx, name: &str, payload: &str) {
        let _ = (ctx, name, payload);
    }

    /// A player used an item or a block, took a hit or went down.
    /// The `events` grant enables these notifications. A hit has already
    /// been decided by the time the game receives it.
    fn input(&mut self, ctx: &Ctx, input: InputEvent) {
        let _ = (ctx, input);
    }

    /// The round ended. A safe point: the host may switch builds after it.
    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        let _ = (ctx, outcome);
    }
}

/// Holds one game and its context and forwards the raw callbacks.
#[derive(Debug)]
pub struct Runner<G> {
    ctx: Ctx,
    game: G,
}

impl<G: Game> Runner<G> {
    /// `match-created`.
    pub fn create(info: MatchInfo) -> Result<Self, String> {
        let ctx = Ctx::new(info);
        let game = G::new(&ctx)?;
        Ok(Self { ctx, game })
    }

    /// `round-started`.
    pub fn round_started(&mut self, round: u32) {
        self.ctx.round = round;
        self.game.round_started(&self.ctx);
    }

    /// `player-joined`.
    pub fn player_joined(&mut self, player: Player) {
        self.ctx.roster.insert(player.id, player.name);
        self.game.player_joined(&self.ctx, player.id);
    }

    /// `player-left`.
    pub fn player_left(&mut self, player: PlayerId) {
        self.ctx.roster.remove(&player);
        self.game.player_left(&self.ctx, player);
    }

    /// `tick`.
    pub fn tick(&mut self, tick: u64) {
        self.ctx.tick = tick;
        self.game.tick(&self.ctx);
    }

    /// `on-input`.
    pub fn on_input(&mut self, input: InputEvent) {
        self.game.input(&self.ctx, input);
    }

    /// On a native build, configure the next responses and inspect the calls
    /// made by this instance. Each game has its own mock.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn mock(&mut self) -> &mut crate::play::Mock {
        &mut self.ctx.mock
    }

    /// Inspect the game under test.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn game(&self) -> &G {
        &self.game
    }

    /// `on-event`.
    pub fn on_event(&mut self, event: GameEvent) {
        match event {
            GameEvent::Timer(timer) => {
                #[cfg(not(target_arch = "wasm32"))]
                self.ctx.mock.fired(timer.id);
                self.game.timer(&self.ctx, timer.tag);
            }
            GameEvent::Signal(signal) => {
                self.game.signal(&self.ctx, &signal.name, &signal.payload);
            }
        }
    }

    /// `round-ended`.
    pub fn round_ended(&mut self, round: u32, outcome: RoundOutcome) {
        self.ctx.round = round;
        self.game.round_ended(&self.ctx, outcome);
    }
}
