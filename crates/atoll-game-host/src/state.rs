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
use wasmtime::{ResourceLimiter, component::ResourceTable};
use wasmtime_wasi::{
    HostMonotonicClock, HostWallClock, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
};

use crate::{
    Budget, Capability, Effect, Refusal, RoundOutcome,
    bindings::atoll::game::{
        blocks, host, messages, scores, teleport, timers,
        types::{self, BlockPos, HostError, Vec3},
    },
};

/// Length of one match tick on the guest's clocks.
const TICK: Duration = Duration::from_millis(50);

/// Guest clocks that only advance with match ticks, so runs are repeatable.
#[derive(Clone)]
struct MatchClock(Arc<AtomicU64>);

impl HostWallClock for MatchClock {
    fn resolution(&self) -> Duration {
        TICK
    }

    fn now(&self) -> Duration {
        TICK.saturating_mul(u32::try_from(self.0.load(Ordering::Relaxed)).unwrap_or(u32::MAX))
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
}

/// State owned by the match rather than by one instance. A hot reload moves it
/// to the replacement instance.
#[derive(Default)]
pub(crate) struct MatchData {
    pub(crate) roster: BTreeMap<u32, Member>,
    pub(crate) next_handle: u32,
    pub(crate) tick: u64,
    pub(crate) round_active: bool,
    /// Due tick and insertion order, then timer ID and tag.
    pub(crate) timers: BTreeMap<(u64, u32), (u32, u32)>,
    pub(crate) next_timer: u32,
    pub(crate) scores: BTreeMap<(String, Uuid), i32>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) refusals: Vec<Refusal>,
    pub(crate) log: VecDeque<String>,
    pub(crate) finish: Option<RoundOutcome>,
}

impl MatchData {
    pub(crate) fn handle(&self, uuid: Uuid) -> Option<u32> {
        self.roster
            .iter()
            .find(|(_, member)| member.uuid == uuid)
            .map(|(handle, _)| *handle)
    }
}

/// Data of one store: one instance of one build serving one match.
pub(crate) struct MatchState {
    wasi: WasiCtx,
    table: ResourceTable,
    pub(crate) budget: Budget,
    pub(crate) granted: BTreeSet<Capability>,
    pub(crate) data: MatchData,
    calls: u32,
    effects: usize,
    /// The limiter refused a memory growth. A trap that follows is a memory overrun.
    pub(crate) memory_exceeded: bool,
}

impl MatchState {
    pub(crate) fn new(
        budget: Budget,
        granted: BTreeSet<Capability>,
        seed: u64,
        clock: &Arc<AtomicU64>,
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
            wasi,
            table: ResourceTable::new(),
            budget,
            granted,
            data: MatchData::default(),
            calls: 0,
            effects: 0,
            memory_exceeded: false,
        }
    }

    /// Reset the per-callback counters.
    pub(crate) fn begin_callback(&mut self) {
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
            if self.data.refusals.len() < 1024 {
                self.data.refusals.push(Refusal {
                    capability,
                    tick: self.data.tick,
                });
            }
            tracing::debug!(%capability, "game call refused");
            return Err(HostError::Denied);
        }
        Ok(())
    }

    fn effect(&mut self, effect: Effect) -> Result<(), HostError> {
        if self.effects >= self.budget.effects_per_callback {
            return Err(HostError::LimitExceeded);
        }
        self.effects += 1;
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
        if text.len() > self.budget.text_bytes || text.chars().any(char::is_control) {
            return Err(HostError::InvalidArgument);
        }
        Ok(text)
    }

    pub(crate) fn push_log(&mut self, line: String) {
        let limit = self.budget.text_bytes;
        let mut line = line;
        if line.len() > limit {
            let mut end = limit;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
        }
        if self.data.log.len() >= self.budget.log_lines {
            self.data.log.pop_front();
        }
        self.data.log.push_back(line);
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

impl host::Host for MatchState {
    fn finish_round(&mut self, outcome: types::RoundOutcome) -> Result<(), HostError> {
        self.call(None)?;
        if !self.data.round_active {
            return Err(HostError::InvalidArgument);
        }
        self.data.finish = Some(outcome.into());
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

impl scores::Host for MatchState {
    fn set_score(&mut self, objective: String, player: u32, value: i32) -> Result<(), HostError> {
        self.call(Some(Capability::Scores))?;
        let player = self.member(player)?;
        if objective.is_empty()
            || objective.len() > 16
            || !objective
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(HostError::InvalidArgument);
        }
        self.data.scores.insert((objective.clone(), player), value);
        self.effect(Effect::Score {
            objective,
            player,
            value,
        })
    }
}
