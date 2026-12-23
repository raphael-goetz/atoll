//! One host authorization policy per writable project, never a global allowlist.

use std::sync::{Arc, PoisonError, atomic::Ordering::Relaxed};

use pumpkin_core::{
    entity::player::Player,
    server::{PlayerAccess, Server},
};
use pumpkin_util::GameMode;
use pumpkin_world::{chunk_system::ChunkPos, level::Level};
use uuid::Uuid;

use crate::{Distro, Engine, EngineConfig, EngineError, RunningEngine, StorageMode};

/// Effective abilities determined by the trusted project host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildRole {
    /// Read-only flight. No interactions, commands or inventory writes.
    Visitor,
    /// Creative mode with independently controlled flight and damage.
    Builder {
        /// Allow flight.
        flight: bool,
        /// Allow ordinary world damage.
        damage: bool,
    },
}

/// Return None for a player without visit permission. Rechecked on interactions.
pub type BuildAccess = dyn Fn(Uuid) -> Option<BuildRole> + Send + Sync;

struct Access(Arc<BuildAccess>);

impl PlayerAccess for Access {
    fn admit(&self, player: &Player) -> bool {
        let Some(role) = (self.0)(player.gameprofile.id) else {
            return false;
        };
        let (mode, flight, damage) = match role {
            BuildRole::Visitor => (GameMode::Spectator, true, false),
            BuildRole::Builder { flight, damage } => (GameMode::Creative, flight, damage),
        };
        // Always replace restored player data, including a previous writer's
        // creative abilities. A visitor can never inherit a prior login's role.
        player.gamemode.store(mode);
        let mut abilities = player
            .abilities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        abilities.set_for_gamemode(mode);
        abilities.allow_flying = flight;
        abilities.flying &= flight;
        abilities.invulnerable = !damage;
        let entity = &player.living_entity.entity;
        entity.invulnerable.store(!damage, Relaxed);
        entity
            .no_physics
            .store(mode == GameMode::Spectator, Relaxed);
        true
    }

    fn current(&self, player: &Player) -> bool {
        match (self.0)(player.gameprofile.id) {
            Some(BuildRole::Visitor) => player.is_spectator(),
            // A builder on staff duty is a spectator for a while and cannot interact.
            Some(BuildRole::Builder { .. }) => player.is_creative() || player.is_observing(),
            None => false,
        }
    }

    fn may_interact(&self, player: &Player) -> bool {
        player.is_creative() && self.current(player)
    }
}

pub(super) fn install(
    server: &Server,
    access: Option<Arc<BuildAccess>>,
) -> Result<(), EngineError> {
    // A standalone server has no authenticated project role provider.
    let access = access.unwrap_or_else(|| Arc::new(|_| Some(BuildRole::Visitor)));
    server
        .player_access
        .set(Arc::new(Access(access)))
        .map_err(|_| EngineError::InvalidConfig("duplicate build access policy"))
}

impl Engine {
    /// Start a writable project with a policy installed before any network
    /// activity. The host must authenticate every UUID bound to a builder.
    pub async fn start_build(
        config: EngineConfig,
        access: Arc<BuildAccess>,
    ) -> Result<RunningEngine, EngineError> {
        if config.distro != Some(Distro::Build)
            || config.storage.mode != StorageMode::Writable
            || !config.capabilities.chunk_saving
            || !config.player_data
            || config.arena.is_some()
        {
            return Err(EngineError::InvalidConfig(
                "build projects require writable Build storage",
            ));
        }
        Self::start_inner(config, None, Some(access)).await
    }
}

/// A full chunk ticket for work that can outlive the last connected player.
#[must_use]
pub struct BuildChunk {
    level: Arc<Level>,
    pos: ChunkPos,
}

impl Drop for BuildChunk {
    fn drop(&mut self) {
        let mut tickets = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        tickets.remove_force_ticket(self.pos);
        tickets.send_change();
    }
}

impl RunningEngine {
    /// Load the target and keep it available through a queued command.
    pub async fn hold_build_chunk(&self, [x, y, z]: [i32; 3]) -> Result<BuildChunk, EngineError> {
        if self.server.player_access.get().is_none()
            || !(-64..320).contains(&y)
            || x.unsigned_abs() > 29_999_984
            || z.unsigned_abs() > 29_999_984
        {
            return Err(EngineError::ChunkUnavailable);
        }
        let world = self.server.worlds.load();
        let world = world.first().ok_or(EngineError::ChunkUnavailable)?;
        let hold = BuildChunk {
            level: world.level.clone(),
            pos: ChunkPos::new(x >> 4, z >> 4),
        };
        {
            let mut tickets = hold
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tickets.add_force_ticket(hold.pos);
            tickets.send_change();
        }
        self.load_chunk(hold.pos.x, hold.pos.y, true).await?;
        Ok(hold)
    }

    /// Inspect applied player abilities, never a cached or requested role.
    /// Returns None for an unregistered visitor or a revoked grant.
    pub fn build_role(&self, id: Uuid) -> Option<BuildRole> {
        let policy = self.server.player_access.get()?;
        let player = self.server.get_player_by_uuid(id)?;
        if !policy.current(&player) {
            return None;
        }
        if player.is_spectator() {
            return Some(BuildRole::Visitor);
        }
        let abilities = player
            .abilities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Some(BuildRole::Builder {
            flight: abilities.allow_flying,
            damage: !abilities.invulnerable,
        })
    }

    /// Wait for the build world's actual spawn chunk to become available.
    pub async fn load_build_spawn(&self) -> Result<(), EngineError> {
        self.server
            .player_access
            .get()
            .ok_or(EngineError::InvalidConfig("not a build session"))?;
        let pos = self
            .server
            .worlds
            .load()
            .first()
            .ok_or(EngineError::ChunkUnavailable)?
            .get_spawn_location()
            .0
            .chunk_position();
        self.load_chunk(pos.x, pos.y, true).await
    }
}
