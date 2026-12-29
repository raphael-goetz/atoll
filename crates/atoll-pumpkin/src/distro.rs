//! Versioned defaults and capability checks shared by the host and the node adapter.

use std::{collections::BTreeSet, num::NonZeroUsize, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{
    EngineConfig, EngineError, ExecutorBudget, MissingChunkPolicy, StorageConfig, StorageMode,
    SubsystemCapabilities, WorldKind,
};

/// Named profile supplying defaults before explicit overrides.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Distro {
    /// Static hub with immutable terrain.
    Lobby,
    /// Disposable match world.
    Arena,
    /// Persistent creative editing.
    Build,
    /// Persistent simulation.
    Survival,
    /// Creative sandbox with every supported subsystem.
    Dev,
}

impl FromStr for Distro {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "lobby" => Ok(Self::Lobby),
            "arena" => Ok(Self::Arena),
            "build" => Ok(Self::Build),
            "survival" => Ok(Self::Survival),
            "dev" => Ok(Self::Dev),
            _ => Err("expected lobby, arena, build, survival or dev"),
        }
    }
}

impl Distro {
    /// Revision of the built-in defaults, independent of the operator's settings revision.
    pub const VERSION: u32 = 1;

    /// Construct the complete profile, even when the binary lacks a requested feature.
    /// Validation must reject that case rather than silently weakening a profile.
    pub fn settings(self) -> EngineConfig {
        let persistent = matches!(self, Self::Build | Self::Survival | Self::Dev);
        let simulation = matches!(self, Self::Survival | Self::Dev);
        let (view_distance, simulation_distance) = match self {
            Self::Lobby => (6, 3),
            Self::Arena | Self::Dev => (6, 4),
            Self::Build => (10, 4),
            Self::Survival => (8, 6),
        };
        let two = NonZeroUsize::MIN.saturating_add(1);
        EngineConfig {
            distro: Some(self),
            lobby: (self == Self::Lobby).then(crate::LobbyConfig::default),
            arena: (self == Self::Arena).then(crate::ArenaConfig::default),
            world: match self {
                Self::Lobby | Self::Arena => WorldKind::Void,
                Self::Build | Self::Dev => WorldKind::Flat,
                Self::Survival => WorldKind::Normal,
            },
            storage: StorageConfig {
                mode: if persistent {
                    StorageMode::Writable
                } else {
                    StorageMode::ReadOnly
                },
                missing_chunks: if persistent {
                    MissingChunkPolicy::Generate
                } else {
                    MissingChunkPolicy::Empty
                },
                ..Default::default()
            },
            view_distance,
            simulation_distance,
            workers: ExecutorBudget {
                simulation: if self == Self::Survival {
                    two
                } else {
                    NonZeroUsize::MIN
                },
                compute: if matches!(self, Self::Build | Self::Survival) {
                    two
                } else {
                    NonZeroUsize::MIN
                },
                generation: match self {
                    Self::Build | Self::Survival => 2,
                    Self::Dev => 1,
                    _ => 0,
                },
                chunk_io: NonZeroUsize::MIN,
            },
            player_data: persistent,
            capabilities: SubsystemCapabilities {
                chunk_saving: persistent,
                daylight_cycle: simulation,
                weather_cycle: simulation,
                mob_ai: simulation,
                natural_spawning: simulation,
                redstone: simulation,
                block_ticks: simulation,
                fluids: simulation,
                dynamic_light: persistent,
                commands: persistent,
            },
            ..Default::default()
        }
    }
}

impl EngineConfig {
    /// Validate profile and artifact compatibility without opening any files or sockets.
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.data_dir.as_os_str().is_empty() {
            return Err(EngineError::InvalidConfig(
                "specify a writable data directory",
            ));
        }
        self.checked_distances()?;
        self.storage.validate()?;
        if self.registry_version != pumpkin_core::entity::player::DATA_VERSION {
            return Err(EngineError::InvalidConfig(
                "registry_version does not match the compiled data version",
            ));
        }
        let generation = self.storage.missing_chunks == MissingChunkPolicy::Generate;
        if generation != (self.workers.generation > 0) {
            return Err(EngineError::InvalidConfig(
                "workers.generation must be positive for missing_chunks = 'generate' and zero otherwise",
            ));
        }
        if self.storage.mode == StorageMode::ReadOnly
            && (self.capabilities.chunk_saving || self.player_data)
        {
            return Err(EngineError::InvalidConfig(
                "read-only storage requires chunk_saving = false and player_data = false",
            ));
        }
        if self.storage.convert && !self.capabilities.chunk_saving {
            return Err(EngineError::InvalidConfig(
                "conversion requires chunk_saving",
            ));
        }
        // Uniform light replaces real section values in memory. Persisting them
        // would make a later dynamic server trust incorrect lighting data.
        if self.capabilities.chunk_saving && !self.capabilities.dynamic_light {
            return Err(EngineError::InvalidConfig(
                "chunk_saving requires dynamic_light",
            ));
        }
        if self.capabilities.redstone && !self.capabilities.block_ticks {
            return Err(EngineError::InvalidConfig("redstone requires block_ticks"));
        }
        self.require_compiled(&compiled_capabilities())?;
        if let Some(arena) = &self.arena {
            arena.validate()?;
            // Match worlds are discarded on reset. Nothing in them may be saved.
            if self.lobby.is_some()
                || self.storage.mode != StorageMode::ReadOnly
                || self.capabilities.chunk_saving
            {
                return Err(EngineError::InvalidConfig(
                    "arena matches require read-only storage without chunk saving",
                ));
            }
        }
        self.validate_lobby()
    }

    fn require_compiled(&self, compiled: &BTreeSet<&str>) -> Result<(), EngineError> {
        let mut missing = self.enabled_capabilities();
        missing.retain(|name| !compiled.contains(name));
        if self.storage.mode != StorageMode::ReadOnly && !compiled.contains("saving") {
            missing.insert("saving");
        }
        if missing.is_empty() {
            return Ok(());
        }
        let mut message = missing.iter().copied().collect::<Vec<_>>().join(", ");
        if missing.contains("dynamic_light") {
            message.push_str(". For map lighting, use a server built with dynamic-light support");
        }
        Err(EngineError::UnavailableCapabilities(message))
    }

    /// Capabilities actually enabled for this assignment, using manifest identifiers.
    pub fn enabled_capabilities(&self) -> BTreeSet<&'static str> {
        self.capabilities.names(
            self.storage.missing_chunks == MissingChunkPolicy::Generate,
            self.player_data,
            self.forwarding.is_some(),
        )
    }

    /// Resolve implicit storage limits in legacy configurations without a named distro.
    /// Named profiles are left intact so validation can reject conflicting overrides.
    pub fn normalize_legacy(&mut self) {
        if self.distro.is_none() {
            if self.storage.mode == StorageMode::ReadOnly {
                self.capabilities.chunk_saving = false;
                self.player_data = false;
            }
            if self.storage.missing_chunks != MissingChunkPolicy::Generate {
                self.workers.generation = 0;
            }
        }
    }
}

/// Upper bound on assignable capabilities for this artifact.
pub fn compiled_capabilities() -> BTreeSet<&'static str> {
    SubsystemCapabilities::default().names(
        cfg!(feature = "worldgen"),
        cfg!(feature = "world-write"),
        true,
    )
}

impl SubsystemCapabilities {
    fn names(self, generation: bool, player_data: bool, velocity: bool) -> BTreeSet<&'static str> {
        let mut names = BTreeSet::from(["java", "inventories", "interactions", "displays"]);
        for (enabled, name) in [
            (self.chunk_saving, "saving"),
            (self.daylight_cycle, "daylight_cycle"),
            (self.weather_cycle, "weather_cycle"),
            (self.mob_ai, "mob_ai"),
            (self.natural_spawning, "natural_spawning"),
            (self.redstone, "redstone"),
            (self.block_ticks, "block_ticks"),
            (self.fluids, "fluids"),
            (self.dynamic_light, "dynamic_light"),
            (self.commands, "commands"),
            (generation, "generation"),
            (player_data, "player_data"),
            (velocity, "velocity"),
        ] {
            if enabled {
                names.insert(name);
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_artifact_without_lighting_refuses_the_match_before_binding() {
        let mut settings = Distro::Arena.settings();
        let mut compiled = compiled_capabilities();
        compiled.remove("dynamic_light");
        assert!(settings.require_compiled(&compiled).is_ok());
        settings.capabilities.dynamic_light = true;
        let error = settings.require_compiled(&compiled).unwrap_err();
        assert!(error.to_string().contains("For map lighting, use a server"));
    }

    #[test]
    fn static_light_cannot_replace_persisted_light() {
        let mut settings = Distro::Build.settings();
        settings.capabilities.dynamic_light = false;
        assert!(matches!(
            settings.validate(),
            Err(EngineError::InvalidConfig(
                "chunk_saving requires dynamic_light"
            ))
        ));
    }
}
