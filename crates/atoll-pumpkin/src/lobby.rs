//! Static overworld policy. A new snapshot or spawn requires a new instance.

pub(crate) mod platform;

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

use pumpkin_core::{
    entity::{EntityBase, player::Player},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, player::player_join::PlayerJoinEvent,
        server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
    world::chunker,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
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

/// Puts players who fall off the map back at the spawn. The engine itself does
/// so only below the lowest layer of the world.
pub(super) struct Rescue {
    spawn: Vector3<f64>,
    map_floor: OnceLock<f64>,
}

pub(super) fn install_rescue(server: &Server, lobby: LobbyConfig) -> Arc<Rescue> {
    let rescue = Arc::new(Rescue {
        spawn: lobby.for_level().spawn_position(),
        map_floor: OnceLock::new(),
    });
    server.plugin_manager.register_blocking(
        Arc::clone(&rescue),
        EventPriority::Normal,
        None,
    );
    rescue
}

impl Rescue {
    fn check(&self, player: &Arc<Player>) {
        // A lobby without authored starts retains its original fall limit.
        let floor = self.map_floor.get().copied().unwrap_or(self.spawn.y - 32.0);
        // A joining player has no place in the world yet.
        if !player.has_played_before.load(Ordering::Relaxed)
            || player.position().y >= floor
        {
            return;
        }
        let entity = player.get_entity();
        let vehicle = entity.get_root_vehicle();
        let carrier = vehicle
            .as_ref()
            .map_or(entity, |vehicle| vehicle.get_entity());
        if carrier.on_ground.load(Ordering::Relaxed) {
            return;
        }
        if vehicle.is_some() {
            entity.stop_riding();
        }
        entity.velocity.store(Vector3::default());
        entity.movement.store(Vector3::default());
        entity.fall_distance.store(0.0);
        // Also tells the players who see this one. Moves reach them as steps
        // from the last position they know.
        player.teleport(self.spawn, Some(0.0), Some(0.0), player.world());
        chunker::update_position(player);
    }
}

impl EventRwHandler<ServerTickEndEvent> for Rescue {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        server.for_each_player(|player| self.check(player));
        Box::pin(std::future::ready(()))
    }
}

// The static world has one shared spawn for chunk delivery and rescue.
// Once the client has that chunk, spread arrivals over the authored starts.
struct Arrivals {
    starts: Vec<([f64; 3], f32, f32)>,
    next: AtomicUsize,
}

impl EventRwHandler<PlayerJoinEvent> for Arrivals {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerJoinEvent,
    ) -> BoxFuture<'a, ()> {
        let player = &event.player;
        if !player.is_observing() {
            let i = self.next.fetch_add(1, Ordering::Relaxed) % self.starts.len();
            let ([x, y, z], yaw, pitch) = self.starts[i];
            player.teleport(
                Vector3::new(x, y, z),
                Some(yaw),
                Some(pitch),
                player.world(),
            );
            chunker::update_position(player);
        }
        Box::pin(std::future::ready(()))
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
    /// Tick passes of the dynamic light engine, including idle passes.
    pub light_passes: u64,
    /// Incomplete stored chunks relit before publication.
    pub stored_relights: u64,
}

impl RunningEngine {
    /// Rotate new lobby arrivals through verified map starts (position, yaw, pitch).
    /// Install once before advertising the server for admission.
    pub fn install_lobby_arrivals(
        &self,
        starts: Vec<([f64; 3], f32, f32)>,
    ) -> Result<(), EngineError> {
        let (Some(lobby), Some(rescue)) = (self.effective_settings().lobby, &self.rescue) else {
            return Err(EngineError::InvalidConfig("arrival points require a lobby"));
        };
        let center = lobby.for_level().spawn_position();
        let radius = f64::from(lobby.border_diameter) / 2.0;
        let Some(lowest) = starts.iter().map(|(xyz, ..)| xyz[1]).reduce(f64::min) else {
            return Err(EngineError::InvalidConfig("choose at least one lobby start"));
        };
        if starts.iter().any(|([x, y, z], yaw, pitch)| {
            !((x - center.x).abs() + 0.3 <= radius && (z - center.z).abs() + 0.3 <= radius)
                || !(-63.0..319.0).contains(y)
                || !yaw.is_finite()
                || !(-90.0..=90.0).contains(pitch)
        }) {
            return Err(EngineError::InvalidConfig(
                "choose lobby starts inside the border",
            ));
        }
        rescue.map_floor.set(lowest - 40.0).map_err(|_| {
            EngineError::InvalidConfig("lobby starts are already installed")
        })?;
        self.server.plugin_manager.register_blocking(
            Arc::new(Arrivals {
                starts,
                next: AtomicUsize::new(0),
            }),
            EventPriority::Normal,
            None,
        );
        Ok(())
    }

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
            totals.light_passes += work.light_passes.load(Relaxed);
            totals.stored_relights += work.stored_relights.load(Relaxed);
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

#[cfg(test)]
mod tests {
    use pumpkin_util::GameMode;

    use super::*;
    use crate::{Engine, checkpoint::digest};

    type Result = std::result::Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lobby_arrivals_use_the_position_and_facing_of_successive_starts() -> Result {
        let directory = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: directory.path().into(),
            online_mode: false,
            port: 0,
            ..Distro::Lobby.settings()
        })
        .await?;
        assert!(engine.install_lobby_arrivals(Vec::new()).is_err());
        assert!(
            engine
                .install_lobby_arrivals(vec![([512.5, 64., 0.5], 0., 0.)])
                .is_err()
        );
        engine.install_lobby_arrivals(vec![
            ([1.5, 64., 0.5], 90., 5.),
            ([-1.5, 64., 0.5], 45., 0.),
        ])?;
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        for (name, x, rotation) in [
            ("First", 1.5, (90., 5.)),
            ("Second", -1.5, (45., 0.)),
            ("Third", 1.5, (90., 5.)),
        ] {
            let visitor = engine
                .server
                .spawn_simulated_player(
                    &world,
                    name,
                    Vector3::new(0.5, 64., 0.5),
                    GameMode::Adventure,
                )
                .await?;
            assert_eq!(visitor.player().position().x, x);
            assert_eq!(visitor.player().rotation(), rotation);
        }
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rescue_starts_forty_blocks_below_the_lowest_map_arrival() -> Result {
        for lowest in [64., 24.] {
            let directory = tempfile::tempdir()?;
            let engine = Engine::start(EngineConfig {
                data_dir: directory.path().into(),
                online_mode: false,
                port: 0,
                ..Distro::Lobby.settings()
            })
            .await?;
            let mut starts = vec![([0.5, 64., 0.5], 0., 0.)];
            if lowest < 64. {
                starts.push(([3.5, lowest, 0.5], 0., 0.));
            }
            engine.install_lobby_arrivals(starts)?;
            let world = Arc::clone(&engine.server.worlds.load()[0]);
            let spawn = Vector3::new(0.5, 64., 0.5);
            let simulated = engine
                .server
                .spawn_simulated_player(&world, "Jumper", spawn, GameMode::Adventure)
                .await?;
            let player = simulated.player();
            for drop in [-1., 40., 40.1] {
                let at = Vector3::new(3.5, lowest - drop, 0.5);
                let jumper = Arc::clone(player);
                engine.commands().try_enqueue(move |_| {
                    let entity = jumper.get_entity();
                    entity.on_ground.store(false, Ordering::Relaxed);
                    entity.set_pos(at);
                })?.wait().await?;
                // The next command runs after the tick-end rescue handler.
                engine.commands().try_enqueue(|_| ())?.wait().await?;
                assert_eq!(player.position(), if drop > 40. { spawn } else { at });
            }
            engine.shutdown().await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_lobby_returns_a_player_from_far_below_the_spawn() -> Result {
        for distro in [Distro::Lobby, Distro::Arena] {
            let directory = tempfile::tempdir()?;
            let engine = Engine::start(EngineConfig {
                data_dir: directory.path().into(),
                online_mode: false,
                port: 0,
                ..distro.settings()
            })
            .await?;
            let world = Arc::clone(&engine.server.worlds.load()[0]);
            let start = Vector3::new(3.5, 32.0, 0.5);
            let simulated = engine
                .server
                .spawn_simulated_player(&world, "Faller", start, GameMode::Adventure)
                .await?;
            let player = Arc::clone(simulated.player());
            // Several ticks at the limit leave the player alone.
            for _ in 0..3 {
                engine.commands().try_enqueue(|_| ())?.wait().await?;
            }
            if distro == Distro::Lobby {
                assert_eq!(player.position(), start);
            }
            player.get_entity().set_rotation(90.0, 45.0);
            player.get_entity().set_pos(Vector3::new(3.5, 31.9, 0.5));
            // The second command runs after the end of a full tick.
            for _ in 0..2 {
                engine.commands().try_enqueue(|_| ())?.wait().await?;
            }
            if distro == Distro::Lobby {
                assert_eq!(player.position(), Vector3::new(0.5, 64.0, 0.5));
                assert_eq!(player.rotation(), (0.0, 0.0));
            } else {
                assert!(player.position().y <= 31.9);
                assert_eq!(player.position().x, 3.5);
            }
            engine.shutdown().await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_player_who_stands_on_a_low_part_of_the_map_stays() -> Result {
        let directory = tempfile::tempdir()?;
        let map = directory.path().join("map");
        crate::lighting::fixture::publish(&map)?;
        let mut settings = Distro::Lobby.settings();
        settings.storage.source = Some(map);
        settings.lobby = Some(LobbyConfig {
            spawn: [4, 106, 4],
            ..Default::default()
        });
        let engine = Engine::start(EngineConfig {
            data_dir: directory.path().join("instance"),
            online_mode: false,
            port: 0,
            ..settings
        })
        .await?;
        engine.load_chunk(0, 0, false).await?;
        // The top of a pillar in the map, 40 blocks below the spawn.
        assert!(
            engine
                .loaded_block_state([7, 65, 8])
                .is_some_and(|s| s != 0)
        );
        let place = Vector3::new(7.5, 66.0, 8.5);
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        let spawn = Vector3::new(4.5, 106.0, 4.5);
        let simulated = engine
            .server
            .spawn_simulated_player(&world, "Walker", spawn, GameMode::Adventure)
            .await?;
        let player = Arc::clone(simulated.player());
        for (on_ground, expected) in [(true, place), (false, spawn)] {
            let walker = Arc::clone(&player);
            // One command, so no tick sees the position without the ground.
            engine
                .commands()
                .try_enqueue(move |_| {
                    let entity = walker.get_entity();
                    entity.on_ground.store(on_ground, Ordering::Relaxed);
                    entity.set_pos(place);
                })?
                .wait()
                .await?;
            for _ in 0..3 {
                engine.commands().try_enqueue(|_| ())?.wait().await?;
            }
            assert_eq!(player.position(), expected);
        }
        engine.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_platform_appears_only_in_a_world_without_chunks() -> Result {
        let directory = tempfile::tempdir()?;
        let empty = directory.path().join("empty");
        crate::world::prepare(&empty, &Default::default(), crate::WorldKind::Void)?;
        let map = directory.path().join("map");
        crate::lighting::fixture::publish(&map)?;
        for (source, spawn, floor) in [
            (None, [0, 64, 0], true),
            (Some(&empty), [0, 64, 0], true),
            // The map has blocks at the first spawn's chunk only.
            (Some(&map), [4, 64, 4], false),
            (Some(&map), [100, 64, 100], false),
        ] {
            let before = source.map(|path| digest(path)).transpose()?;
            let instance = directory.path().join("instance");
            let mut settings = Distro::Lobby.settings();
            settings.storage.source = source.cloned();
            settings.lobby = Some(LobbyConfig {
                spawn,
                ..Default::default()
            });
            let engine = Engine::start(EngineConfig {
                data_dir: instance.clone(),
                online_mode: false,
                port: 0,
                ..settings
            })
            .await?;
            let [x, y, z] = spawn;
            engine
                .load_chunk(x.div_euclid(16), z.div_euclid(16), false)
                .await?;
            let stone = pumpkin_data::Block::STONE.default_state.id.as_u16();
            let expected = if floor { stone } else { 0 };
            assert_eq!(engine.loaded_block_state([x, y - 1, z]), Some(expected));
            assert_eq!(engine.loaded_block_state(spawn), Some(0));
            assert_eq!(engine.subsystem_work(), SubsystemWork::default());
            engine.shutdown().await?;
            // The temporary world is gone, and the source is as it was.
            if floor {
                assert_eq!(std::fs::read_dir(&instance)?.count(), 0);
                std::fs::remove_dir(&instance)?;
            } else {
                assert!(!instance.exists());
            }
            assert_eq!(source.map(|path| digest(path)).transpose()?, before);
        }
        Ok(())
    }
}
