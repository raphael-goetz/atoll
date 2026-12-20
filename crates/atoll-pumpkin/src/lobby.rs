//! Static overworld policy. A new snapshot or spawn requires a new instance.

use pumpkin_util::math::position::BlockPos;
use pumpkin_world::level::StaticWorld;
use serde::{Deserialize, Serialize};

use crate::{Distro, EngineConfig, EngineError, MissingChunkPolicy, RunningEngine, StorageMode};

/// Parameters of a fixed adventure lobby.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LobbyConfig {
    /// Block containing the player's feet. X and Z are centered on that block.
    pub spawn: [i32; 3],
    /// Width of the square border centered at spawn, in blocks.
    pub border_diameter: u32,
    /// Fixed overworld clock in ticks, 0 to 23999.
    pub time: u32,
}

impl Default for LobbyConfig {
    fn default() -> Self {
        Self {
            spawn: [0, 64, 0],
            border_diameter: 512,
            time: 6000,
        }
    }
}

impl LobbyConfig {
    pub(crate) fn for_level(self) -> StaticWorld {
        StaticWorld {
            spawn: self.spawn,
            border_diameter: self.border_diameter,
            time: self.time,
        }
    }
}

impl EngineConfig {
    pub(crate) fn validate_lobby(&self) -> Result<(), EngineError> {
        if self.distro != Some(Distro::Lobby) {
            return if self.lobby.is_some() {
                Err(EngineError::InvalidConfig(
                    "server.lobby requires the lobby distro",
                ))
            } else {
                Ok(())
            };
        }
        let lobby = self
            .lobby
            .ok_or(EngineError::InvalidConfig("missing lobby settings"))?;
        if self.storage.mode != StorageMode::ReadOnly
            || self.storage.missing_chunks == MissingChunkPolicy::Generate
            || self.player_data
            || self.capabilities != Distro::Lobby.settings().capabilities
        {
            return Err(EngineError::InvalidConfig(
                "lobby requires read-only storage, no generation or player data, locked time and weather, and all simulation and command capabilities off",
            ));
        }
        let [x, y, z] = lobby.spawn;
        let edge = |coord: i32| (2 * i64::from(coord) + 1).abs() + i64::from(lobby.border_diameter);
        if !(-64..=318).contains(&y)
            || lobby.border_diameter < 2
            || edge(x).max(edge(z)) > 2 * 29_999_984
        {
            return Err(EngineError::InvalidConfig(
                "lobby spawn or border outside overworld bounds",
            ));
        }
        if lobby.time >= 24_000 {
            return Err(EngineError::InvalidConfig(
                "lobby.time must be between 0 and 23999",
            ));
        }
        Ok(())
    }
}

/// Counters across all dimensions for the lifetime of this instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkCacheStats {
    /// Number of invocations of the immutable packet encoder, including re-encodes after eviction.
    pub encodes: u64,
    /// Deliveries that shared a previously encoded chunk.
    pub hits: u64,
    /// Number of distinct cached packet keys.
    pub entries: usize,
    /// Encoded payload bytes held in the cache.
    pub bytes: usize,
}

/// Calls to the optional simulation subsystems since startup, across dimensions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubsystemWork {
    /// Terrain generation tasks started by generation workers.
    pub generation_jobs: u64,
    /// Mob AI driver steps that passed the host gate.
    pub mob_ai_steps: u64,
    /// Natural spawning population counts.
    pub spawn_censuses: u64,
    /// Redstone comparator update passes.
    pub comparator_passes: u64,
}

impl RunningEngine {
    /// Read actual work counters, independently of the configured capabilities.
    pub fn subsystem_work(&self) -> SubsystemWork {
        use std::sync::atomic::Ordering::Relaxed;
        let mut totals = SubsystemWork::default();
        for world in self.server.worlds.load().iter() {
            let work = &world.level.work;
            totals.generation_jobs += work.generation_jobs.load(Relaxed);
            totals.mob_ai_steps += work.mob_ai_steps.load(Relaxed);
            totals.spawn_censuses += work.spawn_censuses.load(Relaxed);
            totals.comparator_passes += work.comparator_passes.load(Relaxed);
        }
        totals
    }

    /// Inspect packet sharing without accessing player or session data.
    pub fn chunk_cache_stats(&self) -> ChunkCacheStats {
        let mut stats = ChunkCacheStats::default();
        for world in self.server.worlds.load().iter() {
            let (encodes, hits, entries, bytes) = world.chunk_cache_stats();
            stats.encodes += encodes;
            stats.hits += hits;
            stats.entries += entries;
            stats.bytes += bytes;
        }
        stats
    }

    /// The vanilla state ID at an already loaded overworld position, if available.
    pub fn loaded_block_state(&self, [x, y, z]: [i32; 3]) -> Option<u16> {
        self.server
            .worlds
            .load()
            .first()?
            .get_block_state_id_if_loaded(&BlockPos::new(x, y, z))
            .map(pumpkin_data::BlockStateId::as_u16)
    }
}
