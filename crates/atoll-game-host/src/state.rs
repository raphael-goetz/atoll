//! Store data of one match instance and the checked host calls.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use uuid::Uuid;
mod play;
use wasmtime::{ResourceLimiter, component::ResourceTable};
use wasmtime_wasi::{
    HostMonotonicClock, HostWallClock, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
};

use crate::{
    Budget, Capability, Effect, GameManifest, KitSlot, Loadout, MAX_PLACEMENTS, MAX_ROUND_STATS,
    Placement, Refusal, RoundOutcome, RoundResult, SecretSource,
    bindings::atoll::game::{
        blocks, figures, host, kits, messages, positions, results, scores, secrets, stats,
        teleport, timers,
        types::{self, BlockPos, HostError, Vec3},
    },
};

/// Distinct statistics one match may track, over all players.
const MAX_STATS: usize = 4096;

/// The SDK reads this clock when a replacement guest starts.
const TICKS_PER_SECOND: u64 = 20;
const TICK: Duration = Duration::from_millis(1000 / TICKS_PER_SECOND);

/// Guest clocks that only advance with match ticks, so runs are repeatable.
#[derive(Clone)]
struct MatchClock(Arc<AtomicU64>);

impl HostWallClock for MatchClock {
    fn resolution(&self) -> Duration {
        TICK
    }

    fn now(&self) -> Duration {
        let ticks = self.0.load(Ordering::Relaxed);
        Duration::from_secs(ticks / TICKS_PER_SECOND) + TICK * (ticks % TICKS_PER_SECOND) as u32
    }
}

impl HostMonotonicClock for MatchClock {
    fn resolution(&self) -> u64 {
        u64::try_from(TICK.as_nanos()).unwrap_or(u64::MAX)
    }

    fn now(&self) -> u64 {
        self.0
            .load(Ordering::Relaxed)
            .saturating_mul(HostMonotonicClock::resolution(self))
    }
}

/// A player of the match. Handles are never reused within a match.
#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub(crate) uuid: Uuid,
    pub(crate) name: String,
    /// Host clock when this membership began. A reload keeps it.
    pub(crate) joined: std::time::SystemTime,
}

pub(crate) type Timers = BTreeMap<(u64, u32), (u32, u32)>;

/// The candidate receives a private copy until all replay callbacks succeed.
#[derive(Clone, Default)]
pub(crate) struct MatchData {
    pub(crate) play: play::Play,
    pub(crate) roster: BTreeMap<u32, Member>,
    pub(crate) next_handle: u32,
    /// Keep departed names from becoming team labels during the same sample.
    pub(crate) departing: Vec<String>,
    pub(crate) tick: u64,
    pub(crate) round_active: bool,
    pub(crate) closing_round: bool,
    /// Due tick and insertion order, then timer ID and tag.
    pub(crate) timers: Timers,
    pub(crate) next_timer: u32,
    pub(crate) scores: BTreeMap<(String, Uuid), i32>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) refusals: Vec<Refusal>,
    pub(crate) log: VecDeque<String>,
    pub(crate) finish: Option<RoundOutcome>,
    /// Equipped kits by player. Released when the player leaves.
    pub(crate) loadouts: BTreeMap<Uuid, Loadout>,
    /// Statistic totals of the match.
    pub(crate) stats: BTreeMap<(Uuid, String), i64>,
    /// Frozen at round start so a concurrent finish cannot affect half a draw.
    pub(crate) recent: Vec<crate::progress::Increases>,
    /// Statistic changes since the current round started.
    pub(crate) round_stats: BTreeMap<u32, crate::StatSession>,
    pub(crate) result_at: Option<std::time::SystemTime>,
    /// Result committed for the current round.
    pub(crate) result: Option<RoundResult>,
    pub(crate) team_result: bool,
    /// Last known positions by handle, set by the engine adapter each tick.
    pub(crate) positions: BTreeMap<u32, [f64; 3]>,
}

impl MatchData {
    pub(crate) fn handle(&self, uuid: Uuid) -> Option<u32> {
        self.roster
            .iter()
            .find(|(_, member)| member.uuid == uuid)
            .map(|(handle, _)| *handle)
    }

    /// Closing callbacks can still contribute to the record about to be sealed.
    pub(crate) fn begin_round_end(&mut self) {
        self.round_active = false;
        self.closing_round = true;
        self.finish = None;
    }

    /// Forget what the current round counted. A restart seals it elsewhere.
    pub(crate) fn discard_round(&mut self) {
        self.finish = None;
        self.round_stats.clear();
        self.result = None;
        self.team_result = false;
        self.result_at = None;
    }
}

/// Data of one store: one instance of one build serving one match.
pub(crate) struct MatchState {
    pub(crate) block_states: Option<fn(&str) -> Option<u16>>,
    pub(crate) input: Option<wasmtime::component::TypedFunc<(types::InputEvent,), ()>>,
    wasi: WasiCtx,
    table: ResourceTable,
    pub(crate) budget: Budget,
    granted: BTreeSet<Capability>,
    /// Requested names, and whether this instance has received each value.
    secret_reads: BTreeMap<String, bool>,
    pub(crate) secrets: Option<Arc<dyn SecretSource>>,
    pub(crate) data: MatchData,
    calls: u32,
    effects: usize,
    /// The limiter refused a memory growth. A trap that follows is a memory overrun.
    pub(crate) memory_exceeded: bool,
}

impl MatchState {
    pub(crate) fn new(
        budget: Budget,
        manifest: &GameManifest,
        seed: u64,
        clock: &Arc<AtomicU64>,
        secrets: Option<Arc<dyn SecretSource>>,
    ) -> Self {
        // No preopens, arguments, environment, network or host stdio.
        let wasi = WasiCtxBuilder::new()
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false)
            .insecure_random_seed(u128::from(seed))
            .wall_clock(MatchClock(Arc::clone(clock)))
            .monotonic_clock(MatchClock(Arc::clone(clock)))
            .build();
        Self {
            block_states: None,
            input: None,
            wasi,
            table: ResourceTable::new(),
            budget,
            granted: manifest.capabilities.clone(),
            secret_reads: manifest
                .secrets
                .iter()
                .cloned()
                .map(|name| (name, false))
                .collect(),
            secrets,
            data: MatchData::default(),
            calls: 0,
            effects: 0,
            memory_exceeded: false,
        }
    }

    /// Reset the per-callback counters.
    pub(crate) fn begin_callback(&mut self) {
        self.data.play.begin_callback(self.data.tick);
        self.calls = 0;
        self.effects = 0;
    }

    /// Count a host call and check its capability. Every host call starts here.
    fn call(&mut self, capability: Option<Capability>) -> Result<(), HostError> {
        self.calls = self.calls.saturating_add(1);
        if self.calls > self.budget.calls_per_callback {
            return Err(HostError::LimitExceeded);
        }
        if let Some(capability) = capability
            && !self.granted.contains(&capability)
        {
            return Err(self.refuse(capability));
        }
        Ok(())
    }

    fn refuse(&mut self, capability: Capability) -> HostError {
        let tick = self.data.tick;
        if !self
            .data
            .refusals
            .last()
            .is_some_and(|last| last.capability == capability && last.tick == tick)
        {
            self.push_log(format!(
                "Denied {capability} at tick {tick}. Check the game's grants."
            ));
        }
        if self.data.refusals.len() < 1024 {
            self.data.refusals.push(Refusal {
                capability,
                tick: self.data.tick,
            });
        }
        tracing::debug!(%capability, "game call refused");
        HostError::Denied
    }

    // Guard against accidental echoes of values this instance has received.
    // Bound the scan even for a guest that submits its entire linear memory
    // as one log line. Include matches that straddle the truncation boundary.
    fn contains_secret(&self, text: &str) -> bool {
        let visible = self.budget.text_bytes.max(crate::DIAGNOSTIC_BYTES);
        self.secrets.as_ref().is_some_and(|source| {
            self.secret_reads
                .iter()
                .filter(|(_, read)| **read)
                .filter_map(|(name, _)| source.expose(name))
                .any(|secret| {
                    let end = text.floor_char_boundary(visible.saturating_add(secret.len()));
                    text[..end].contains(secret)
                })
        })
    }

    pub(crate) fn diagnostic(&self, text: &str) -> String {
        if self.contains_secret(text) {
            "[redacted]".into()
        } else {
            crate::bounded(text)
        }
    }

    fn effect(&mut self, effect: Effect) -> Result<(), HostError> {
        if self.effects >= self.budget.effects_per_callback {
            return Err(HostError::LimitExceeded);
        }
        self.data
            .play
            .charge_effect(&effect, self.data.roster.len())?;
        self.effects += 1;
        if matches!(
            effect,
            Effect::Player(_) | Effect::Present(_) | Effect::Teleport { .. } | Effect::Equip { .. }
        ) {
            self.data.play.owned = true;
        }
        self.data.effects.push(effect);
        Ok(())
    }

    fn member(&self, handle: u32) -> Result<Uuid, HostError> {
        self.data
            .roster
            .get(&handle)
            .map(|member| member.uuid)
            .ok_or(HostError::InvalidHandle)
    }

    fn text(&self, text: String) -> Result<String, HostError> {
        if text.len() > self.budget.text_bytes
            || text.chars().any(char::is_control)
            || self.contains_secret(&text)
        {
            return Err(HostError::InvalidArgument);
        }
        Ok(text)
    }

    /// A lowercase identifier of 1 to `max` letters, digits or `_`.
    fn name(&self, name: &str, max: usize) -> Result<(), HostError> {
        if name.is_empty()
            || name.len() > max
            || !name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || self.contains_secret(name)
        {
            return Err(HostError::InvalidArgument);
        }
        Ok(())
    }

    pub(crate) fn push_log(&mut self, line: String) {
        let limit = self.budget.text_bytes;
        // Check before truncating so a long credential cannot leak a prefix.
        if self.budget.log_lines == 0 {
            return;
        }
        let text = if self.contains_secret(&line) {
            "[redacted]"
        } else {
            line.as_str()
        };
        // Truncating a guest string would retain its original allocation.
        let mut end = limit.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut saved = text[..end].to_owned();
        saved.retain(|ch| !ch.is_control());
        if self.data.log.len() >= self.budget.log_lines {
            self.data.log.pop_front();
        }
        self.data.log.push_back(saved);
    }
}

impl WasiView for MatchState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl ResourceLimiter for MatchState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.budget.memory_bytes {
            self.memory_exceeded = true;
            return Err(wasmtime::format_err!(
                "memory limit of {} bytes exceeded",
                self.budget.memory_bytes
            ));
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= self.budget.table_elements)
    }

    fn instances(&self) -> usize {
        32
    }

    fn tables(&self) -> usize {
        32
    }

    fn memories(&self) -> usize {
        4
    }
}

impl types::Host for MatchState {}

impl secrets::Host for MatchState {
    fn read(&mut self, name: String) -> Result<String, HostError> {
        self.call(Some(Capability::Secrets))?;
        if let Some(read) = self.secret_reads.get_mut(&name)
            && let Some(source) = &self.secrets
            && let Some(secret) = source.expose(&name)
        {
            *read = true;
            return Ok(secret.to_owned());
        }
        Err(self.refuse(Capability::Secrets))
    }
}

impl host::Host for MatchState {
    fn finish_round(&mut self, outcome: types::RoundOutcome) -> Result<(), HostError> {
        self.call(None)?;
        if !self.data.round_active {
            return Err(HostError::InvalidArgument);
        }
        // A later callback (including Down after Hit) cannot undo an abort.
        if self.data.finish != Some(RoundOutcome::Aborted) {
            self.data.finish = Some(outcome.into());
        }
        Ok(())
    }

    fn log(&mut self, message: String) {
        if self.call(None).is_ok() {
            self.push_log(message);
        }
    }
}

impl messages::Host for MatchState {
    fn broadcast(&mut self, text: String) -> Result<(), HostError> {
        self.call(Some(Capability::Messages))?;
        let text = self.text(text)?;
        self.effect(Effect::Broadcast { text })
    }

    fn send(&mut self, player: u32, text: String) -> Result<(), HostError> {
        self.call(Some(Capability::Messages))?;
        let player = self.member(player)?;
        let text = self.text(text)?;
        self.effect(Effect::Message { player, text })
    }
}

impl teleport::Host for MatchState {
    fn teleport(&mut self, player: u32, to: Vec3) -> Result<(), HostError> {
        self.call(Some(Capability::Teleport))?;
        let player = self.member(player)?;
        let inside = |value: f64| value.is_finite() && value.abs() <= 29_999_984.0;
        if !inside(to.x) || !inside(to.z) || !to.y.is_finite() || !(-64.0..=320.0).contains(&to.y) {
            return Err(HostError::InvalidArgument);
        }
        self.effect(Effect::Teleport {
            player,
            to: [to.x, to.y, to.z],
        })
    }
}

impl blocks::Host for MatchState {
    fn set_block(&mut self, pos: BlockPos, state: u32) -> Result<(), HostError> {
        self.call(Some(Capability::Blocks))?;
        let state = u16::try_from(state).map_err(|_| HostError::InvalidArgument)?;
        if !(-64..320).contains(&pos.y)
            || pos.x.unsigned_abs() > 29_999_984
            || pos.z.unsigned_abs() > 29_999_984
        {
            return Err(HostError::InvalidArgument);
        }
        self.effect(Effect::SetBlock {
            pos: [pos.x, pos.y, pos.z],
            state,
        })
    }
}

impl MatchState {
    fn figure(&mut self, entry: String, shown: bool) -> Result<(), HostError> {
        self.call(Some(Capability::Figures))?;
        let id = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        if !(1..=64).contains(&entry.len())
            || !entry.bytes().all(id)
            || self.contains_secret(&entry)
        {
            return Err(HostError::InvalidArgument);
        }
        self.effect(Effect::Figure { entry, shown })
    }
}

impl figures::Host for MatchState {
    fn show(&mut self, entry: String) -> Result<(), HostError> {
        self.figure(entry, true)
    }

    fn remove(&mut self, entry: String) -> Result<(), HostError> {
        self.figure(entry, false)
    }
}

impl timers::Host for MatchState {
    fn schedule(&mut self, ticks: u32, tag: u32) -> Result<u32, HostError> {
        self.call(Some(Capability::Timers))?;
        if self.data.timers.len() >= self.budget.timers {
            return Err(HostError::LimitExceeded);
        }
        self.data.next_timer = self.data.next_timer.saturating_add(1);
        let id = self.data.next_timer;
        let due = self.data.tick.saturating_add(u64::from(ticks.max(1)));
        self.data.timers.insert((due, id), (id, tag));
        Ok(id)
    }

    fn cancel(&mut self, id: u32) -> Result<bool, HostError> {
        self.call(Some(Capability::Timers))?;
        let key = self
            .data
            .timers
            .iter()
            .find(|(_, (timer, _))| *timer == id)
            .map(|(key, _)| *key);
        Ok(key.is_some_and(|key| self.data.timers.remove(&key).is_some()))
    }
}

const MAX_SCORES: usize = 4096;

impl scores::Host for MatchState {
    fn set_score(&mut self, objective: String, player: u32, value: i32) -> Result<(), HostError> {
        self.call(Some(Capability::Scores))?;
        let player = self.member(player)?;
        self.name(&objective, 16)?;
        if self.data.play.watching.contains(&player) {
            return Err(HostError::Denied);
        }
        if self.data.scores.len() >= MAX_SCORES
            && !self.data.scores.contains_key(&(objective.clone(), player))
        {
            return Err(HostError::LimitExceeded);
        }
        self.effect(Effect::Score {
            objective: objective.clone(),
            player,
            value,
        })?;
        self.data.scores.insert((objective, player), value);
        Ok(())
    }
}

/// A namespaced ID such as `minecraft:iron_sword` or a kit ID such as `red`.
pub(crate) fn identifier(text: &str, namespaced: bool) -> bool {
    let allowed = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.-/".contains(&c);
    match text.split_once(':') {
        Some((namespace, path)) => {
            !namespace.is_empty()
                && !path.is_empty()
                && text.len() <= 128
                && namespace.bytes().all(allowed)
                && path.bytes().all(allowed)
        }
        None => !namespaced && !text.is_empty() && text.len() <= 64 && text.bytes().all(allowed),
    }
}

impl kits::Host for MatchState {
    fn released_item(&mut self, key: String) -> Result<Option<String>, HostError> {
        self.call(Some(Capability::Kits))?;
        if !identifier(&key, true) || self.contains_secret(&key) {
            return Err(HostError::InvalidArgument);
        }
        Ok(self
            .data
            .play
            .view
            .as_ref()
            .and_then(|view| view.released_item(&key)))
    }

    fn equip(
        &mut self,
        player: u32,
        kit: String,
        slots: Vec<kits::KitSlot>,
    ) -> Result<(), HostError> {
        self.call(Some(Capability::Kits))?;
        let player = self.member(player)?;
        if !identifier(&kit, false) || slots.len() > 41 || self.contains_secret(&kit) {
            return Err(HostError::InvalidArgument);
        }
        let mut checked = Vec::with_capacity(slots.len());
        for slot in slots {
            let index = u8::try_from(slot.slot).map_err(|_| HostError::InvalidArgument)?;
            let count = u8::try_from(slot.count).map_err(|_| HostError::InvalidArgument)?;
            if index > 40
                || !(1..=99).contains(&count)
                || !(identifier(&slot.item, true)
                    || slot.item.parse::<atoll_types::ContentId>().is_ok())
                || self
                    .data
                    .play
                    .view
                    .as_ref()
                    .is_some_and(|view| !view.kit_stack(&slot.item, count))
                || self.contains_secret(&slot.item)
            {
                return Err(HostError::InvalidArgument);
            }
            checked.push(KitSlot {
                slot: index,
                item: slot.item,
                count,
            });
        }
        checked.sort_by_key(|slot| slot.slot);
        if checked.windows(2).any(|pair| pair[0].slot == pair[1].slot) {
            return Err(HostError::InvalidArgument);
        }
        self.effect(Effect::Equip {
            player,
            kit: kit.clone(),
            slots: checked.clone(),
        })?;
        self.data.loadouts.insert(
            player,
            Loadout {
                kit,
                slots: checked,
            },
        );
        Ok(())
    }
}

impl stats::Host for MatchState {
    fn rounds_since_stat(&mut self, player: u32, stat: String) -> Result<Option<u32>, HostError> {
        self.call(Some(Capability::Stats))?;
        if !self.data.round_active {
            return Err(HostError::InvalidArgument);
        }
        let player = self.member(player)?;
        self.name(&stat, 32)?;
        let key = (player, stat);
        Ok(self
            .data
            .recent
            .iter()
            .position(|row| row.contains(&key))
            .map(|age| age as u32))
    }

    fn add_stat(&mut self, player: u32, stat: String, delta: i64) -> Result<i64, HostError> {
        self.call(Some(Capability::Stats))?;
        if !self.data.round_active && !self.data.closing_round {
            return Err(HostError::InvalidArgument);
        }
        let handle = player;
        let player = self.member(handle)?;
        let since = self
            .data
            .roster
            .get(&handle)
            .ok_or(HostError::InvalidHandle)?
            .joined;
        self.name(&stat, 32)?;
        let key = (player, stat);
        if !self.data.stats.contains_key(&key) && self.data.stats.len() >= MAX_STATS {
            return Err(HostError::LimitExceeded);
        }
        let changed = self.data.round_stats.get(&handle);
        if !changed.is_some_and(|session| session.changes.contains_key(&key.1))
            && self
                .data
                .round_stats
                .values()
                .map(|s| s.changes.len())
                .sum::<usize>()
                >= MAX_ROUND_STATS
        {
            return Err(HostError::LimitExceeded);
        }
        let total = self.data.stats.entry(key.clone()).or_insert(0);
        *total = total.saturating_add(delta);
        let total = *total;
        let round = self
            .data
            .round_stats
            .entry(handle)
            .or_insert_with(|| crate::StatSession {
                player,
                since,
                changes: BTreeMap::new(),
            })
            .changes
            .entry(key.1)
            .or_insert(0);
        *round = round.saturating_add(delta);
        Ok(total)
    }
}

impl results::Host for MatchState {
    fn commit(&mut self, result: results::RoundResult) -> Result<(), HostError> {
        self.commit_result(result, false)
    }

    fn commit_team(&mut self, result: results::RoundResult) -> Result<(), HostError> {
        self.commit_result(result, true)
    }
}

impl MatchState {
    fn commit_result(&mut self, result: results::RoundResult, team: bool) -> Result<(), HostError> {
        self.call(Some(Capability::Results))?;
        if !self.data.round_active
            || self.data.result.is_some()
            || (team && result.winner.is_none())
        {
            return Err(HostError::InvalidArgument);
        }
        if let Some(winner) = &result.winner
            && (winner.is_empty()
                || winner.len() > 32
                || winner.chars().any(char::is_control)
                || self.contains_secret(winner))
        {
            return Err(HostError::InvalidArgument);
        }
        if result.placements.len() > self.data.roster.len() {
            return Err(HostError::InvalidArgument);
        }
        if result.placements.len() > MAX_PLACEMENTS {
            return Err(HostError::LimitExceeded);
        }
        let mut placements = Vec::with_capacity(result.placements.len());
        for placement in result.placements {
            let player = self.member(placement.player)?;
            if placement.rank == 0 || placements.iter().any(|p: &Placement| p.player == player) {
                return Err(HostError::InvalidArgument);
            }
            placements.push(Placement {
                player,
                rank: placement.rank,
                score: placement.score,
            });
        }
        let summary = self.text(result.summary)?;
        // A team name never grants a player a win. Older components still
        // use the original label lookup, including its departure check.
        let individual = result.winner.as_ref().filter(|_| !team);
        let winner_player = individual.and_then(|winner| {
            let mut matching = self
                .data
                .roster
                .values()
                .filter(|member| member.name.eq_ignore_ascii_case(winner));
            let first = matching.next()?;
            matching.next().is_none().then_some(first.uuid)
        });
        if winner_player.is_none()
            && individual.is_some_and(|winner| {
                self.data
                    .departing
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(winner))
            })
        {
            return Err(HostError::InvalidHandle);
        }
        self.data.team_result = team;
        self.data.result_at = Some(std::time::SystemTime::now());
        self.data.result = Some(RoundResult {
            winner: result.winner,
            winner_player,
            placements,
            summary,
        });
        Ok(())
    }
}

impl positions::Host for MatchState {
    fn position(&mut self, player: u32) -> Result<Vec3, HostError> {
        self.call(Some(Capability::Positions))?;
        self.member(player)?;
        let [x, y, z] = self
            .data
            .positions
            .get(&player)
            .copied()
            .ok_or(HostError::InvalidHandle)?;
        Ok(Vec3 { x, y, z })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Credential;

    impl SecretSource for Credential {
        fn expose(&self, name: &str) -> Option<&str> {
            (name == "signing").then_some("synthetic")
        }
    }

    #[test]
    fn wall_clock_advances_past_the_u32_tick_boundary() {
        let ticks = 1_u64 << 32;
        let clock = MatchClock(Arc::new(AtomicU64::new(ticks)));
        assert_eq!(
            HostWallClock::now(&clock),
            Duration::from_millis(ticks * 50)
        );
    }

    #[test]
    fn a_short_log_line_does_not_keep_guest_capacity() {
        let mut game = state(1);
        let mut line = String::with_capacity(4 << 20);
        line.push_str("ok\n");
        line.extend(std::iter::repeat_n('é', game.budget.text_bytes));
        game.push_log(line);
        let saved = game.data.log.front().unwrap();
        assert!(saved.starts_with("oké"));
        assert!(saved.capacity() <= game.budget.text_bytes);
    }

    #[test]
    fn score_capacity_still_allows_updates_but_no_new_objectives() {
        let mut game = state(1);
        game.granted.insert(Capability::Scores);
        for i in 0..MAX_SCORES {
            game.begin_callback();
            scores::Host::set_score(&mut game, format!("score{i}"), 1, 1).unwrap();
        }
        game.begin_callback();
        assert!(matches!(
            scores::Host::set_score(&mut game, "extra".into(), 1, 1),
            Err(HostError::LimitExceeded)
        ));
        scores::Host::set_score(&mut game, "score0".into(), 1, 2).unwrap();
        assert_eq!(game.data.scores.len(), MAX_SCORES);
        assert_eq!(game.data.effects.len(), MAX_SCORES + 1);
    }

    #[test]
    fn a_credential_cannot_be_echoed_into_a_log_or_a_durable_record() {
        let manifest = GameManifest::new("test", "1")
            .with_capability(Capability::Results)
            .with_capability(Capability::Stats)
            .with_secret("signing");
        let mut game = MatchState::new(
            Budget::default(),
            &manifest,
            1,
            &Arc::default(),
            Some(Arc::new(Credential)),
        );
        game.data.round_active = true;
        game.data.roster.insert(
            1,
            Member {
                uuid: Uuid::from_u128(1),
                name: "Player".into(),
                joined: std::time::SystemTime::now(),
            },
        );
        let value = secrets::Host::read(&mut game, "signing".into()).unwrap();
        assert!(value == "synthetic");
        let line = format!("{}{value}", "x".repeat(game.budget.text_bytes - 1));
        host::Host::log(&mut game, line);
        assert_eq!(
            game.data.log.front().map(String::as_str),
            Some("[redacted]")
        );
        let result = results::RoundResult {
            winner: None,
            placements: Vec::new(),
            summary: format!("result {value}"),
        };
        assert!(matches!(
            results::Host::commit(&mut game, result),
            Err(HostError::InvalidArgument)
        ));
        assert!(matches!(
            stats::Host::add_stat(&mut game, 1, value, 1),
            Err(HostError::InvalidArgument)
        ));
        assert!(game.data.result.is_none());
        assert!(game.data.round_stats.is_empty());
    }

    /// A match in a running round with `players` handles counted from one.
    pub(super) fn state(players: u32) -> MatchState {
        let budget = Budget {
            calls_per_callback: u32::MAX,
            ..Budget::default()
        };
        let manifest = GameManifest::new("test", "1")
            .with_capability(Capability::Stats)
            .with_capability(Capability::Results);
        let mut state = MatchState::new(budget, &manifest, 1, &Arc::default(), None);
        for handle in 1..=players {
            state.data.roster.insert(
                handle,
                Member {
                    uuid: Uuid::from_u128(handle.into()),
                    name: format!("P{handle}"),
                    joined: std::time::SystemTime::now(),
                },
            );
        }
        state.data.round_active = true;
        state
    }

    #[test]
    fn a_round_refuses_more_statistics_than_one_record_may_hold() {
        let mut state = state(3);
        let per_player = MAX_ROUND_STATS / 2;
        for index in 0..MAX_ROUND_STATS {
            let player = if index < per_player { 1 } else { 2 };
            let added = stats::Host::add_stat(&mut state, player, format!("s{index}"), 1);
            assert!(added.is_ok(), "statistic {index}");
        }
        for player in [1, 3] {
            let refused = stats::Host::add_stat(&mut state, player, "extra".into(), 1);
            assert!(matches!(refused, Err(HostError::LimitExceeded)));
        }
        // A statistic the round already holds still counts, and the refused
        // one left no trace.
        let again = stats::Host::add_stat(&mut state, 1, "s0".into(), 1);
        assert!(matches!(again, Ok(2)));
        let held: usize = state
            .data
            .round_stats
            .values()
            .map(|s| s.changes.len())
            .sum();
        assert_eq!(held, MAX_ROUND_STATS);
        assert_eq!(state.data.stats.len(), MAX_ROUND_STATS);
    }

    #[test]
    fn result_contributions_stay_separate_across_roster_sessions() {
        let mut state = state(1);
        assert!(stats::Host::add_stat(&mut state, 1, "hits".into(), 5).is_ok());
        let member = state.data.roster.remove(&1).unwrap();
        state.data.roster.insert(2, member);
        assert!(stats::Host::add_stat(&mut state, 2, "hits".into(), 3).is_ok());
        assert_eq!(state.data.round_stats[&1].changes["hits"], 5);
        assert_eq!(state.data.round_stats[&2].changes["hits"], 3);
    }

    #[test]
    fn a_departed_name_must_identify_exactly_one_current_winner() {
        for count in 0..=2 {
            let mut game = state(count);
            game.data.departing.push("Blue".into());
            for member in game.data.roster.values_mut() {
                member.name = "BLUE".into();
            }
            let result = results::Host::commit(
                &mut game,
                results::RoundResult {
                    winner: Some("blue".into()),
                    summary: String::new(),
                    placements: Vec::new(),
                },
            );
            if count == 1 {
                assert!(result.is_ok());
                assert_eq!(
                    game.data.result.unwrap().winner_player,
                    Some(Uuid::from_u128(1))
                );
            } else {
                assert!(matches!(result, Err(HostError::InvalidHandle)));
                assert!(game.data.result.is_none());
            }
        }
    }

    #[test]
    fn winning_player_is_bound_by_the_roster_even_without_a_placement() {
        let mut state = state(2);
        let result = results::RoundResult {
            winner: Some("p2".into()),
            summary: String::new(),
            placements: Vec::new(),
        };
        assert!(results::Host::commit(&mut state, result).is_ok());
        assert_eq!(
            state.data.result.unwrap().winner_player,
            Some(Uuid::from_u128(2))
        );
    }

    #[test]
    fn a_new_round_dates_statistics_by_the_membership() {
        let mut state = state(1);
        let joined = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
        state.data.roster.get_mut(&1).unwrap().joined = joined;
        // An erasure accepted now must also cover the round that a reload
        // starts before the player's connection ends.
        state.data.discard_round();
        assert!(stats::Host::add_stat(&mut state, 1, "hits".into(), 1).is_ok());
        assert_eq!(state.data.round_stats[&1].since, joined);
    }

    #[test]
    fn a_restarted_round_keeps_nothing_of_the_discarded_one() {
        let mut state = state(1);
        assert!(stats::Host::add_stat(&mut state, 1, "hits".into(), 5).is_ok());
        let result = results::RoundResult {
            winner: Some("P1".into()),
            summary: String::new(),
            placements: Vec::new(),
        };
        assert!(results::Host::commit(&mut state, result).is_ok());
        assert!(state.data.result_at.is_some());
        state.data.discard_round();
        assert!(state.data.round_stats.is_empty());
        assert!(state.data.result.is_none());
        // Its time would date the next round before that round began.
        assert!(state.data.result_at.is_none());
        assert_eq!(state.data.roster.len(), 1);
    }

    #[test]
    fn a_result_refuses_more_places_than_one_record_may_hold() {
        let result = |places: usize| results::RoundResult {
            winner: None,
            placements: (1..)
                .take(places)
                .map(|player| results::Placement {
                    player,
                    rank: 1,
                    score: 0,
                })
                .collect(),
            summary: String::new(),
        };
        let mut state = state(257);
        let refused = results::Host::commit(&mut state, result(MAX_PLACEMENTS + 1));
        assert!(matches!(refused, Err(HostError::LimitExceeded)));
        assert!(state.data.result.is_none());
        assert!(results::Host::commit(&mut state, result(MAX_PLACEMENTS)).is_ok());
    }
}
