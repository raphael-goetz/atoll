//! Wasmtime component host for Atoll games and [network services](service).
//! Games run per match. A service runs once per invocation and retains no guest state.
//!
//! A [`GameHost`] validates and compiles game builds (a WebAssembly component
//! built against the `atoll:game@0.1` WIT world in `crates/atoll-game-sdk/wit`
//! plus a [`GameManifest`]) and keeps the active build of every game. Each
//! [`GameMatch`] owns one Wasmtime store and one component instance:
//!
//! - **Capabilities.** Each host capability is its own WIT interface. A build
//!   whose manifest requests, or whose component imports, a capability the
//!   [`HostPolicy`] does not permit is rejected before play, as is any import
//!   outside `atoll:game@0.1` and the WASI CLI, clock, I/O and random
//!   interfaces. Every host call checks the match's grant: a capability the
//!   manifest did not request answers `denied` and is recorded as a
//!   [`Refusal`]. Filesystem, environment, network and host stdio are closed.
//! - **Budgets.** Each callback gets a fixed amount of fuel. Linear memory and
//!   tables are capped by a store limiter. Host calls, effects, text and timers
//!   are bounded per callback or per match. A trap, exhausted fuel or a memory
//!   overrun ends only that match, with an [`EndReason`].
//! - **Effects.** Host calls never touch the engine. They validate handles
//!   against the match roster and queue typed [`Effect`]s, which the engine
//!   adapter applies at its next tick boundary.
//! - **Hot reload.** [`GameHost::activate`] stages a replacement build after a
//!   trial instantiation. New matches use it at once. A running match switches
//!   at its next round end if the new build's manifest allows
//!   [`ReloadPolicy::BetweenRounds`]; otherwise it finishes on its pinned build.
//!   A failed activation or swap keeps the previous build.
//! - **Progress.** Loadouts, statistics and results are validated host state.
//!   At each round end the host seals one [`RoundRecord`] and writes it to its
//!   [`ProgressSink`]; guests never reach storage.

mod game_match;
mod manifest;
mod policy;
mod progress;
pub mod service;
mod state;
#[cfg(feature = "testing")]
pub mod testing;

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use uuid::Uuid;
use wasmtime::{
    Config, Engine,
    component::{Component, HasSelf, Linker, Resource, types::ComponentItem},
};
use wasmtime_wasi::p2::DynPollable;

pub use atoll_types::play::{self, MatchInput, PlayerAction, Presentation, WorldView};
pub use game_match::{GameMatch, MAX_PENDING_ROUNDS, MatchStatus};
pub use manifest::{Capability, GameManifest, ReloadPolicy};
pub use policy::{Budget, HostPolicy};
pub use progress::{
    KitSlot, Loadout, MAX_PLACEMENTS, MAX_ROUND_STATS, Placement, ProgressSink, RoundRecord,
    RoundResult, StatSession,
};

use state::MatchState;

#[allow(missing_docs, unreachable_pub, clippy::all)]
mod bindings {
    wasmtime::component::bindgen!({
        path: "../atoll-game-sdk/wit",
        world: "game",
    });
}

/// Supported `atoll:game` package versions: `0.1.x`.
pub const WIT_VERSION: &str = "0.1";

/// WASI packages a guest may import. Rust's standard library on
/// `wasm32-wasip2` uses them; the host answers with closed, deterministic
/// implementations. Filesystem, sockets and HTTP are rejected.
const WASI_PACKAGES: [&str; 4] = ["wasi:cli/", "wasi:clocks/", "wasi:io/", "wasi:random/"];

/// How a round ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RoundOutcome {
    /// The game decided the round.
    Finished,
    /// The host or an operator stopped the round.
    Aborted,
}

impl From<bindings::atoll::game::types::RoundOutcome> for RoundOutcome {
    fn from(outcome: bindings::atoll::game::types::RoundOutcome) -> Self {
        match outcome {
            bindings::atoll::game::types::RoundOutcome::Finished => Self::Finished,
            bindings::atoll::game::types::RoundOutcome::Aborted => Self::Aborted,
        }
    }
}

impl From<RoundOutcome> for bindings::atoll::game::types::RoundOutcome {
    fn from(outcome: RoundOutcome) -> Self {
        match outcome {
            RoundOutcome::Finished => Self::Finished,
            RoundOutcome::Aborted => Self::Aborted,
        }
    }
}

/// A validated change requested by a match. Players are engine identities
/// resolved from match-scoped handles at call time.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// A match-local change to player state or combat policy.
    Player(PlayerAction),
    /// A viewer-scoped cue or an environmental change.
    Present(Presentation),
    /// Restore controls and world rules, allowing the last cues to run out.
    RoundEnded,
    /// Undo all changes for a departing player or the entire guest.
    Clear(Option<Uuid>),
    /// A system message to every player in the match.
    Broadcast {
        /// Message text.
        text: String,
    },
    /// A system message to one player of the match.
    Message {
        /// Recipient.
        player: Uuid,
        /// Message text.
        text: String,
    },
    /// Move a player of the match within its world.
    Teleport {
        /// Player to move.
        player: Uuid,
        /// Target position.
        to: [f64; 3],
    },
    /// Set a block in the match world.
    SetBlock {
        /// Block position.
        pos: [i32; 3],
        /// Vanilla block state ID.
        state: u16,
    },
    /// Replace a player's inventory with a kit.
    Equip {
        /// Player.
        player: Uuid,
        /// Kit identifier.
        kit: String,
        /// Filled slots in slot order; every other slot is cleared.
        slots: Vec<KitSlot>,
    },
    /// Show or remove an NPC or hologram of the release in the match world.
    Figure {
        /// Content ID as the game gave it.
        entry: String,
        /// Show it, or remove it.
        shown: bool,
    },
    /// A player's score for an objective changed.
    Score {
        /// Objective name.
        objective: String,
        /// Player.
        player: Uuid,
        /// New value.
        value: i32,
    },
}

impl Effect {
    /// Check every named subject and viewer before binding this effect to
    /// a connection. Global operations and teardown have no such target.
    pub fn targets_current(&self, current: impl Fn(Uuid) -> bool) -> bool {
        use crate::{PlayerAction as A, Presentation as P};
        match self {
            Effect::Message { player, .. }
            | Effect::Teleport { player, .. }
            | Effect::Equip { player, .. } => current(*player),
            Effect::Player(action) => match action {
                A::Side { player, .. }
                | A::RequireWeapon { player, .. }
                | A::Health { player, .. }
                | A::Heal { player, .. }
                | A::Hold { player, .. }
                | A::Push { player, .. }
                | A::Leap { player, .. }
                | A::Effect { player, .. }
                | A::Watch { player, .. }
                | A::Revive { player, .. }
                | A::Lock { player, .. }
                | A::Cooldown { player, .. } => current(*player),
                A::Hide { player, viewer, .. } => current(*player) && viewer.is_none_or(current),
                A::Glow { player, viewer, .. } => current(*player) && current(*viewer),
                A::Allow { .. } | A::Intercept { .. } => true,
            },
            Effect::Present(cue) => match cue {
                P::Prop { viewer, .. }
                | P::Play { viewer, .. }
                | P::Stop { viewer, .. }
                | P::Title { viewer, .. }
                | P::Picture { viewer, .. }
                | P::ActionBar { viewer, .. }
                | P::BossBar { viewer, .. }
                | P::Dust { viewer, .. } => viewer.is_none_or(current),
                P::Restrict(_) | P::Sky { .. } | P::Lightning { .. } => true,
            },
            Effect::Broadcast { .. }
            | Effect::SetBlock { .. }
            | Effect::Figure { .. }
            | Effect::Score { .. }
            | Effect::RoundEnded
            | Effect::Clear(_) => true,
        }
    }
}

/// A host call refused because the match was not granted its capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Refusal {
    /// Capability the guest called.
    pub capability: Capability,
    /// Match tick of the call.
    pub tick: u64,
}

/// Why a match stopped running guest code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EndReason {
    /// A callback used its whole fuel budget.
    FuelExhausted {
        /// Callback that ran out.
        callback: &'static str,
    },
    /// The instance tried to grow its memory beyond the budget.
    MemoryLimit {
        /// Callback that hit the limit.
        callback: &'static str,
        /// Budget in bytes.
        limit: usize,
    },
    /// The guest trapped, for example on a panic.
    Trap {
        /// Callback that trapped.
        callback: &'static str,
        /// Bounded diagnostic for in-process inspection only. It can contain
        /// guest input and is omitted from the displayed reason.
        message: String,
    },
    /// The host closed the match.
    Closed,
}

impl fmt::Display for EndReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FuelExhausted { callback } => {
                write!(f, "fuel budget exhausted in {callback}")
            }
            Self::MemoryLimit { callback, limit } => {
                write!(f, "memory limit of {limit} bytes exceeded in {callback}")
            }
            Self::Trap { callback, .. } => write!(f, "trap in {callback}"),
            Self::Closed => f.write_str("closed by the host"),
        }
    }
}

/// A game build was rejected before play.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The manifest is malformed.
    #[error("invalid manifest: {0}")]
    Manifest(&'static str),
    /// The bytes are not a valid component for this host.
    #[error("invalid component: {0}")]
    Component(String),
    /// The component imports an interface the host does not provide.
    #[error("unsupported import {0}")]
    UnsupportedImport(String),
    /// The component targets an `atoll:game` version this host does not support.
    #[error("unsupported atoll:game version in {0}")]
    UnsupportedVersion(String),
    /// The component imports filesystem, network or other ambient access.
    #[error("ambient access is not available: {0}")]
    AmbientAccess(String),
    /// The manifest requests, or the component imports, a capability this host does not permit.
    #[error("capability {0} is not permitted on this host")]
    NotPermitted(Capability),
    /// The trial instantiation failed or `match-created` rejected the probe match.
    #[error("trial start failed: {0}")]
    Trial(String),
}

/// A match could not start.
#[derive(Debug, thiserror::Error)]
pub enum MatchError {
    /// No build is active for this game.
    #[error("no active build for game {0}")]
    UnknownGame(String),
    /// The instance could not be created.
    #[error("instantiation failed: {0}")]
    Instantiate(String),
    /// `match-created` trapped or ran out of budget.
    #[error("match failed to start: {0}")]
    Ended(EndReason),
    /// `match-created` returned an error.
    #[error("game rejected the match: {0}")]
    Rejected(String),
}

/// A validated and compiled game build.
pub struct GameBuild {
    ungranted: Vec<Capability>,
    block_states: Option<fn(&str) -> Option<u16>>,
    manifest: GameManifest,
    digest: blake3::Hash,
    pre: bindings::GamePre<MatchState>,
}

impl GameBuild {
    /// Imports that will answer Denied. Older guests can deliberately probe
    /// optional interfaces, so surface these at push without changing grants.
    pub fn ungranted_imports(&self) -> &[Capability] {
        &self.ungranted
    }

    /// The manifest the build was loaded with.
    pub fn manifest(&self) -> &GameManifest {
        &self.manifest
    }

    /// BLAKE3 digest of the component bytes, as lowercase hex.
    pub fn digest(&self) -> String {
        self.digest.to_hex().to_string()
    }

    fn same(&self, other: &Self) -> bool {
        self.digest == other.digest && self.manifest == other.manifest
    }
}

impl fmt::Debug for GameBuild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GameBuild")
            .field("game", &self.manifest.game)
            .field("version", &self.manifest.version)
            .field("digest", &self.digest())
            .finish()
    }
}

/// Active builds by game, shared with every match for safe-point reloads.
#[derive(Default)]
pub(crate) struct Builds {
    active: Mutex<BTreeMap<String, Arc<GameBuild>>>,
    recent: progress::RecentStats,
}

impl Builds {
    pub(crate) fn active(&self, game: &str) -> Option<Arc<GameBuild>> {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(game)
            .cloned()
    }
}

/// The immutable credentials delivered to this server generation.
/// The host checks a game's grants before consulting this source.
pub trait SecretSource: Send + Sync {
    /// Borrow a credential for a host call. Never log the result.
    fn expose(&self, name: &str) -> Option<&str>;
}

/// One per server process: the Wasmtime engine, linker, policy and active builds.
pub struct GameHost {
    block_states: Option<fn(&str) -> Option<u16>>,
    engine: Engine,
    linker: Linker<MatchState>,
    policy: HostPolicy,
    builds: Arc<Builds>,
    retired: Mutex<BTreeMap<String, Arc<GameBuild>>>,
    progress: Option<Arc<dyn ProgressSink>>,
    secrets: Option<Arc<dyn SecretSource>>,
}

/// A compiled, trial-started component. Staging needs no lock on a running
/// match. Dropping this value leaves the active build unchanged.
pub struct StagedBuild<'a> {
    host: &'a GameHost,
    build: Arc<GameBuild>,
}

impl StagedBuild<'_> {
    /// Activate for new matches. If requested, first restart the named match's
    /// guest on the candidate and replay its roster. Any failure leaves both
    /// the running guest and the default for new matches unchanged.
    pub fn activate(
        self,
        running: Option<&mut GameMatch>,
    ) -> Result<(Arc<GameBuild>, Option<Arc<GameBuild>>), BuildError> {
        if let Some(game) = running {
            game.restart(&self.host.builds, &self.build)?;
        }
        Ok(self.host.publish(self.build))
    }
}

/// End a match that waits. A waiting callback uses no fuel, so it would hold
/// the server for as long as it likes. The clocks of a match move with ticks,
/// so nothing it could wait for happens during a callback.
fn refuse_waiting(linker: &mut Linker<MatchState>) -> wasmtime::Result<()> {
    const WAITING: &str = "a callback must not sleep or wait";
    linker.allow_shadowing(true);
    let mut poll = linker.instance("wasi:io/poll@0.2.12")?;
    poll.func_wrap(
        "poll",
        |_, (_,): (Vec<Resource<DynPollable>>,)| -> wasmtime::Result<(Vec<u32>,)> {
            Err(wasmtime::Error::msg(WAITING))
        },
    )?;
    poll.func_wrap(
        "[method]pollable.block",
        |_, (_,): (Resource<DynPollable>,)| -> wasmtime::Result<()> {
            Err(wasmtime::Error::msg(WAITING))
        },
    )?;
    linker.allow_shadowing(false);
    Ok(())
}

impl GameHost {
    /// Create a host with this policy.
    pub fn new(policy: HostPolicy) -> Result<Self, BuildError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(true);
        config.max_wasm_stack(512 << 10);
        let engine = Engine::new(&config).map_err(|error| component_error(&error))?;
        let mut linker = Linker::new(&engine);
        bindings::Game::add_to_linker::<MatchState, HasSelf<MatchState>>(&mut linker, |state| {
            state
        })
        .map_err(|error| component_error(&error))?;
        // Validation rejects filesystem and socket imports before a component
        // reaches this linker. The context also grants neither.
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .and_then(|()| refuse_waiting(&mut linker))
            .map_err(|error| component_error(&error))?;
        Ok(Self {
            block_states: None,
            engine,
            linker,
            policy,
            builds: Arc::default(),
            retired: Mutex::default(),
            progress: None,
            secrets: None,
        })
    }

    /// Resolve vanilla state names even during the activation probe, before
    /// the first sample of a real or simulated world is available.
    pub fn with_block_states(mut self, resolve: fn(&str) -> Option<u16>) -> Self {
        self.block_states = Some(resolve);
        self
    }

    /// Make the template's credentials available to games that request them.
    /// Offline hosts and probes grant no names by default.
    pub fn with_secrets(mut self, secrets: Arc<dyn SecretSource>) -> Self {
        if self.policy.permitted.contains(&Capability::Secrets) {
            self.secrets = Some(secrets);
        }
        self
    }

    /// Write sealed rounds of every match created from now on to `sink`.
    /// Without a sink, records wait in each match's outbox
    /// ([`GameMatch::unsettled`]).
    pub fn with_progress(mut self, sink: Arc<dyn ProgressSink>) -> Self {
        self.progress = Some(sink);
        self
    }

    /// The policy this host enforces.
    pub fn policy(&self) -> &HostPolicy {
        &self.policy
    }

    /// Validate and compile a build without activating it.
    pub fn load(&self, manifest: GameManifest, bytes: &[u8]) -> Result<Arc<GameBuild>, BuildError> {
        manifest.check().map_err(BuildError::Manifest)?;
        if let Some(capability) = manifest
            .capabilities
            .iter()
            .find(|capability| !self.policy.permitted.contains(capability))
        {
            return Err(BuildError::NotPermitted(*capability));
        }
        let component =
            Component::new(&self.engine, bytes).map_err(|error| component_error(&error))?;
        let ungranted = self.check_imports(&component, &manifest)?;
        let pre = self
            .linker
            .instantiate_pre(&component)
            .and_then(bindings::GamePre::new)
            .map_err(|error| component_error(&error))?;
        Ok(Arc::new(GameBuild {
            ungranted,
            block_states: self.block_states,
            manifest,
            digest: blake3::hash(bytes),
            pre,
        }))
    }

    fn check_imports(
        &self,
        component: &Component,
        manifest: &GameManifest,
    ) -> Result<Vec<Capability>, BuildError> {
        let mut ungranted = Vec::new();
        let ty = component.component_type();
        for (name, item) in ty.imports(&self.engine) {
            if let Some(rest) = name.strip_prefix("atoll:game/") {
                let (interface, version) = rest.split_once('@').unwrap_or((rest, ""));
                if version.split('.').take(2).collect::<Vec<_>>() != ["0", "1"] {
                    return Err(BuildError::UnsupportedVersion(name.to_owned()));
                }
                if let Some(capability) = Capability::from_interface(interface) {
                    if !self.policy.permitted.contains(&capability) {
                        return Err(BuildError::NotPermitted(capability));
                    }
                    if !manifest.capabilities.contains(&capability)
                        && !ungranted.contains(&capability)
                    {
                        ungranted.push(capability);
                    }
                } else if !matches!(interface, "types" | "host") {
                    return Err(BuildError::UnsupportedImport(name.to_owned()));
                }
            } else if name.starts_with("wasi:") {
                if !WASI_PACKAGES
                    .iter()
                    .any(|package| name.starts_with(package))
                {
                    return Err(BuildError::AmbientAccess(name.to_owned()));
                }
            } else {
                return Err(BuildError::UnsupportedImport(name.to_owned()));
            }
            if !matches!(item.ty, ComponentItem::ComponentInstance(_)) {
                return Err(BuildError::UnsupportedImport(name.to_owned()));
            }
        }
        Ok(ungranted)
    }

    /// Validate, compile and trial-start a build, then make it the active build
    /// of its game. Returns the build it replaced. On any failure the previous
    /// build stays active.
    pub fn activate(
        &self,
        manifest: GameManifest,
        bytes: &[u8],
    ) -> Result<(Arc<GameBuild>, Option<Arc<GameBuild>>), BuildError> {
        let build = self.load(manifest, bytes)?;
        GameMatch::trial(&build, &self.policy.budget, self.secrets.clone())
            .map_err(BuildError::Trial)?;
        Ok(self.publish(build))
    }

    /// Validate a development replacement with a join, a tick and a complete
    /// round. Neither its effects nor its results reach a real match. The
    /// probe reads the same granted credentials as a match on this server.
    pub fn stage_reload(
        &self,
        mut manifest: GameManifest,
        bytes: &[u8],
    ) -> Result<StagedBuild<'_>, BuildError> {
        // A development reload only changes an existing match on explicit
        // request, regardless of the component's usual rollout policy.
        manifest.reload = ReloadPolicy::NextMatch;
        let build = self.load(manifest, bytes)?;
        let mut probe = GameMatch::start(
            0,
            0,
            Arc::clone(&build),
            Arc::default(),
            self.policy.budget,
            None,
            self.secrets.clone(),
        )
        .map_err(|error| BuildError::Trial(error.to_string()))?;
        probe.player_joined(Uuid::from_u128(1), "Trial");
        probe.start_round();
        probe.tick();
        probe.end_round(RoundOutcome::Finished);
        if let MatchStatus::Ended(reason) = probe.status() {
            return Err(BuildError::Trial(reason.to_string()));
        }
        Ok(StagedBuild { host: self, build })
    }

    fn publish(&self, build: Arc<GameBuild>) -> (Arc<GameBuild>, Option<Arc<GameBuild>>) {
        let previous = self
            .builds
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(build.manifest.game.clone(), Arc::clone(&build));
        if let Some(previous) = &previous {
            // A replaced build stays assignable by digest. Keep at most 16.
            let mut retired = self.retired.lock().unwrap_or_else(PoisonError::into_inner);
            if retired.len() >= 16
                && let Some(evicted) = retired.keys().next().cloned()
            {
                retired.remove(&evicted);
            }
            retired.insert(previous.digest(), Arc::clone(previous));
        }
        tracing::info!(
            game = %build.manifest.game,
            version = %build.manifest.version,
            digest = %build.digest(),
            "game build activated"
        );
        (build, previous)
    }

    /// The active build of a game.
    pub fn active(&self, game: &str) -> Option<Arc<GameBuild>> {
        self.builds.active(game)
    }

    /// Start a match on the active build of `game`.
    pub fn create_match(&self, id: u32, seed: u64, game: &str) -> Result<GameMatch, MatchError> {
        let build = self
            .builds
            .active(game)
            .ok_or_else(|| MatchError::UnknownGame(game.to_owned()))?;
        self.create_match_on(id, seed, build)
    }

    /// Start a match on a specific build, for example one assigned by digest.
    pub fn create_match_on(
        &self,
        id: u32,
        seed: u64,
        build: Arc<GameBuild>,
    ) -> Result<GameMatch, MatchError> {
        GameMatch::start(
            id,
            seed,
            build,
            Arc::clone(&self.builds),
            self.policy.budget,
            self.progress.clone(),
            self.secrets.clone(),
        )
    }

    /// An activated build by component digest, current or replaced.
    pub fn find(&self, digest: &str) -> Option<Arc<GameBuild>> {
        self.builds
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .find(|build| build.digest() == digest)
            .cloned()
            .or_else(|| {
                self.retired
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(digest)
                    .cloned()
            })
    }
}

fn component_error(error: &wasmtime::Error) -> BuildError {
    BuildError::Component(bounded(&format!("{error:#}")))
}

const DIAGNOSTIC_BYTES: usize = 240;

/// Keep diagnostics short: they can reach reports and logs.
pub(crate) fn bounded(text: &str) -> String {
    let mut end = text.len().min(DIAGNOSTIC_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
