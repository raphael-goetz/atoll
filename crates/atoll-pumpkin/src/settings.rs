//! Acknowledgement of applied configuration, excluding paths, addresses and secrets.

use std::{
    collections::BTreeSet,
    num::{NonZeroU16, NonZeroU64},
    sync::{Arc, Mutex, PoisonError},
};

use serde::Serialize;

use crate::{
    Distro, EngineConfig, EngineError, ExecutorBudget, MissingChunkPolicy, RunningEngine,
    StorageMode, SubsystemCapabilities, WorldKind, compiled_capabilities,
};

/// An immutable part of the current deployment that a requested revision would change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartReason {
    /// Listener or authentication settings.
    Listener,
    /// Storage provider, location, persistence policy or terrain.
    Storage,
    /// Generated data pin.
    Registry,
    /// Selected profile or immutable subsystem flags.
    Features,
    /// Worker pools, queue sizing or other startup settings.
    Startup,
}

/// Effective distro settings. No credentials, filesystem paths or network addresses.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SettingsReport {
    /// Selected built-in, if any.
    pub distro: Option<Distro>,
    /// Spawn, border and time for a static lobby.
    pub lobby: Option<crate::LobbyConfig>,
    /// Match slots for an arena.
    pub arena: Option<crate::ArenaConfig>,
    /// Built-in defaults version, independent of the operator's revision.
    pub profile_version: Option<u32>,
    /// Last successfully applied revision.
    pub revision: NonZeroU64,
    /// First simulation tick using that revision.
    pub applied_tick: u64,
    /// Reasons the candidate was declined. All values above and below remain current.
    pub restart_required: Vec<RestartReason>,
    /// Available in this binary.
    pub compiled: BTreeSet<&'static str>,
    /// Effective capability identifiers sent to the node.
    pub enabled: BTreeSet<&'static str>,
    /// Limits applied to the live worlds.
    pub capabilities: SubsystemCapabilities,
    /// Save and restore players and advancements.
    pub player_data: bool,
    /// World persistence provider.
    pub storage: StorageMode,
    /// Whether a published source supplies the initial data.
    pub has_source: bool,
    /// Normal and explicit terrain request policy.
    pub missing_chunks: MissingChunkPolicy,
    /// Requested preset for newly initialized terrain.
    pub world: WorldKind,
    /// Game mode for new players.
    pub default_game_mode: &'static str,
    /// Generated vanilla data version.
    pub registry_version: i32,
    /// Maximum chunk view radius.
    pub view_distance: u8,
    /// Applied simulation radius.
    pub simulation_distance: u8,
    /// Worker counts across all dimensions.
    pub workers: ExecutorBudget,
    /// Capacity of the host command queue.
    pub command_capacity: NonZeroU16,
    /// Advertised connection limit.
    pub max_players: u32,
    /// Authenticate direct logins with the account service.
    pub direct_authentication: bool,
    /// Time allowed for players to leave during shutdown.
    pub drain_grace_seconds: u32,
    /// Whether seasonal chat randomization is permitted.
    pub april_fools: bool,
}

pub(crate) struct Applied {
    config: EngineConfig,
    tick: u64,
}

impl Applied {
    pub(crate) fn new(config: EngineConfig) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self { config, tick: 1 }))
    }

    fn report(&self, restart_required: Vec<RestartReason>) -> SettingsReport {
        let c = &self.config;
        SettingsReport {
            distro: c.distro,
            lobby: c.lobby,
            arena: c.arena,
            profile_version: c.distro.map(|_| Distro::VERSION),
            revision: c.revision,
            applied_tick: self.tick,
            restart_required,
            compiled: compiled_capabilities(),
            enabled: c.enabled_capabilities(),
            capabilities: c.capabilities,
            player_data: c.player_data,
            storage: c.storage.mode,
            has_source: c.storage.source.is_some(),
            missing_chunks: c.storage.missing_chunks,
            world: c.world,
            default_game_mode: c.default_game_mode().name(),
            registry_version: c.registry_version,
            view_distance: c.view_distance,
            simulation_distance: c.simulation_distance,
            workers: c.workers,
            command_capacity: c.command_capacity,
            max_players: c.max_players,
            direct_authentication: c.online_mode && c.forwarding.is_none(),
            drain_grace_seconds: c.drain_grace_seconds,
            april_fools: c.april_fools,
        }
    }
}

impl EngineConfig {
    fn restart_reasons(&self, new: &Self) -> Vec<RestartReason> {
        let mut reasons = Vec::new();
        if self.bind_address != new.bind_address
            || self.port != new.port
            || self.forwarding != new.forwarding
            || self.online_mode != new.online_mode
        {
            reasons.push(RestartReason::Listener);
        }
        if self.storage != new.storage
            || self.data_dir != new.data_dir
            || self.player_data != new.player_data
            || self.world != new.world
            || self.capabilities.chunk_saving != new.capabilities.chunk_saving
        {
            reasons.push(RestartReason::Storage);
        }
        if self.registry_version != new.registry_version {
            reasons.push(RestartReason::Registry);
        }
        if self.distro != new.distro || self.capabilities != new.capabilities {
            reasons.push(RestartReason::Features);
        }
        if self.workers != new.workers
            || self.chat != new.chat
            || self.lobby != new.lobby
            || self.arena != new.arena
            || self.view_distance != new.view_distance
            || self.command_capacity != new.command_capacity
            || self.max_players != new.max_players
            || self.drain_grace_seconds != new.drain_grace_seconds
            || self.motd != new.motd
            || self.april_fools != new.april_fools
        {
            reasons.push(RestartReason::Startup);
        }
        reasons
    }
}

impl RunningEngine {
    /// Read the last successful acknowledgement.
    pub fn effective_settings(&self) -> SettingsReport {
        self.applied
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .report(Vec::new())
    }

    /// Apply a complete, newer revision at the start of one tick. A restart-only
    /// change declines the entire candidate, including any live settings in it.
    pub async fn apply_settings(
        &self,
        mut desired: EngineConfig,
    ) -> Result<SettingsReport, EngineError> {
        desired.normalize_legacy();
        {
            let current = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
            let reasons = current.config.restart_reasons(&desired);
            if !reasons.is_empty() {
                return Ok(current.report(reasons));
            }
        }
        desired.validate()?;
        let server = Arc::clone(&self.server);
        let applied = Arc::clone(&self.applied);
        let receipt = self.commands().try_enqueue(move |ctx| {
            let mut state = applied.lock().unwrap_or_else(PoisonError::into_inner);
            // Compare on the ticker so concurrent producers cannot roll a newer revision back.
            if desired.revision <= state.config.revision {
                return Err(EngineError::InvalidConfig(
                    "settings revision must increase",
                ));
            }
            server.set_simulation_distance(desired.simulation_distance);
            state.config = desired;
            state.tick = ctx.tick;
            Ok(state.report(Vec::new()))
        })?;
        receipt.wait().await?.1
    }

    /// Time between checkpoints of the running world. `None` when it keeps no
    /// changes, or takes a checkpoint only at shutdown.
    pub fn checkpoint_interval(&self) -> Option<std::time::Duration> {
        let applied = self.applied.lock().unwrap_or_else(PoisonError::into_inner);
        let config = &applied.config;
        config
            .capabilities
            .chunk_saving
            .then(|| config.storage.checkpoint_interval())
            .flatten()
    }

    /// Number of chunks inside player simulation areas and forced tickets.
    pub fn active_chunks(&self) -> usize {
        self.server
            .worlds
            .load()
            .iter()
            .map(|world| {
                world
                    .active_chunks
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .len()
            })
            .sum()
    }
}
