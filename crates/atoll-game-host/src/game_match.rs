//! One match: one store, one instance, its roster, timers, scores and budget.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::bindings::atoll::game::types::{
    BlockPos, BlockUse, DownInfo, HitInfo, InputEvent, ItemUse,
};
use crate::{Capability, MatchInput, WorldView};
use uuid::Uuid;
use wasmtime::{Store, Trap};

use crate::{
    Budget, BuildError, Builds, Effect, EndReason, GameBuild, Loadout, MatchError, ProgressSink,
    Refusal, ReloadPolicy, RoundOutcome, RoundRecord, SecretSource,
    bindings::{
        Game,
        atoll::game::types::{GameEvent, MatchInfo, Player, Setting, Signal, TimerFired},
    },
    state::{MatchData, MatchState, Member},
};

/// Whether a match still runs guest code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MatchStatus {
    /// Callbacks are delivered.
    Running,
    /// The guest is stopped and its handles and timers are released.
    Ended(EndReason),
}

#[derive(Default)]
struct Publication {
    round: u32,
    before_start: Option<crate::state::Timers>,
    records: Vec<RoundRecord>,
    ticked: bool,
}

/// A running match of one game build. Callbacks run on the caller's thread and
/// return once the guest finished or its budget ran out.
pub struct GameMatch {
    id: u32,
    seed: u64,
    build: Arc<GameBuild>,
    builds: Arc<Builds>,
    budget: Budget,
    clock: Arc<AtomicU64>,
    store: Store<MatchState>,
    instance: Option<Game>,
    status: MatchStatus,
    round: u32,
    reloads: u32,
    /// Build assigned to this match, applied at its next safe point.
    pending: Option<Arc<GameBuild>>,
    progress: Option<Arc<dyn ProgressSink>>,
    /// Sealed rounds not yet accepted by the sink, oldest first.
    outbox: VecDeque<RoundRecord>,
    // While an engine boundary or provisional start runs, no result may
    // reach the durable sink until the same world is still authoritative.
    staged: Option<Publication>,
    writes: Arc<()>,
    awaiting_world: bool,
    reload_due: bool,
    // Closing effects occupy the first n positions and use `writes`.
    // Later setup already owns the next round's delivery lease.
    completed_effects: Option<(usize, Arc<()>)>,
}

/// Pause new rounds at this many waiting records. Open rounds can still finish.
pub const MAX_PENDING_ROUNDS: usize = 128;

const INPUT_CALLBACK: &str = "on-input";
// Two callbacks for a lethal pair and one for the guest tick.
const INPUT_RESERVE: u64 = 3;
// Keep the continuing guest's tick and a possible round end out of replay.
const REPLAY_RESERVE: u64 = 2;

// Only host-owned releases can outlive their guest on the same map.
fn is_cleanup(effect: &Effect) -> bool {
    matches!(effect, Effect::Clear(_) | Effect::RoundEnded)
}

fn info(id: u32, seed: u64, build: &GameBuild) -> MatchInfo {
    MatchInfo {
        match_id: id,
        seed,
        game: build.manifest.game.clone(),
        version: build.manifest.version.clone(),
        settings: build
            .manifest
            .settings
            .iter()
            .map(|(key, value)| Setting {
                key: key.clone(),
                value: value.clone(),
            })
            .collect(),
    }
}

fn new_store(
    build: &GameBuild,
    budget: Budget,
    seed: u64,
    clock: &Arc<AtomicU64>,
    secrets: Option<Arc<dyn SecretSource>>,
) -> Store<MatchState> {
    let mut state = MatchState::new(budget, &build.manifest, seed, clock, secrets);
    state.block_states = build.block_states;
    let mut store = Store::new(build.pre.engine(), state);
    store.limiter(|state| state);
    store
}

// Only the driver replenishes this allowance. The host clock advances
// between the input callbacks and the tick, inside the same budget.
fn available(state: &MatchState) -> u64 {
    state
        .budget
        .step_fuel()
        .saturating_sub(state.data.play.fuel_spent)
}

fn charge_fuel(store: &mut Store<MatchState>, start: u64) {
    // Fail closed on a store that cannot report its remaining fuel.
    let used = start.saturating_sub(store.get_fuel().unwrap_or_default());
    let play = &mut store.data_mut().data.play;
    play.fuel_spent = play.fuel_spent.saturating_add(used);
}

/// Run one callback within both the individual and whole-step limits.
fn run<R>(
    store: &mut Store<MatchState>,
    instance: &Game,
    callback: &'static str,
    call: impl FnOnce(&Game, &mut Store<MatchState>) -> wasmtime::Result<R>,
) -> Result<R, EndReason> {
    store.data_mut().begin_callback();
    let fuel = store
        .data()
        .budget
        .fuel_per_callback
        .min(available(store.data()));
    store.set_fuel(fuel).map_err(|error| EndReason::Trap {
        callback,
        message: store.data().diagnostic(&format!("{error:#}")),
    })?;
    let value = call(instance, store);
    charge_fuel(store, fuel);
    value.map_err(|error| {
        if error.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
            EndReason::FuelExhausted { callback }
        } else if store.data().memory_exceeded {
            EndReason::MemoryLimit {
                callback,
                limit: store.data().budget.memory_bytes,
            }
        } else {
            // The cause first: a long backtrace would push it out of the bound.
            EndReason::Trap {
                callback,
                message: store
                    .data()
                    .diagnostic(&format!("{}: {error:#}", error.root_cause())),
            }
        }
    })
}

/// Instantiate a build and deliver `match-created`.
fn instantiate(
    store: &mut Store<MatchState>,
    build: &GameBuild,
    info: &MatchInfo,
) -> Result<Game, MatchError> {
    store.data_mut().begin_callback();
    let fuel = store
        .data()
        .budget
        .fuel_per_callback
        .min(available(store.data()));
    store
        .set_fuel(fuel)
        .map_err(|error| MatchError::Instantiate(store.data().diagnostic(&format!("{error:#}"))))?;
    // Load the original callback table for every build. The second export
    // is optional, even when an operator grants events to an older guest.
    let raw = build.pre.instance_pre().instantiate(&mut *store);
    charge_fuel(store, fuel);
    let raw = raw
        .map_err(|error| MatchError::Instantiate(store.data().diagnostic(&format!("{error:#}"))))?;
    let instance = Game::new(&mut *store, &raw)
        .map_err(|error| MatchError::Instantiate(store.data().diagnostic(&format!("{error:#}"))))?;
    if build.manifest.capabilities.contains(&Capability::Events)
        && let Some(interface) = raw.get_export_index(&mut *store, None, "atoll:game/events@0.1.0")
    {
        let index = raw
            .get_export_index(&mut *store, Some(&interface), "on-input")
            .ok_or_else(|| MatchError::Instantiate("events is missing on-input".into()))?;
        let input = raw
            .get_typed_func(&mut *store, index)
            .map_err(|_| MatchError::Instantiate("events.on-input has the wrong type".into()))?;
        store.data_mut().input = Some(input);
    }
    run(store, &instance, "match-created", |game, store| {
        game.atoll_game_callbacks().call_match_created(store, info)
    })
    .map_err(MatchError::Ended)?
    .map_err(|reason| MatchError::Rejected(store.data().diagnostic(&reason)))?;
    Ok(instance)
}

impl GameMatch {
    pub(crate) fn start(
        id: u32,
        seed: u64,
        build: Arc<GameBuild>,
        builds: Arc<Builds>,
        budget: Budget,
        progress: Option<Arc<dyn ProgressSink>>,
        secrets: Option<Arc<dyn SecretSource>>,
    ) -> Result<Self, MatchError> {
        let clock = Arc::new(AtomicU64::new(0));
        let mut store = new_store(&build, budget, seed, &clock, secrets);
        let instance = instantiate(&mut store, &build, &info(id, seed, &build))?;
        tracing::info!(match_id = id, game = %build.manifest.game, version = %build.manifest.version, "game match started");
        Ok(Self {
            id,
            seed,
            build,
            builds,
            budget,
            clock,
            store,
            instance: Some(instance),
            status: MatchStatus::Running,
            round: 0,
            reloads: 0,
            pending: None,
            progress,
            outbox: VecDeque::new(),
            staged: None,
            writes: Arc::new(()),
            awaiting_world: false,
            reload_due: false,
            completed_effects: None,
        })
    }

    /// Instantiate a build in a throwaway store and deliver `match-created`.
    pub(crate) fn trial(
        build: &GameBuild,
        budget: &Budget,
        secrets: Option<Arc<dyn SecretSource>>,
    ) -> Result<(), String> {
        let clock = Arc::new(AtomicU64::new(0));
        let mut store = new_store(build, *budget, 0, &clock, secrets);
        instantiate(&mut store, build, &info(0, 0, build))
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// Host-local match number.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The build this match currently runs.
    pub fn build(&self) -> &Arc<GameBuild> {
        &self.build
    }

    /// Whether the guest still runs.
    pub fn status(&self) -> &MatchStatus {
        &self.status
    }

    /// Completed hot reloads.
    pub fn reloads(&self) -> u32 {
        self.reloads
    }

    /// Current round number, zero before the first round.
    pub fn round(&self) -> u32 {
        self.round
    }

    /// Count rounds on from `round`, for a game that replaces another one in
    /// the same match. Records are named by match and round, so a second round
    /// one would be taken for a repetition of the first.
    pub fn continue_from(&mut self, round: u32) {
        self.round = self.round.max(round);
    }

    /// Whether a round is in progress.
    pub fn round_active(&self) -> bool {
        self.store.data().data.round_active
    }

    /// Completed match ticks.
    pub fn tick_count(&self) -> u64 {
        self.store.data().data.tick
    }

    /// Players in the match roster, by engine identity.
    pub fn players(&self) -> Vec<Uuid> {
        self.data()
            .roster
            .values()
            .map(|member| member.uuid)
            .collect()
    }

    /// Bounded guest and host diagnostics, oldest first.
    pub fn log(&self) -> Vec<String> {
        self.data().log.iter().cloned().collect()
    }

    /// Record a refused delivery after the engine resolved the target.
    pub fn dropped_effect(&mut self, reason: &str) {
        self.store.data_mut().push_log(format!("Dropped {reason}"));
    }

    /// Drain diagnostics once into a virtual match report.
    pub fn take_log(&mut self) -> Vec<String> {
        self.data_mut().log.drain(..).collect()
    }

    /// Calls refused for missing capabilities.
    pub fn refusals(&self) -> &[Refusal] {
        &self.data().refusals
    }

    /// Current scores by objective and player.
    pub fn scores(&self) -> &BTreeMap<(String, Uuid), i32> {
        &self.data().scores
    }

    /// Record where a player of the match is. Guests read it through the
    /// `positions` capability. Unknown players are ignored.
    pub fn set_position(&mut self, player: Uuid, position: [f64; 3]) {
        if let Some(handle) = self.data().handle(player) {
            self.data_mut().positions.insert(handle, position);
        }
    }

    /// Install the read-only, non-loading view of this match generation.
    pub fn set_world(&mut self, view: Arc<dyn WorldView>) {
        self.data_mut().play.view = Some(view);
        if std::mem::take(&mut self.awaiting_world) && self.status == MatchStatus::Running {
            self.reload_due = false;
            self.safe_point();
        }
    }

    /// A live driver confirms spectator exits after applying the command.
    /// Virtual matches deliver synchronously.
    pub fn require_return_confirmation(&mut self) {
        self.data_mut().play.confirm_returns = true;
    }

    /// Apply successful role changes before the next guest callbacks.
    pub fn confirm_returns(&mut self, delivered: &BTreeMap<Uuid, crate::PlayerAction>) {
        self.data_mut().confirm_returns(delivered);
    }

    /// Roll back an unconfirmed entry for a member still active in the arena.
    pub fn rollback_watch(&mut self, player: Uuid) {
        self.data_mut().rollback_watch(player);
    }

    /// Correct the slot projection after a release change or refused delivery.
    /// Signals since the last boundary can already have made newer changes.
    pub fn set_props(&mut self, mut slots: BTreeMap<u8, Option<Uuid>>) {
        use crate::{Presentation, play::PropChange};
        for effect in &self.data().effects {
            match effect {
                Effect::Present(Presentation::Prop {
                    slot,
                    viewer,
                    change: PropChange::Show(_),
                }) => {
                    slots.insert(*slot, *viewer);
                }
                Effect::Present(Presentation::Prop {
                    slot,
                    change: PropChange::Remove,
                    ..
                }) => {
                    slots.remove(slot);
                }
                Effect::Clear(None) | Effect::RoundEnded => slots.clear(),
                Effect::Clear(Some(id)) => slots.retain(|_, viewer| *viewer != Some(*id)),
                _ => {}
            }
        }
        self.data_mut().play.props = slots;
    }

    /// Record the player's look direction and health at the tick boundary.
    pub fn set_condition(&mut self, player: Uuid, look: [f64; 3], current: f32, maximum: f32) {
        if self.data().handle(player).is_some() {
            let play = &mut self.data_mut().play;
            play.look.insert(player, look);
            play.health.insert(player, [current, maximum]);
            if current <= 0.0 {
                // A watch request queued just before real death was refused
                // at the engine boundary. Do not mute the returning player.
                play.watching.remove(&player);
                play.returns.remove(&player);
                play.eliminated_watchers.remove(&player);
                play.down_deadlines.remove(&player);
            }
        }
    }

    /// Sample the engine's intercepted state before delivering inputs. Neither
    /// a death notification nor a single health point proves a body is held.
    pub fn set_downed(&mut self, player: Uuid, down: bool) {
        if !down {
            self.data_mut().play.down_deadlines.remove(&player);
            return;
        }
        let grants = &self.build.manifest.capabilities;
        if self.round_active()
            && self.accepts_input()
            && grants.contains(&Capability::Combat)
            && grants.contains(&Capability::Watching)
            && self.data().handle(player).is_some()
            && self
                .data()
                .play
                .health
                .get(&player)
                .is_none_or(|hp| hp[0] > 0.)
        {
            let deadline = self.data().tick.saturating_add(100);
            self.data_mut()
                .play
                .down_deadlines
                .entry(player)
                .or_insert(deadline);
        }
    }

    /// Whether this build has both the grant and the optional callback.
    pub fn accepts_input(&self) -> bool {
        self.instance.is_some() && self.store.data().input.is_some()
    }

    /// A fresh engine batch can contain sixteen events, including lethal pairs.
    /// Keep the engine FIFO intact until all sixteen places are available.
    pub fn ready_for_input_batch(&self) -> bool {
        let play = &self.data().play;
        play.deferred.is_empty() && play.inputs == 0
    }

    fn input_room(&self) -> bool {
        self.room_for(INPUT_RESERVE)
    }

    fn room_for(&self, callbacks: u64) -> bool {
        available(self.store.data()) >= self.budget.fuel_per_callback.saturating_mul(callbacks)
    }

    /// Accept one standalone observation. Engine batches use [Self::inputs]
    /// to reserve both callbacks of a confirmed lethal hit together.
    pub fn input(&mut self, input: MatchInput) -> bool {
        let accepted = self.accept_input(input, None);
        if accepted {
            self.settle();
        }
        accepted
    }

    /// Return the accepted observations, in order, for a scenario timeline.
    pub fn inputs(&mut self, inputs: impl IntoIterator<Item = MatchInput>) -> Vec<MatchInput> {
        let accepted = self.admit_inputs(inputs);
        // A result from an earlier hit cannot cut off the rest of the batch.
        self.settle();
        accepted
    }

    fn admit_inputs(&mut self, inputs: impl IntoIterator<Item = MatchInput>) -> Vec<MatchInput> {
        let mut inputs = inputs.into_iter().peekable();
        let mut accepted = Vec::new();
        while let Some(first) = inputs.next() {
            if !self.round_active() || accepted.len() >= 16 {
                break;
            }
            let second = if Self::pair(&first, inputs.peek()) {
                inputs.next()
            } else {
                None
            };
            if self.accept_input(first.clone(), second.clone()) {
                accepted.push(first);
                accepted.extend(second);
            }
        }
        accepted
    }

    /// Spend one engine boundary on combat while more observations wait.
    /// Renew the budget without advancing the guest clock or due timers.
    pub fn continue_combat(&mut self, inputs: impl IntoIterator<Item = MatchInput>, gone: &[Uuid]) {
        self.discard_clicks(gone);
        self.admit_inputs(inputs);
        self.drain_inputs();
        self.data_mut().play.reset_work();
        self.finish_step();
    }

    fn pair(first: &MatchInput, next: Option<&MatchInput>) -> bool {
        matches!(
            (first, next),
            (MatchInput::Hit { player, .. }, Some(MatchInput::Down { player: other, .. }))
                if player == other
        )
    }

    fn accept_input(&mut self, first: MatchInput, second: Option<MatchInput>) -> bool {
        let play = &self.data().play;
        let size = 1 + usize::from(second.is_some());
        if !self.accepts_input()
            || !self.round_active()
            || play.inputs + play.deferred.len() + size > 16
        {
            return false;
        }
        // Eligibility is decided at admission. A deferred victim may have
        // become a watcher by the time the engine can replay this batch.
        if let MatchInput::Hit { player, .. } | MatchInput::Down { player, .. } = &first
            && play.watching.contains(player)
        {
            return false;
        }
        if !self.input_room() || !play.deferred.is_empty() {
            if self.resolve_input(first.clone()).is_none()
                || second
                    .as_ref()
                    .is_some_and(|event| self.resolve_input(event.clone()).is_none())
            {
                return false;
            }
            let deferred = &mut self.data_mut().play.deferred;
            deferred.push_back(first);
            deferred.extend(second);
            return true;
        }
        self.deliver_inputs(first, second)
    }

    fn deliver_inputs(&mut self, first: MatchInput, second: Option<MatchInput>) -> bool {
        let Some(callback) = self.store.data().input else {
            return false;
        };
        let Some(first) = self.resolve_input(first) else {
            return false;
        };
        // Resolve both against the same roster before Hit can change the
        // player's state. A requested finish is settled after Down.
        let second = match second {
            None => None,
            Some(input) => {
                let Some(event) = self.resolve_input(input) else {
                    return false;
                };
                Some(event)
            }
        };
        for event in std::iter::once(first).chain(second) {
            self.data_mut().play.inputs += 1;
            if !self.deliver(INPUT_CALLBACK, |_, store| callback.call(store, (event,))) {
                return false;
            }
        }
        // An abort cancels the rest of the batch, never half of this pair.
        if self.data().finish == Some(RoundOutcome::Aborted) {
            self.settle();
        }
        true
    }

    fn resolve_input(&self, input: MatchInput) -> Option<InputEvent> {
        let handle = |p| {
            self.data()
                .handle(p)
                .filter(|_| !self.data().play.watching.contains(&p))
        };
        Some(match input {
            MatchInput::ItemUsed { player, item, slot }
                if matches!(slot, 0..=8 | 40)
                    && (crate::state::identifier(&item, true)
                        || item.parse::<atoll_types::ContentId>().is_ok()) =>
            {
                InputEvent::ItemUsed(ItemUse {
                    player: handle(player)?,
                    item,
                    slot,
                })
            }
            MatchInput::BlockUsed {
                player,
                pos: [x, y, z],
            } if x.unsigned_abs() <= 29_999_984
                && z.unsigned_abs() <= 29_999_984
                && (-64..320).contains(&y) =>
            {
                InputEvent::BlockUsed(BlockUse {
                    player: handle(player)?,
                    pos: BlockPos { x, y, z },
                })
            }
            MatchInput::Hit {
                player,
                attacker,
                damage,
            } if damage.is_finite() && damage > 0.0 => InputEvent::Hit(HitInfo {
                player: self.data().handle(player)?,
                // A previous event can turn the shooter into a watcher.
                // Keep the victim's hit and down, without giving kill credit.
                attacker: attacker.and_then(handle),
                damage,
            }),
            MatchInput::Down { player, attacker } => InputEvent::Down(DownInfo {
                player: self.data().handle(player)?,
                // A disconnected attacker cannot strand a downed player.
                attacker: attacker.and_then(handle),
            }),
            _ => return None,
        })
    }

    /// The kit a player of the match has equipped.
    pub fn loadout(&self, player: Uuid) -> Option<&Loadout> {
        self.data().loadouts.get(&player)
    }

    /// Statistic totals of the match by player and statistic.
    pub fn stats(&self) -> &BTreeMap<(Uuid, String), i64> {
        &self.data().stats
    }

    /// Sealed rounds the progress sink has not accepted yet, oldest first.
    /// Without a sink every sealed round stays here until taken.
    pub fn unsettled(&self) -> impl Iterator<Item = &RoundRecord> {
        self.outbox.iter()
    }

    /// Take the sealed rounds the progress sink has not accepted.
    pub fn take_unsettled(&mut self) -> Vec<RoundRecord> {
        self.outbox.drain(..).collect()
    }

    /// Offer the outbox to the progress sink again, in order. Returns how
    /// many records are still unsettled.
    pub fn retry_settlement(&mut self) -> usize {
        let Some(sink) = &self.progress else {
            return self.outbox.len();
        };
        while let Some(record) = self.outbox.front() {
            if sink.commit(record).is_err() {
                tracing::warn!(
                    match_id = self.id,
                    round = record.round,
                    "round record not stored yet"
                );
                break;
            }
            self.outbox.pop_front();
        }
        self.outbox.len()
    }

    /// A pending batch can be delivered only while its guest and round survive.
    pub fn delivery(&self) -> std::sync::Weak<()> {
        Arc::downgrade(&self.writes)
    }

    fn current(&self) -> bool {
        !self.awaiting_world
            && self
                .data()
                .play
                .view
                .as_ref()
                .is_none_or(|view| view.current())
    }

    /// Keep a provisional start or a sampled tick private until publication.
    pub fn begin_sample(&mut self) {
        debug_assert!(self.staged.is_none());
        self.staged = Some(Publication {
            round: self.round,
            ..Default::default()
        });
    }

    /// Publish at the engine's generation check. Rejected starts still use
    /// their round number, but never award a winner.
    pub fn finish_sample(&mut self, accepted: bool) -> bool {
        if !accepted && self.staged.is_some() && self.round_active() {
            self.end_round(RoundOutcome::Aborted);
        }
        let Some(Publication {
            records,
            ticked,
            round,
            before_start,
        }) = self.staged.take()
        else {
            return false;
        };
        self.data_mut().departing.clear();
        // A full result outbox can refuse a start before the guest ran.
        // On the same map the original setup is still owed to the caller.
        let current = self.current();
        if !accepted
            && !ticked
            && round == self.round
            && current
            && self.status == MatchStatus::Running
            && records.is_empty()
        {
            return false;
        }
        let valid = accepted && current;
        for record in records {
            self.publish(record, valid);
        }
        if !valid {
            if current
                && self.status == MatchStatus::Running
                && let Some(timers) = before_start
            {
                // Restore cancellations as well as additions. Never reuse
                // handles that the guest saw during a rejected callback.
                self.data_mut().timers = timers;
            }
            self.writes = Arc::new(());
            // A start trap can leave claims from an earlier join on this
            // map. A replaced world already reclaimed its own claims.
            self.data_mut()
                .effects
                .retain(|effect| current && is_cleanup(effect));
            self.completed_effects = None;
            self.reload_due = false;
        } else if std::mem::take(&mut self.reload_due) && self.status == MatchStatus::Running {
            self.safe_point();
        }
        if ticked {
            self.replenish_fuel(valid);
        }
        valid
    }

    fn publish(&mut self, mut record: RoundRecord, valid: bool) {
        if !valid {
            record.outcome = RoundOutcome::Aborted;
            record.result = None;
            record.result_at = None;
        } else if self.progress.is_some() {
            // Only live hosts share recent progress. Replays without a
            // sink must be reproducible, and a sink retry is not a round.
            self.builds.recent.remember(&record);
        }
        self.outbox.push_back(record);
        self.retry_settlement();
    }

    /// Release the retired roster before a replacement build can replay it.
    /// The next view supplies the new map before match-created runs.
    pub fn retire_world(&mut self) {
        self.awaiting_world = true;
        self.writes = Arc::new(());
        self.end_round(RoundOutcome::Aborted);
        self.players_left(&self.players());
        let data = self.data_mut();
        data.play.view = None;
        data.timers.clear();
        data.release(None);
        data.effects.clear();
        self.completed_effects = None;
    }

    /// Seal the round that just ended: its result and statistic changes.
    fn seal_round(&mut self, outcome: RoundOutcome) {
        let data = self.data_mut();
        data.recent.clear();
        data.closing_round = false;
        let finished = outcome == RoundOutcome::Finished;
        let result = data.result.take().filter(|_| finished);
        data.team_result = false;
        let result_at = data.result_at.take().filter(|_| finished);
        let sessions: Vec<_> = std::mem::take(&mut data.round_stats)
            .into_values()
            .collect();
        let mut stats = std::collections::BTreeMap::new();
        for session in &sessions {
            let totals = stats
                .entry(session.player)
                .or_insert_with(std::collections::BTreeMap::new);
            for (name, delta) in &session.changes {
                let total = totals.entry(name.clone()).or_insert(0_i64);
                *total = total.saturating_add(*delta);
            }
        }
        let record = RoundRecord {
            sealed_at: Some(std::time::SystemTime::now()),
            result_at,
            sessions,
            match_id: self.id,
            game: self.build.manifest.game.clone(),
            version: self.build.manifest.version.clone(),
            digest: self.build.digest(),
            round: self.round,
            outcome,
            result,
            stats,
        };
        if let Some(staged) = self.staged.as_mut() {
            staged.records.push(record);
        } else {
            self.publish(record, self.current());
        }
    }

    /// Pending timers.
    pub fn pending_timers(&self) -> usize {
        self.data().timers.len()
    }

    /// Drain the live driver's work without tying a fresh welcome or kit
    /// to the lifetime of a previous round's closing effects.
    pub fn take_batches(&mut self) -> Vec<(std::sync::Weak<()>, Vec<Effect>)> {
        let mut batches = Vec::new();
        let closing = self.completed_effects.as_ref().map_or(0, |(n, _)| *n);
        self.data_mut().retry_returns(closing);
        if let Some((count, setup)) = &mut self.completed_effects {
            let lease = Arc::downgrade(setup);
            let fresh = self
                .store
                .data_mut()
                .data
                .effects
                .split_off(std::mem::take(count));
            if !self.data().effects.is_empty() {
                batches.push((self.delivery(), self.take_effects()));
            }
            self.data_mut().effects = fresh;
            if !self.data().effects.is_empty() {
                batches.push((lease, self.take_effects()));
            }
        } else if !self.data().effects.is_empty() {
            batches.push((self.delivery(), self.take_effects()));
        }
        batches
    }

    /// Take the effects queued since the last call, in call order.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        if let Some((count, _)) = &mut self.completed_effects {
            *count = 0;
        }
        let mut effects = std::mem::take(&mut self.store.data_mut().data.effects);
        // Keep the last complete replacement for each member at its original
        // position. Earlier commands must not trigger inventory synchronizations.
        let mut equipped = std::collections::BTreeSet::new();
        effects.reverse();
        effects.retain(|effect| match effect {
            Effect::Equip { player, .. } => equipped.insert(*player),
            _ => true,
        });
        effects.reverse();
        effects
    }

    fn data(&self) -> &MatchData {
        &self.store.data().data
    }

    fn data_mut(&mut self) -> &mut MatchData {
        &mut self.store.data_mut().data
    }

    /// Deliver one callback. A failure ends the match.
    fn deliver(
        &mut self,
        callback: &'static str,
        call: impl FnOnce(&Game, &mut Store<MatchState>) -> wasmtime::Result<()>,
    ) -> bool {
        let Some(instance) = &self.instance else {
            return false;
        };
        let queued = self.data().effects.len();
        match run(&mut self.store, instance, callback, call) {
            Ok(()) => true,
            Err(reason) => {
                self.data_mut().effects.truncate(queued);
                self.end(reason);
                false
            }
        }
    }

    /// Stop the guest and release its handles, timers and instance.
    fn end(&mut self, reason: EndReason) {
        if self.status != MatchStatus::Running {
            return;
        }
        tracing::warn!(match_id = self.id, %reason, "game match ended");
        self.writes = Arc::new(());
        self.completed_effects = None;
        self.instance = None;
        if self.data().round_active {
            self.data_mut().round_active = false;
            self.seal_round(RoundOutcome::Aborted);
        }
        let data = self.data_mut();
        // The simulator drains this queue too. Neither it nor a new driver
        // may see still-undrained guest writes after a signal stopped play.
        data.effects.retain(is_cleanup);
        data.release(None);
        data.roster.clear();
        data.scores.clear();
        data.timers.clear();
        data.loadouts.clear();
        data.positions.clear();
        data.round_active = false;
        data.finish = None;
        self.status = MatchStatus::Ended(reason);
    }

    /// End the round the guest finished during the last callback.
    fn settle(&mut self) {
        if (self.data().play.deferred.is_empty()
            || self.data().finish == Some(RoundOutcome::Aborted))
            && let Some(outcome) = self.data_mut().finish.take()
        {
            self.end_round(outcome);
        }
    }

    /// Add a player to the roster and deliver `player-joined`. Returns the
    /// match-scoped handle, or none if the player is already in the match or
    /// the match ended.
    pub fn player_joined(&mut self, uuid: Uuid, name: &str) -> Option<u32> {
        self.join(uuid, name, |_, _| {})
    }

    /// Join with the engine's first sample. Even the join callback can read
    /// the new player's actual position, direction and current/maximum health.
    pub fn player_joined_at(
        &mut self,
        uuid: Uuid,
        name: &str,
        position: [f64; 3],
        look: [f64; 3],
        health: [f32; 2],
    ) -> Option<u32> {
        self.join(uuid, name, |data, handle| {
            data.positions.insert(handle, position);
            data.play.look.insert(uuid, look);
            data.play.health.insert(uuid, health);
        })
    }

    fn join(
        &mut self,
        uuid: Uuid,
        name: &str,
        before_callback: impl FnOnce(&mut MatchData, u32),
    ) -> Option<u32> {
        if self.status != MatchStatus::Running || self.data().handle(uuid).is_some() {
            return None;
        }
        let data = &mut self.store.data_mut().data;
        data.next_handle = data.next_handle.checked_add(1)?;
        // Keep the boundary between stale effects and new setup in sync
        // when discarding private writes for a previous connection.
        let mut old = self.completed_effects.as_ref().map_or(0, |(n, _)| *n);
        data.effects.retain(|effect| {
            let keep = effect.targets_current(|target| target != uuid);
            if old > 0 {
                old -= 1;
                if !keep && let Some((n, _)) = &mut self.completed_effects {
                    *n -= 1;
                }
            }
            keep
        });
        let handle = data.next_handle;
        data.roster.insert(
            handle,
            Member {
                uuid,
                name: name.to_owned(),
                joined: std::time::SystemTime::now(),
            },
        );
        before_callback(data, handle);
        let player = Player {
            id: handle,
            name: name.to_owned(),
        };
        self.deliver("player-joined", |game, store| {
            game.atoll_game_callbacks()
                .call_player_joined(store, &player)
        });
        self.settle();
        Some(handle)
    }

    fn discard_clicks(&mut self, gone: &[Uuid]) {
        self.data_mut().play.deferred.retain(|input| {
            !matches!(input,
                MatchInput::ItemUsed { player, .. } | MatchInput::BlockUsed { player, .. }
                if gone.contains(player))
        });
    }

    /// Remove a player and deliver `player-left`. Retry after the next
    /// engine boundary if pending damage still needs callback fuel.
    pub fn player_left(&mut self, uuid: Uuid) -> bool {
        self.players_left(&[uuid])
    }

    /// Retire the entire sampled set before any departure can decide a
    /// winner. Return false with all handles intact if replay needs more fuel.
    pub fn players_left(&mut self, gone: &[Uuid]) -> bool {
        if gone.is_empty() {
            return true;
        }
        self.discard_clicks(gone);
        if !self.drain_inputs() {
            return false;
        }
        let data = self.data_mut();
        let mut handles = Vec::new();
        for &uuid in gone {
            let Some(handle) = data.handle(uuid) else {
                continue;
            };
            if let Some(member) = data.roster.remove(&handle) {
                data.departing.push(member.name);
            }
            if data.team_result {
                // A departed player's score cannot cancel a team's victory.
                if let Some(result) = &mut data.result {
                    result.placements.retain(|p| p.player != uuid);
                }
            } else if data.result.as_ref().is_some_and(|result| {
                result.winner_player == Some(uuid)
                    || result
                        .placements
                        .iter()
                        .any(|p| p.player == uuid && p.rank == 1)
            }) {
                data.result = None;
                data.result_at = None;
            }
            data.release(Some(uuid));
            data.loadouts.remove(&uuid);
            data.scores.retain(|(_, player), _| *player != uuid);
            data.positions.remove(&handle);
            handles.push(handle);
        }
        for handle in handles {
            self.deliver("player-left", |game, store| {
                game.atoll_game_callbacks().call_player_left(store, handle)
            });
        }
        self.settle();
        // A tick, join or timer can still try to name a departed winner
        // before publication. Standalone callers finish their batch here.
        if self.staged.is_none() {
            self.data_mut().departing.clear();
        }
        true
    }

    /// Start the next round. Returns false if the guest stopped, an assigned
    /// build is waiting for fuel or results must be saved first.
    pub fn start_round(&mut self) -> bool {
        if self.status != MatchStatus::Running {
            return false;
        }
        if self.data().round_active {
            return true;
        }
        if self.pending.is_some() {
            return false;
        }
        if self.outbox.len() >= MAX_PENDING_ROUNDS && self.retry_settlement() >= MAX_PENDING_ROUNDS
        {
            tracing::warn!(
                match_id = self.id,
                waiting = self.outbox.len(),
                "save waiting results before starting another round"
            );
            return false;
        }
        if let Some((mut remaining, setup)) = self.completed_effects.take() {
            self.writes = setup;
            // Only already-ended callbacks are stale. A replacement's
            // match-created and fresh joins still belong to the next start.
            self.data_mut().effects.retain(|effect| {
                if remaining == 0 {
                    return true;
                }
                remaining -= 1;
                is_cleanup(effect)
            });
        }
        if let Some(staged) = &mut self.staged {
            staged.before_start = Some(self.store.data().data.timers.clone());
        }
        self.round = self.round.saturating_add(1);
        self.data_mut().recent = self.builds.recent.snapshot(&self.build.manifest.game);
        self.data_mut().round_active = true;
        let round = self.round;
        self.deliver("round-started", |game, store| {
            game.atoll_game_callbacks().call_round_started(store, round)
        });
        self.settle();
        self.status == MatchStatus::Running
    }

    /// Advance one match tick: deliver `tick`, then due timers in order.
    pub fn tick(&mut self) {
        self.run_tick();
        self.finish_step();
    }

    fn finish_step(&mut self) {
        if let Some(staged) = &mut self.staged {
            // A replacement may still run match-created during publication.
            staged.ticked = true;
        } else {
            self.replenish_fuel(true);
        }
    }

    fn replenish_fuel(&mut self, published: bool) {
        self.data_mut().play.fuel_spent = 0;
        if published
            && self.pending.is_some()
            && self.status == MatchStatus::Running
            && !self.round_active()
            && self.current()
        {
            // Charge the retry to the new step, just like a fresh assignment.
            self.safe_point();
        }
    }

    /// Replay accepted observations against their original roster. A live
    /// driver must keep those handles until the whole batch has run.
    fn drain_inputs(&mut self) -> bool {
        while self.round_active() && self.accepts_input() && self.input_room() {
            let queue = &mut self.data_mut().play.deferred;
            let Some(first) = queue.pop_front() else {
                break;
            };
            let second = if Self::pair(&first, queue.front()) {
                queue.pop_front()
            } else {
                None
            };
            self.deliver_inputs(first, second);
        }
        self.data().play.deferred.is_empty()
    }

    fn run_tick(&mut self) {
        if self.status != MatchStatus::Running {
            return;
        }
        if !self.drain_inputs() {
            // An engine boundary renews the budget, but a guest deadline
            // must not advance past a hit we have already accepted.
            self.data_mut().play.reset_work();
            return;
        }
        self.settle();
        if self.status != MatchStatus::Running {
            return;
        }
        let tick = {
            let data = self.data_mut();
            data.tick = data.tick.saturating_add(1);
            data.tick
        };
        self.clock.store(tick, Ordering::Relaxed);
        if !self.deliver("tick", |game, store| {
            game.atoll_game_callbacks().call_tick(store, tick)
        }) {
            return;
        }
        self.settle();
        while let Some(entry) = self.data().timers.first_key_value().map(|(key, _)| *key) {
            // Reserve the full timer callback and a possible round end.
            if entry.0 > tick || !self.room_for(2) {
                break;
            }
            let Some((id, tag)) = self.data_mut().timers.remove(&entry) else {
                break;
            };
            let event = GameEvent::Timer(TimerFired { id, tag });
            if !self.deliver("on-event", |game, store| {
                game.atoll_game_callbacks().call_on_event(store, &event)
            }) {
                return;
            }
            self.settle();
        }
        // Give the guest its tick and all timers due on the deadline first.
        self.store.data_mut().watch_unanswered();
    }

    /// Deliver a named signal event. A busy match records a refused signal.
    pub fn signal(&mut self, name: &str, payload: &str) {
        self.try_signal(name, payload);
    }

    /// Return false if the guest stopped or a pending input needs the fuel.
    pub fn try_signal(&mut self, name: &str, payload: &str) -> bool {
        // A signal may spend its full allowance, so check before entering Wasm.
        if !self.data().play.deferred.is_empty() && !self.room_for(INPUT_RESERVE + 1) {
            self.dropped_effect("signal to leave fuel for pending inputs");
            return false;
        }
        let event = GameEvent::Signal(Signal {
            name: name.to_owned(),
            payload: payload.to_owned(),
        });
        let delivered = self.deliver("on-event", |game, store| {
            game.atoll_game_callbacks().call_on_event(store, &event)
        });
        self.settle();
        delivered
    }

    /// End the current round, deliver `round-ended` and pass the safe point.
    pub fn end_round(&mut self, outcome: RoundOutcome) {
        if self.status != MatchStatus::Running || !self.data().round_active {
            return;
        }
        if outcome == RoundOutcome::Finished && !self.data().play.deferred.is_empty() {
            self.data_mut().finish = Some(outcome);
            return;
        }
        // Revoke work already handed to the driver, including moves or
        // equipment waiting for a respawn. Closing cues get their own lease.
        self.writes = Arc::new(());
        self.data_mut().begin_round_end();
        let round = self.round;
        let delivered = self.deliver("round-ended", |game, store| {
            game.atoll_game_callbacks()
                .call_round_ended(store, round, outcome.into())
        });
        self.seal_round(outcome);
        self.data_mut().release_round();
        self.completed_effects = Some((self.data().effects.len(), Arc::new(())));
        if delivered && (self.staged.is_some() || !self.current()) {
            self.reload_due = true;
        } else if delivered {
            self.safe_point();
        }
    }

    /// Between rounds: move to the active build if it allows replacing running
    /// matches. Players are replayed to the new instance with their handles.
    /// Timers of the old instance are dropped. On failure the match stays on
    /// its current build.
    fn safe_point(&mut self) {
        // Leave an explicit assignment queued until the candidate can use
        // at least one full callback without touching the old build's reserve.
        if let Some(next) = &self.pending
            && !next.same(&self.build)
            && !self.room_for(REPLAY_RESERVE + 1)
        {
            return;
        }
        let next = match self.pending.take() {
            Some(assigned) => assigned,
            None => match self.builds.active(&self.build.manifest.game) {
                Some(active) if active.manifest.reload == ReloadPolicy::BetweenRounds => active,
                _ => return,
            },
        };
        if let Err(error) = self.switch(&next) {
            tracing::warn!(match_id = self.id, %error, "game reload failed, keeping build");
            self.store
                .data_mut()
                .push_log(format!("reload to {} failed", next.manifest.version));
        }
    }

    pub(crate) fn restart(
        &mut self,
        builds: &Arc<Builds>,
        next: &Arc<GameBuild>,
    ) -> Result<(), BuildError> {
        if !Arc::ptr_eq(builds, &self.builds)
            || self.build.manifest.game != next.manifest.game
            || self.status != MatchStatus::Running
            || !self.round_active()
        {
            return Err(BuildError::Manifest("choose a running round of this game"));
        }
        // A restart seals the old round and can finish the new one on start.
        if self.outbox.len() + 1 >= MAX_PENDING_ROUNDS
            && self.retry_settlement() + 1 >= MAX_PENDING_ROUNDS
        {
            return Err(BuildError::Manifest(
                "save waiting results before restarting",
            ));
        }
        self.switch(next).map_err(BuildError::Trial)?;
        self.pending = None;
        Ok(())
    }

    fn switch(&mut self, next: &Arc<GameBuild>) -> Result<(), String> {
        if next.same(&self.build) {
            return Ok(());
        }
        let reserve = self.budget.fuel_per_callback.saturating_mul(REPLAY_RESERVE);
        if available(self.store.data()) <= reserve {
            return Err("not enough fuel left for a reload this tick".into());
        }
        let mut store = new_store(
            next,
            self.budget,
            self.seed,
            &self.clock,
            self.store.data().secrets.clone(),
        );
        // Guest callbacks may mutate scores and timers before trapping.
        // Keep those changes and all effects private until replay succeeds.
        let mut data = self.data().clone();
        data.play.fuel_spent += reserve;
        data.timers.clear();
        data.effects.retain(is_cleanup);
        data.release(None);
        let restart = data.round_active;
        data.round_active = false;
        if restart {
            data.discard_round();
        }
        let roster: Vec<_> = data
            .roster
            .iter()
            .map(|(handle, member)| Player {
                id: *handle,
                name: member.name.clone(),
            })
            .collect();
        store.data_mut().data = data;
        let restart = if restart {
            Some(self.round.checked_add(1).ok_or("round limit reached")?)
        } else {
            None
        };
        let replay = self.replay(&mut store, next, &roster, restart);
        store.data_mut().data.play.fuel_spent -= reserve;
        // Throw away failed candidates' effects, but never refund their
        // execution time to another attempt at the same boundary.
        self.data_mut().play.fuel_spent = store.data().data.play.fuel_spent;
        let (instance, finished) = replay?;
        if let Some(round) = restart {
            self.seal_round(RoundOutcome::Aborted);
            self.round = round;
        }
        tracing::info!(
            match_id = self.id,
            from = %self.build.manifest.version,
            to = %next.manifest.version,
            "game match reloaded"
        );
        self.writes = Arc::new(());
        self.completed_effects = None;
        self.store = store;
        self.instance = Some(instance);
        self.build = Arc::clone(next);
        self.reloads = self.reloads.saturating_add(1);
        if let Some(outcome) = finished {
            self.seal_round(outcome);
            self.data_mut().release_round();
            self.completed_effects = Some((self.data().effects.len(), Arc::new(())));
        }
        Ok(())
    }

    fn replay(
        &self,
        store: &mut Store<MatchState>,
        next: &GameBuild,
        roster: &[Player],
        restart: Option<u32>,
    ) -> Result<(Game, Option<RoundOutcome>), String> {
        // A refusal can repeat guest text, which may name a player. The host
        // logs this reason, so keep only what the host itself wrote.
        let instance = instantiate(store, next, &info(self.id, self.seed, next)).map_err(
            |error| match error {
                MatchError::Ended(reason) => reason.to_string(),
                _ => "refused in match-created".to_owned(),
            },
        )?;
        for player in roster {
            run(store, &instance, "player-joined", |game, store| {
                game.atoll_game_callbacks()
                    .call_player_joined(store, player)
            })
            .map_err(|reason| reason.to_string())?;
        }
        let mut finished = None;
        if let Some(round) = restart {
            store.data_mut().data.recent = self.builds.recent.snapshot(&next.manifest.game);
            store.data_mut().data.round_active = true;
            run(store, &instance, "round-started", |game, store| {
                game.atoll_game_callbacks().call_round_started(store, round)
            })
            .map_err(|reason| reason.to_string())?;
            // A guest may finish on start. Run that callback while the old
            // guest, its outbox and the published build are still untouched.
            finished = store.data_mut().data.finish.take();
            if let Some(outcome) = finished {
                store.data_mut().data.begin_round_end();
                run(store, &instance, "round-ended", |game, store| {
                    game.atoll_game_callbacks()
                        .call_round_ended(store, round, outcome.into())
                })
                .map_err(|reason| reason.to_string())?;
            }
        }
        Ok((instance, finished))
    }

    /// Assign a build to this match, for example from the control plane. It
    /// replaces the running build at once between rounds, otherwise at the
    /// end of the current round, whatever its reload policy.
    pub fn assign(&mut self, build: Arc<GameBuild>) {
        if self.status != MatchStatus::Running {
            return;
        }
        self.pending = Some(build);
        if !self.data().round_active && self.current() {
            self.safe_point();
        }
    }

    /// Close the match: an active round is aborted and the instance released.
    pub fn close(&mut self) {
        if self.data().round_active {
            let round = self.round;
            self.data_mut().begin_round_end();
            self.deliver("round-ended", |game, store| {
                game.atoll_game_callbacks().call_round_ended(
                    store,
                    round,
                    RoundOutcome::Aborted.into(),
                )
            });
            self.seal_round(RoundOutcome::Aborted);
        }
        self.end(EndReason::Closed);
    }
}

#[cfg(all(test, feature = "testing"))]
#[test]
fn shared_fuel_defers_the_tail_without_a_trap_or_a_reconnect_leak()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{GameHost, GameManifest, HostPolicy, testing};
    let binary = std::env::current_exe()?;
    let target = binary
        .ancestors()
        .find(|dir| dir.join(".rustc_info.json").exists())
        .ok_or("target directory")?
        .join("tmp");
    let host = GameHost::new(HostPolicy::default())?;
    let mut guest = GameManifest::new("defer", "1");
    guest.capabilities.extend(Capability::ALL);
    host.activate(guest, &std::fs::read(testing::fixtures(&target)?.play)?)?;
    let mut game = host.create_match(1, 0, "defer")?;
    let player = Uuid::from_u128(1);
    let gone = Uuid::from_u128(2);
    game.player_joined(player, "One");
    game.player_joined(gone, "Two");
    game.start_round();
    game.take_effects();
    // Fix the boundary independently of compiler optimisations in the guest.
    let budget = game.budget.fuel_per_callback;
    game.data_mut().play.fuel_spent = budget + 1;
    let click = |player| MatchInput::BlockUsed {
        player,
        pos: [0; 3],
    };
    assert!(game.input(click(player)));
    assert!(game.take_effects().is_empty());
    game.data_mut().play.fuel_spent = budget * 2;
    assert!(game.input(click(gone)));
    assert!(game.input(MatchInput::Down {
        player,
        attacker: Some(gone)
    }));
    assert!(!game.ready_for_input_batch());
    assert!(!game.player_left(gone));
    assert!(game.players().contains(&gone));
    game.tick();
    assert!(!game.ready_for_input_batch());
    assert!(game.player_left(gone));
    assert!(game.player_joined(gone, "Again").is_some());
    game.tick();
    let messages: Vec<_> = game
        .take_effects()
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Message { player, text } => Some((player, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages,
        [
            (player, "block used".to_owned()),
            (player, "down".to_owned())
        ]
    );
    assert_eq!(game.status(), &MatchStatus::Running);
    game.tick();
    assert!(game.ready_for_input_batch());
    assert!(game.take_effects().is_empty());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Capability, GameHost, GameManifest, HostPolicy,
        bindings::atoll::game::{host, results},
        testing,
    };

    fn guests() -> Result<testing::Fixtures, Box<dyn std::error::Error>> {
        let binary = std::env::current_exe()?;
        let target = binary
            .ancestors()
            .find(|dir| dir.join(".rustc_info.json").exists())
            .ok_or("target directory")?
            .join("tmp");
        Ok(testing::fixtures(&target)?)
    }

    #[test]
    fn recent_stats_follow_players_across_matches_and_freeze_at_the_draw()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::{stats, types::HostError};

        struct Sink;
        impl ProgressSink for Sink {
            fn commit(&self, _: &RoundRecord) -> Result<(), String> {
                Ok(())
            }
        }
        let host = GameHost::new(HostPolicy::default())?.with_progress(Arc::new(Sink));
        let bytes = std::fs::read(guests()?.first)?;
        for game in ["hunt", "other"] {
            host.activate(
                GameManifest::new(game, "1").with_capability(Capability::Stats),
                &bytes,
            )?;
        }
        let player = Uuid::from_u128(1);
        let age = |g: &mut GameMatch, handle| {
            stats::Host::rounds_since_stat(g.store.data_mut(), handle, "hunts".into())
        };
        let mut first = host.create_match(1, 1, "hunt")?;
        let id = first.player_joined(player, "P1").ok_or("join")?;
        assert!(first.start_round());
        assert!(stats::Host::add_stat(first.store.data_mut(), id, "hunts".into(), 1).is_ok());
        let mut running = host.create_match(2, 1, "hunt")?;
        let newcomer = running
            .player_joined(Uuid::from_u128(2), "P2")
            .ok_or("join")?;
        assert!(running.start_round());
        first.end_round(RoundOutcome::Finished);
        let new_id = running.player_joined(player, "P1").ok_or("join")?;
        assert!(matches!(age(&mut running, new_id), Ok(None)));
        assert!(
            stats::Host::add_stat(running.store.data_mut(), newcomer, "hunts".into(), 1).is_ok()
        );
        running.end_round(RoundOutcome::Aborted);
        assert!(running.start_round());
        assert!(matches!(age(&mut running, new_id), Ok(Some(0))));
        assert!(matches!(age(&mut running, newcomer), Ok(None)));
        assert!(matches!(
            age(&mut running, 999),
            Err(HostError::InvalidHandle)
        ));
        assert!(
            stats::Host::add_stat(running.store.data_mut(), newcomer, "hunts".into(), 1).is_ok()
        );
        running.end_round(RoundOutcome::Finished);
        assert!(running.start_round());
        assert!(matches!(age(&mut running, new_id), Ok(Some(1))));
        assert!(matches!(age(&mut running, newcomer), Ok(Some(0))));
        let mut other = host.create_match(3, 1, "other")?;
        let id = other.player_joined(player, "P1").ok_or("join")?;
        assert!(other.start_round());
        assert!(matches!(age(&mut other, id), Ok(None)));
        Ok(())
    }

    #[test]
    fn idle_statistics_never_reach_the_next_round() -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::{stats, types::HostError};

        let host = GameHost::new(HostPolicy::default())?;
        let guest = GameManifest::new("idle", "1")
            .with_setting("mode", "closing-stats")
            .with_capability(Capability::Stats);
        host.activate(guest, &std::fs::read(guests()?.first)?)?;
        let mut game = host.create_match(1, 1, "idle")?;
        let player = Uuid::from_u128(1);
        let id = game.player_joined(player, "P1").ok_or("join")?;
        let add =
            |g: &mut GameMatch| stats::Host::add_stat(g.store.data_mut(), id, "runs".into(), 1);
        for round in 1..=2 {
            assert!(matches!(add(&mut game), Err(HostError::InvalidArgument)));
            assert!(game.start_round());
            assert_eq!(add(&mut game).ok(), Some(round));
            if round == 1 {
                game.end_round(RoundOutcome::Finished);
            } else {
                game.close();
            }
            let record = game.take_unsettled().pop().ok_or("no round")?;
            assert_eq!(record.stats[&player]["runs"], 1);
            assert_eq!(record.stats[&player]["closing"], 1);
        }
        Ok(())
    }

    #[test]
    fn replay_renews_a_busy_combat_batch_without_spending_the_last_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("burst", "1").with_setting("round_ticks", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        let mut game = host.create_match(1, 1, "burst")?;
        let player = Uuid::from_u128(1);
        let pursuer = Uuid::from_u128(2);
        game.player_joined(player, "Runner");
        game.player_joined(pursuer, "Chaser");
        assert!(game.start_round());
        game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
        game.continue_combat(
            [MatchInput::Hit {
                player,
                attacker: None,
                damage: 1.,
            }],
            &[],
        );
        assert!(!game.ready_for_input_batch());
        game.continue_combat([], &[]);
        assert!(game.ready_for_input_batch());
        assert_eq!(game.tick_count(), 0);
        assert!(game.round_active());
        assert!(game.input(MatchInput::Hit {
            player,
            attacker: Some(pursuer),
            damage: 3.
        }));
        game.tick();
        let results = game.take_unsettled();
        assert_eq!(results.len(), 1);
        let outcome = results[0].result.as_ref().ok_or("missing verdict")?;
        assert_eq!(outcome.winner.as_deref(), Some("pursuer"));
        Ok(())
    }

    #[test]
    fn a_deferred_lethal_pair_settles_only_after_down() -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("pairs", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        let mut game = host.create_match(1, 1, "pairs")?;
        let player = Uuid::from_u128(1);
        game.player_joined(player, "One");
        assert!(game.start_round());
        game.take_effects();
        let pair = [
            MatchInput::Hit {
                player,
                attacker: None,
                damage: 20.,
            },
            MatchInput::Down {
                player,
                attacker: None,
            },
        ];
        game.data_mut().play.inputs = 15;
        assert!(game.inputs(pair.clone()).is_empty());
        game.data_mut().play.inputs = 0;
        game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
        assert_eq!(game.inputs(pair.clone()), pair);
        assert!(game.take_effects().is_empty());
        // Request settlement before the first boundary, while both callbacks wait.
        game.end_round(RoundOutcome::Finished);
        game.settle();
        game.tick();
        assert!(game.round_active());
        assert_eq!(game.data().play.deferred.len(), 2);
        game.tick();
        let messages: Vec<_> = game
            .take_effects()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Message { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["hit", "down"]);
        assert!(!game.round_active());
        Ok(())
    }

    #[test]
    fn an_abort_waits_only_for_its_own_pair() -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("cancel", "1").with_setting("mode", "abort-pair");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.first)?)?;
        let player = Uuid::from_u128(1);
        let batch = [
            MatchInput::Hit {
                player,
                attacker: None,
                damage: 20.,
            },
            MatchInput::Down {
                player,
                attacker: None,
            },
            MatchInput::BlockUsed {
                player,
                pos: [0; 3],
            },
        ];
        for deferred in [false, true] {
            let mut game = host.create_match(1, 1, "cancel")?;
            game.player_joined(player, "One");
            assert!(game.start_round());
            game.take_log();
            if deferred {
                game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
                assert_eq!(game.inputs(batch.clone()), batch);
                game.end_round(RoundOutcome::Finished);
                game.tick();
                assert!(game.round_active());
                game.tick();
            } else {
                assert_eq!(game.inputs(batch.clone()), batch[..2]);
            }
            assert!(!game.round_active());
            assert!(game.data().play.deferred.is_empty());
            let log = game.take_log();
            assert_eq!(log[..3], ["hit", "down", "round 1 ended aborted"]);
            assert!(!log.iter().any(|line| line == "later input"));
            let rounds = game.take_unsettled();
            assert_eq!(rounds.len(), 1);
            assert_eq!(rounds[0].outcome, RoundOutcome::Aborted);
        }

        // Outside a pair there is nothing to wait for, even with a backlog.
        let mut game = host.create_match(1, 1, "cancel")?;
        game.player_joined(player, "One");
        assert!(game.start_round());
        game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
        assert_eq!(game.inputs(batch.clone()), batch);
        game.tick();
        assert!(game.try_signal("abort", ""));
        assert!(!game.round_active());
        assert!(game.data().play.deferred.is_empty());
        assert_eq!(game.take_unsettled()[0].outcome, RoundOutcome::Aborted);
        Ok(())
    }

    #[test]
    fn a_watching_attacker_cannot_suppress_a_lethal_pair() -> Result<(), Box<dyn std::error::Error>>
    {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("crossfire", "1").with_setting("round_ticks", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        let mut game = host.create_match(1, 1, "crossfire")?;
        let runner = Uuid::from_u128(1);
        let pursuer = Uuid::from_u128(2);
        game.player_joined(runner, "Runner");
        game.player_joined(pursuer, "Chaser");
        assert!(game.start_round());
        game.take_effects();
        let hits = game.inputs([
            MatchInput::Down {
                player: pursuer,
                attacker: None,
            },
            MatchInput::Hit {
                player: runner,
                attacker: Some(pursuer),
                damage: 20.,
            },
            MatchInput::Down {
                player: runner,
                attacker: Some(pursuer),
            },
        ]);
        assert_eq!(hits.len(), 3);
        game.tick();
        let messages: Vec<_> = game
            .take_effects()
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Message { player, text } if player == runner => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["hit", "down"]);
        let result = game
            .unsettled()
            .next()
            .and_then(|r| r.result.as_ref())
            .ok_or("missing draw")?;
        assert!(result.winner.is_none());
        Ok(())
    }

    #[test]
    fn a_pending_hit_scores_before_departure_without_reaching_the_returning_player()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("seats", "1").with_setting("round_ticks", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        for reconnect in [false, true] {
            let mut game = host.create_match(1, 1, "seats")?;
            let player = Uuid::from_u128(1);
            let attacker = Some(Uuid::from_u128(2));
            game.player_joined(player, "Runner");
            game.player_joined(Uuid::from_u128(2), "Chaser");
            assert!(game.start_round());
            game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
            let pair = [
                MatchInput::Hit {
                    player,
                    attacker,
                    damage: 20.,
                },
                MatchInput::Down { player, attacker },
            ];
            assert_eq!(game.inputs(pair.clone()), pair);
            game.tick();
            game.signal("watch", "Runner");
            assert!(game.data().play.watching.contains(&player));
            assert!(game.inputs(pair).is_empty());
            if reconnect {
                assert!(game.player_left(player));
                assert!(game.player_joined(player, "Runner").is_some());
            }
            game.take_effects();
            game.tick();
            let messages: Vec<_> = game
                .take_effects()
                .into_iter()
                .filter_map(|effect| match effect {
                    Effect::Message { player: id, text } if id == player => Some(text),
                    _ => None,
                })
                .collect();
            if reconnect {
                assert!(messages.is_empty());
            } else {
                assert_eq!(messages, ["hit", "down"]);
            }
            let result = game
                .take_unsettled()
                .pop()
                .and_then(|r| r.result)
                .ok_or("missing verdict")?;
            assert_eq!(result.winner.as_deref(), Some("pursuer"));
        }
        Ok(())
    }

    #[test]
    fn new_signals_leave_fuel_for_the_oldest_pair_and_clock()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::timers;

        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("reserve", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        let mut game = host.create_match(1, 1, "reserve")?;
        let player = Uuid::from_u128(1);
        game.player_joined(player, "Runner");
        assert!(game.start_round());
        timers::Host::schedule(game.store.data_mut(), 1, 7).unwrap();
        let budget = game.budget.fuel_per_callback;
        game.data_mut().play.fuel_spent = 2 * budget;
        let pair = [
            MatchInput::Hit {
                player,
                attacker: None,
                damage: 20.,
            },
            MatchInput::Down {
                player,
                attacker: None,
            },
        ];
        assert_eq!(game.inputs(pair.clone()), pair);
        game.tick();
        assert_eq!(game.tick_count(), 0);
        game.signal("hold", "Runner");
        assert!(game.data().play.fuel_spent > 0);
        // Model the first signal using its full allowance. Even one more
        // instruction would push the pending pair into another step.
        game.data_mut().play.fuel_spent = budget;
        game.signal("release", "Runner");
        assert_eq!(game.data().play.fuel_spent, budget);
        game.tick();
        assert_eq!(game.tick_count(), 1);
        assert!(game.data().play.deferred.is_empty());
        assert_eq!(game.pending_timers(), 0);
        assert!(game.data().play.watching.contains(&player));
        assert_eq!(game.status(), &MatchStatus::Running);
        Ok(())
    }

    #[test]
    fn a_deadline_waits_for_the_last_admitted_hit() -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        let mut guest = GameManifest::new("deadline", "1").with_setting("round_ticks", "1");
        guest.capabilities.extend(Capability::ALL);
        host.activate(guest, &std::fs::read(guests()?.play)?)?;
        let mut game = host.create_match(1, 1, "deadline")?;
        let player = Uuid::from_u128(1);
        let attacker = Some(Uuid::from_u128(2));
        game.player_joined(player, "Runner");
        game.player_joined(Uuid::from_u128(2), "Chaser");
        assert!(game.start_round());
        game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
        let admitted = game.inputs([
            MatchInput::Hit {
                player,
                attacker,
                damage: 20.,
            },
            MatchInput::Down { player, attacker },
        ]);
        assert_eq!(admitted.len(), 2);
        game.tick();
        assert_eq!(game.tick_count(), 0);
        assert!(game.round_active());
        assert!(game.unsettled().next().is_none());
        game.tick();
        assert!(!game.round_active());
        let sealed = game.unsettled().next().ok_or("missing round")?;
        assert_eq!(
            sealed.result.as_ref().and_then(|r| r.winner.as_deref()),
            Some("pursuer")
        );
        Ok(())
    }

    #[test]
    fn equipment_coalesces_across_callbacks_and_figures_hit_the_tick_cap()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::{figures, kits, types::HostError};
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("batch", "1")
                .with_capability(Capability::Figures)
                .with_capability(Capability::Kits),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "batch")?;
        let player = Uuid::from_u128(1);
        let id = game.player_joined(player, "One").ok_or("missing player")?;
        let state = game.store.data_mut();
        for n in 0..64 {
            state.begin_callback();
            assert!(kits::Host::equip(state, id, format!("kit{n}"), vec![]).is_ok());
            assert!(figures::Host::show(state, "figure".into()).is_ok());
        }
        state.begin_callback();
        assert!(matches!(
            figures::Host::show(state, "figure".into()),
            Err(HostError::LimitExceeded)
        ));
        let kits: Vec<_> = game
            .take_effects()
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Equip { kit, .. } => Some(kit),
                _ => None,
            })
            .collect();
        assert_eq!(kits, ["kit63"]);
        Ok(())
    }

    #[test]
    fn a_restart_leaves_a_pending_finish_with_the_old_round()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        let first = GameManifest::new("restart", "1").with_capability(Capability::Events);
        host.activate(first, &std::fs::read(files.first)?)?;
        let mut game = host.create_match(1, 1, "restart")?;
        let player = Uuid::from_u128(1);
        game.player_joined(player, "One");
        assert!(game.start_round());
        game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
        assert!(game.input(MatchInput::Hit {
            player,
            attacker: None,
            damage: 2.
        }));
        game.end_round(RoundOutcome::Finished);
        game.tick();
        assert_eq!(game.data().finish, Some(RoundOutcome::Finished));
        assert_eq!(game.data().play.deferred.len(), 1);

        host.stage_reload(
            GameManifest::new("restart", "2"),
            &std::fs::read(files.next)?,
        )?
        .activate(Some(&mut game))?;
        assert_eq!(game.build().manifest().version, "2");
        assert_eq!(game.players(), [player]);
        assert_eq!(game.round(), 2);
        assert!(game.round_active());
        assert!(game.data().play.deferred.is_empty());
        game.tick();
        assert!(game.round_active());
        let rounds = game.take_unsettled();
        assert_eq!(rounds.len(), 1);
        assert_eq!(rounds[0].outcome, RoundOutcome::Aborted);
        Ok(())
    }

    #[test]
    fn a_low_fuel_round_end_keeps_the_assigned_build_for_the_next_start()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        let (first, _) = host.activate(
            GameManifest::new("assigned", "1"),
            &std::fs::read(files.first)?,
        )?;
        // The default policy would keep the previous build forever.
        let (next, _) = host.activate(
            GameManifest::new("assigned", "2").with_capability(Capability::Messages),
            &std::fs::read(files.next)?,
        )?;
        for staged in [false, true] {
            let mut game = host.create_match_on(1, 1, Arc::clone(&first))?;
            let player = Uuid::from_u128(1);
            game.player_joined(player, "One");
            assert!(game.start_round());
            game.assign(Arc::clone(&next));
            if staged {
                game.begin_sample();
            }
            game.data_mut().play.fuel_spent = game.budget.fuel_per_callback * 2;
            game.end_round(RoundOutcome::Finished);
            assert_eq!(game.reloads(), 0);
            if !staged {
                assert!(!game.start_round(), "the old build must not start again");
            }
            game.tick();
            if staged {
                assert_eq!(game.reloads(), 0);
                assert!(game.finish_sample(true));
            }
            assert_eq!(game.build().manifest().version, "2");
            assert!(game.data().play.fuel_spent > 0, "replay costs fuel");
            assert!(game.start_round());
            assert_eq!(game.round(), 2);
            assert_eq!(game.players(), [player]);
            assert!(matches!(game.take_effects().as_slice(),
                [Effect::Message { player: recipient, text }]
                if *recipient == player && text == "welcome One from build next"
            ));
            game.tick();
            assert_eq!(game.reloads(), 1);
            assert_eq!(game.status(), &MatchStatus::Running);
        }
        Ok(())
    }

    #[test]
    fn a_failed_reload_spends_fuel_without_publishing_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("trial", "1"),
            &std::fs::read(files.first)?,
        )?;
        let mut game = host.create_match(1, 1, "trial")?;
        game.player_joined(Uuid::from_u128(1), "One");
        assert!(game.start_round());
        game.tick();
        game.take_effects();
        let (candidate, _) = host.activate(
            GameManifest::new("trial", "2").with_setting("mode", "join-trap"),
            &std::fs::read(files.next)?,
        )?;
        let mut left = available(game.store.data());
        for _ in 0..2 {
            assert!(game.switch(&candidate).is_err());
            let remaining = available(game.store.data());
            assert!(remaining < left);
            left = remaining;
            assert_eq!(game.build().manifest().version, "1");
            assert!(game.take_effects().is_empty());
        }
        game.tick();
        assert_eq!(available(game.store.data()), game.budget.step_fuel());
        Ok(())
    }

    #[test]
    fn exhausting_replay_cannot_spend_the_running_games_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("replay", "1"),
            &std::fs::read(files.first)?,
        )?;
        let mut game = host.create_match(1, 1, "replay")?;
        for id in 1..=16 {
            game.player_joined(Uuid::from_u128(id), &format!("Player{id}"));
        }
        assert!(game.start_round());
        game.tick();
        let (candidate, _) = host.activate(
            GameManifest::new("replay", "2"),
            &std::fs::read(files.next)?,
        )?;
        // Only one unit is left for the candidate. A repeat attempt cannot
        // borrow from the old build, even after the first replay traps.
        let protected = 2 * game.budget.fuel_per_callback;
        game.data_mut().play.fuel_spent = game.budget.step_fuel() - protected - 1;
        for _ in 0..2 {
            assert!(game.switch(&candidate).is_err());
            assert!(available(game.store.data()) >= protected);
        }
        game.tick();
        assert_eq!(game.tick_count(), 2);
        assert_eq!(game.status(), &MatchStatus::Running);
        assert_eq!(game.build().manifest().version, "1");
        assert_eq!(game.players().len(), 16);
        assert!(game.switch(&candidate).is_ok());
        Ok(())
    }

    #[test]
    fn a_timer_flood_shares_real_wasm_fuel_and_resumes_in_order()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::timers;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("timers", "1").with_capability(Capability::Timers),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "timers")?;
        let mut other = host.create_match(2, 1, "timers")?;
        // Measure the actual guest so the test need not assume a particular
        // Wasm code generator's instruction count.
        game.tick();
        let tick_cost = game.budget.fuel_per_callback
            - game.store.get_fuel().map_err(|error| error.to_string())?;
        assert!(timers::Host::schedule(game.store.data_mut(), 1, 7).is_ok());
        game.tick();
        let timer_cost = game.budget.fuel_per_callback
            - game.store.get_fuel().map_err(|error| error.to_string())?;
        let allowance = tick_cost.max(timer_cost) * 3;
        game.budget.fuel_per_callback = allowance;
        game.store.data_mut().budget.fuel_per_callback = allowance;
        for tag in 0..64 {
            assert!(timers::Host::schedule(game.store.data_mut(), 1, tag).is_ok());
        }
        game.tick();
        assert!((1..64).contains(&game.pending_timers()));
        other.tick();
        assert_eq!(other.tick_count(), 1);
        while game.pending_timers() != 0 {
            let previous = game.pending_timers();
            game.tick();
            assert!(game.pending_timers() < previous);
        }
        assert_eq!(game.status(), &MatchStatus::Running);
        let timers: Vec<_> = game
            .log()
            .into_iter()
            .filter(|line| line.starts_with("timer "))
            .collect();
        assert_eq!(timers.len(), 65);
        assert!(
            timers
                .iter()
                .skip(1)
                .enumerate()
                .all(|(i, line)| *line == format!("timer {i}"))
        );
        Ok(())
    }

    #[test]
    fn a_prop_alone_is_cleared_once_on_trap_or_live_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::{
            props,
            types::{HostError, Vec3},
        };

        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        let manifest =
            |version| GameManifest::new("props", version).with_capability(Capability::Props);
        host.activate(
            manifest("1").with_setting("mode", "trap"),
            &std::fs::read(files.first)?,
        )?;
        let mut trapped = host.create_match(1, 0, "props")?;
        let mut swapped = host.create_match(2, 0, "props")?;
        let at = || Vec3 {
            x: 1.,
            y: 64.,
            z: 2.,
        };
        for game in [&mut trapped, &mut swapped] {
            assert!(game.start_round());
            // No players and no other owned changes. The first viewer could
            // arrive after either teardown, so the slot itself needs release.
            let body = props::Body {
                item: "minecraft:lantern".into(),
                at: at(),
                yaw: 0.,
                pitch: 0.,
                scale: 1.,
                full_bright: false,
                transform: props::Transform::Fixed,
            };
            assert!(props::Host::show(game.store.data_mut(), 0, None, body).is_ok());
            assert!(matches!(
                game.take_effects().as_slice(),
                [Effect::Present(crate::Presentation::Prop { .. })]
            ));
        }
        trapped.tick();
        assert!(matches!(
            trapped.status(),
            MatchStatus::Ended(EndReason::Trap { .. })
        ));
        host.stage_reload(manifest("2"), &std::fs::read(files.next)?)?
            .activate(Some(&mut swapped))?;
        assert_eq!(swapped.reloads(), 1);
        assert!(matches!(
            props::Host::glide(swapped.store.data_mut(), 0, at(), 0., 0., 1),
            Err(HostError::InvalidHandle)
        ));
        for game in [&mut trapped, &mut swapped] {
            game.close();
            assert_eq!(game.take_effects(), [Effect::Clear(None)]);
        }
        Ok(())
    }

    #[test]
    fn a_start_trap_still_releases_claims_delivered_before_the_start()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::items;
        let host = GameHost::new(HostPolicy::default())?;
        // This guest asserts that interception succeeds in round-started.
        // Leave it ungranted so the provisional callback actually traps.
        host.activate(
            GameManifest::new("claims", "1")
                .with_setting("mode", "unanswered")
                .with_capability(Capability::Items),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "claims")?;
        let player = game
            .player_joined(Uuid::from_u128(1), "One")
            .ok_or("join")?;
        assert!(items::Host::lock(game.store.data_mut(), player, 0, true).is_ok());
        assert!(matches!(
            game.take_effects().as_slice(),
            [Effect::Player(_)]
        ));
        game.begin_sample();
        assert!(!game.start_round());
        assert!(!game.finish_sample(false));
        assert!(matches!(
            game.status(),
            MatchStatus::Ended(EndReason::Trap { .. })
        ));
        assert_eq!(game.take_effects(), [Effect::Clear(None)]);
        assert!(game.take_effects().is_empty());
        Ok(())
    }

    #[test]
    fn a_refused_start_restores_cancelled_timers_and_discards_new_ones()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::bindings::atoll::game::timers;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("warmup", "1").with_capability(Capability::Timers),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "warmup")?;
        let old = timers::Host::schedule(game.store.data_mut(), 10, 77).unwrap();
        let before = game.data().timers.clone();
        game.begin_sample();
        assert!(game.start_round());
        assert_eq!(game.pending_timers(), 2);
        let refused = game.data().next_timer;
        assert!(timers::Host::cancel(game.store.data_mut(), old).unwrap());
        assert!(!game.finish_sample(false));
        assert_eq!(game.data().timers, before);
        game.begin_sample();
        assert!(game.start_round());
        assert!(game.finish_sample(true));
        assert_eq!(game.pending_timers(), 2);
        assert!(!timers::Host::cancel(game.store.data_mut(), refused).unwrap());
        Ok(())
    }

    #[test]
    fn publication_rejects_a_finished_start_and_revokes_writes_on_signal_trap()
    -> Result<(), Box<dyn std::error::Error>> {
        let bytes = std::fs::read(guests()?.first)?;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("start", "1")
                .with_setting("mode", "finish-on-start")
                .with_capability(Capability::Blocks)
                .with_capability(Capability::Results),
            &bytes,
        )?;
        let mut game = host.create_match(1, 1, "start")?;
        for accepted in [false, true] {
            game.begin_sample();
            assert!(game.start_round());
            assert!(!game.round_active());
            assert_eq!(game.unsettled().count(), 0);
            assert_eq!(game.finish_sample(accepted), accepted);
            let record = game.take_unsettled().pop().ok_or("lost record")?;
            assert_eq!(
                record.result.and_then(|r| r.winner).as_deref(),
                accepted.then_some("blue")
            );
            assert_eq!(
                record.outcome,
                if accepted {
                    RoundOutcome::Finished
                } else {
                    RoundOutcome::Aborted
                }
            );
        }
        game.signal("block", "");
        assert!(matches!(
            game.data().effects.as_slice(),
            [Effect::SetBlock { .. }]
        ));
        let queued = game.delivery();
        game.signal("trap-on-signal", "");
        assert!(matches!(game.status(), MatchStatus::Ended(_)));
        assert_eq!(queued.strong_count(), 0);
        assert!(game.take_effects().is_empty());
        Ok(())
    }

    #[test]
    fn a_swap_before_publication_discards_both_writes_and_winner()
    -> Result<(), Box<dyn std::error::Error>> {
        struct Map(std::sync::Weak<()>);
        impl WorldView for Map {
            fn current(&self) -> bool {
                self.0.strong_count() > 0
            }
            fn kit_item(&self, _: &str) -> bool {
                false
            }
            fn state(&self, _: &str) -> Option<u16> {
                None
            }
            fn block(&self, _: [i32; 3]) -> Option<(u16, bool)> {
                None
            }
        }
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("swap", "1")
                .with_capability(Capability::Blocks)
                .with_capability(Capability::Results),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "swap")?;
        let map = Arc::new(());
        game.set_world(Arc::new(Map(Arc::downgrade(&map))));
        assert!(game.start_round());
        game.begin_sample();
        game.signal("block", "");
        assert!(
            results::Host::commit(
                game.store.data_mut(),
                results::RoundResult {
                    winner: Some("blue".into()),
                    placements: vec![],
                    summary: String::new(),
                }
            )
            .is_ok()
        );
        game.signal("finish", "");
        game.tick();
        assert_eq!(game.unsettled().count(), 0);
        drop(map);
        assert!(!game.finish_sample(true));
        let record = game.take_unsettled().pop().ok_or("lost record")?;
        assert_eq!(record.outcome, RoundOutcome::Aborted);
        assert!(record.result.is_none());
        assert!(game.take_effects().is_empty());
        Ok(())
    }

    #[test]
    fn drained_setup_outlives_the_previous_round() -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("welcome", "1").with_capability(Capability::Messages),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "welcome")?;
        let id = Uuid::from_u128(1);
        game.player_joined(Uuid::from_u128(2), "Old");
        assert!(game.start_round());
        game.end_round(RoundOutcome::Aborted);
        game.player_joined(id, "New");
        let batches = game.take_batches();
        assert_eq!(batches.len(), 2);
        assert!(game.start_round());
        assert_eq!(batches[0].0.strong_count(), 0);
        assert_ne!(batches[1].0.strong_count(), 0);
        assert!(matches!(batches[1].1.as_slice(),
            [Effect::Message { player, text }] if *player == id && text == "welcome New from build first"
        ));
        game.end_round(RoundOutcome::Aborted);
        assert_eq!(batches[1].0.strong_count(), 0);
        Ok(())
    }

    #[test]
    fn reconnect_keeps_only_the_next_rounds_welcome() -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("welcome", "1").with_capability(Capability::Messages),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "welcome")?;
        let id = Uuid::from_u128(1);
        game.player_joined(id, "Old");
        assert!(game.start_round());
        game.end_round(RoundOutcome::Aborted);
        game.player_left(id);
        game.player_joined(id, "New");
        assert!(game.start_round());
        assert!(matches!(game.take_effects().as_slice(),
            [Effect::Message { player, text }] if *player == id && text == "welcome New from build first"
        ));
        Ok(())
    }

    #[test]
    fn reset_reloads_only_after_the_new_map_is_bound() -> Result<(), Box<dyn std::error::Error>> {
        struct Map;
        impl WorldView for Map {
            fn kit_item(&self, _: &str) -> bool {
                false
            }
            fn state(&self, _: &str) -> Option<u16> {
                None
            }
            fn block(&self, _: [i32; 3]) -> Option<(u16, bool)> {
                Some((0, true))
            }
        }
        let files = guests()?;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("reset", "1"),
            &std::fs::read(files.first)?,
        )?;
        let mut game = host.create_match(1, 1, "reset")?;
        game.player_joined(Uuid::from_u128(1), "Old");
        assert!(game.start_round());
        let (next, _) = host.activate(
            GameManifest::new("reset", "2")
                .with_setting("mode", "setup")
                .with_capability(Capability::Blocks),
            &std::fs::read(files.next)?,
        )?;
        game.assign(next);
        game.retire_world();
        assert_eq!(game.reloads(), 0);
        assert!(game.players().is_empty());
        game.set_world(Arc::new(Map));
        assert_eq!(game.reloads(), 1);
        // A refused start before round-started keeps setup on this map.
        game.begin_sample();
        assert!(!game.finish_sample(false));
        assert!(matches!(
            game.take_effects().as_slice(),
            [Effect::SetBlock { .. }]
        ));
        let setup = game.delivery();
        assert!(game.start_round());
        assert_ne!(setup.strong_count(), 0);
        game.end_round(RoundOutcome::Aborted);
        assert_eq!(setup.strong_count(), 0);
        let old = game.delivery();
        assert!(game.start_round());
        assert_eq!(old.strong_count(), 0);
        assert_eq!(
            game.log()
                .iter()
                .filter(|line| line.as_str() == "joined Old")
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn both_finalists_leave_before_the_guest_can_award_the_other()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("depart", "1")
                .with_setting("mode", "finalists")
                .with_capability(Capability::Results),
            &std::fs::read(guests()?.first)?,
        )?;
        for both in [false, true] {
            let mut game = host.create_match(1, 1, "depart")?;
            let a = Uuid::from_u128(1);
            let b = Uuid::from_u128(2);
            game.player_joined(a, "One");
            game.player_joined(b, "Two");
            assert!(game.start_round());
            if both {
                game.players_left(&[a, b]);
            } else {
                game.player_left(a);
            }
            let record = game.take_unsettled().pop().ok_or("lost record")?;
            assert_eq!(
                record.result.and_then(|r| r.winner_player),
                (!both).then_some(b)
            );
            let log = game.log();
            assert_eq!(
                log.last().map(String::as_str),
                Some("round 1 ended finished")
            );
            assert_eq!(
                log.iter().filter(|line| line.starts_with("left ")).count(),
                if both { 2 } else { 1 }
            );
        }
        Ok(())
    }

    #[test]
    fn departing_first_place_cannot_revoke_a_team_result() -> Result<(), Box<dyn std::error::Error>>
    {
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("award", "1").with_capability(Capability::Results),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "award")?;
        let uuid = Uuid::from_u128(1);
        let player = game.player_joined(uuid, "Blue").ok_or("missing player")?;
        assert!(game.start_round());
        let result = |winner| results::RoundResult {
            winner,
            placements: vec![results::Placement {
                player,
                rank: 1,
                score: 2,
            }],
            summary: String::new(),
        };
        let state = game.store.data_mut();
        assert!(results::Host::commit_team(state, result(None)).is_err());
        assert!(results::Host::commit_team(state, result(Some("blue".to_owned()))).is_ok());
        assert!(results::Host::commit(state, result(None)).is_err());
        game.player_left(uuid);
        game.end_round(RoundOutcome::Finished);
        let result = game
            .take_unsettled()
            .pop()
            .and_then(|r| r.result)
            .ok_or("team win")?;
        assert_eq!(result.winner.as_deref(), Some("blue"));
        assert!(result.winner_player.is_none());
        assert!(result.placements.is_empty());
        Ok(())
    }

    #[test]
    fn a_tick_cannot_reinstate_the_winner_who_just_left() -> Result<(), Box<dyn std::error::Error>>
    {
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("award", "1")
                .with_setting("mode", "late-winner")
                .with_capability(Capability::Results),
            &std::fs::read(guests()?.first)?,
        )?;
        let mut game = host.create_match(1, 1, "award")?;
        let player = Uuid::from_u128(2);
        game.player_joined(player, "Two");
        assert!(game.start_round());
        assert!(
            results::Host::commit(
                game.store.data_mut(),
                results::RoundResult {
                    winner: Some("Two".into()),
                    placements: Vec::new(),
                    summary: String::new(),
                }
            )
            .is_ok()
        );
        game.begin_sample();
        game.player_left(player);
        game.tick();
        assert!(game.finish_sample(true));
        let record = game.take_unsettled().pop().ok_or("lost record")?;
        assert_eq!(record.outcome, RoundOutcome::Finished);
        assert!(record.result.is_none());
        assert!(record.result_at.is_none());
        assert!(game.data().departing.is_empty());
        Ok(())
    }

    #[test]
    fn abort_discards_a_committed_winner() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = std::fs::read(guests()?.first)?;
        let host = GameHost::new(HostPolicy::default())?;
        host.activate(
            GameManifest::new("fixture", "1").with_capability(Capability::Results),
            &bytes,
        )?;
        let mut game = host.create_match(1, 1, "fixture")?;
        for outcome in [RoundOutcome::Aborted, RoundOutcome::Finished] {
            game.start_round();
            let state = game.store.data_mut();
            let result = results::RoundResult {
                winner: Some("red".into()),
                placements: Vec::new(),
                summary: "red won".into(),
            };
            assert!(results::Host::commit(state, result).is_ok());
            assert!(host::Host::finish_round(state, outcome.into()).is_ok());
            game.settle();
            let records = game.take_unsettled();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].outcome, outcome);
            assert_eq!(
                records[0].result_at.is_some(),
                outcome == RoundOutcome::Finished
            );
            assert_eq!(
                records[0].result.is_some(),
                outcome == RoundOutcome::Finished
            );
        }
        Ok(())
    }
}
