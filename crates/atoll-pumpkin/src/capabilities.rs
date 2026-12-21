use pumpkin_world::level::SubsystemCapabilities as LevelCapabilities;
use serde::{Deserialize, Serialize};

use crate::RunningEngine;

/// Subsystems available to an instance for its full lifetime.
///
/// Game rules can pause an available subsystem.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SubsystemCapabilities {
    /// Persist chunk, entity and POI regions and their dependent dimension data.
    /// Disabling this still allows writes to player data and world metadata.
    pub chunk_saving: bool,
    /// Advance the day clock automatically while simulation runs.
    pub daylight_cycle: bool,
    /// Advance rain and thunder timers.
    pub weather_cycle: bool,
    /// Run mob goals and brains.
    pub mob_ai: bool,
    /// Permit automatic mob spawners.
    pub natural_spawning: bool,
    /// Enable redstone behavior.
    pub redstone: bool,
    /// Run scheduled and random block updates.
    pub block_ticks: bool,
    /// Simulate flowing fluids.
    pub fluids: bool,
    /// Propagate lighting changes instead of using full brightness.
    pub dynamic_light: bool,
    /// Register the built-in game commands.
    pub commands: bool,
}

impl Default for SubsystemCapabilities {
    fn default() -> Self {
        Self {
            chunk_saving: cfg!(feature = "world-write"),
            daylight_cycle: true,
            weather_cycle: true,
            mob_ai: cfg!(feature = "mob-ai"),
            natural_spawning: cfg!(feature = "natural-spawning"),
            redstone: cfg!(feature = "redstone"),
            block_ticks: cfg!(feature = "block-ticks"),
            fluids: cfg!(feature = "fluids"),
            dynamic_light: cfg!(feature = "dynamic-light"),
            commands: true,
        }
    }
}

impl SubsystemCapabilities {
    pub(crate) fn for_level(self) -> LevelCapabilities {
        LevelCapabilities {
            chunk_saving: self.chunk_saving,
            daylight_cycle: self.daylight_cycle,
            weather_cycle: self.weather_cycle,
            mob_ai: self.mob_ai,
            natural_spawning: self.natural_spawning,
            redstone: self.redstone,
            block_ticks: self.block_ticks,
            fluids: self.fluids,
            dynamic_light: self.dynamic_light,
            commands: self.commands,
        }
    }

    fn from_level(level: LevelCapabilities) -> Self {
        Self {
            chunk_saving: level.chunk_saving,
            daylight_cycle: level.daylight_cycle,
            weather_cycle: level.weather_cycle,
            mob_ai: level.mob_ai,
            natural_spawning: level.natural_spawning,
            redstone: level.redstone,
            block_ticks: level.block_ticks,
            fluids: level.fluids,
            dynamic_light: level.dynamic_light,
            commands: level.commands,
        }
    }
}

impl RunningEngine {
    /// The immutable subsystem limits used to construct this instance.
    pub fn capabilities(&self) -> SubsystemCapabilities {
        SubsystemCapabilities::from_level(self.server.capabilities())
    }
}

#[cfg(test)]
mod physics;

#[cfg(all(test, feature = "world-write"))]
mod tests {
    use std::{fs, sync::Arc, time::Duration};

    use pumpkin_world::{chunk::io::Dirtiable, chunk_system::ChunkPos};
    use tokio::time::timeout;

    use crate::{Engine, EngineConfig, SubsystemCapabilities};

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn census_tracks_rule_and_viewer_eligibility() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{
            entity::EntityType,
            game_rules::{GameRule, GameRuleValue},
        };
        use pumpkin_util::{GameMode, math::vector3::Vector3};
        use std::sync::atomic::Ordering::Relaxed;

        let dir = tempfile::tempdir()?;
        let engine = Engine::start(EngineConfig {
            data_dir: dir.path().into(),
            online_mode: false,
            port: 0,
            // The census fixture needs the same player clearance across seeds.
            world: crate::WorldKind::Flat,
            ..crate::Distro::Survival.settings()
        })
        .await?;
        let world = Arc::clone(&engine.server.worlds.load()[0]);
        let sim = engine
            .server
            .spawn_simulated_player(
                &world,
                "Observer",
                Vector3::new(0.5, 64.0, 0.5),
                GameMode::Survival,
            )
            .await?;
        engine
            .commands()
            .try_enqueue(move |_| {
                let player = world.get_player_by_name("Observer").unwrap();
                let censuses = || world.level.work.spawn_censuses.load(Relaxed);
                let eligible = || {
                    world
                        .spawn_state
                        .load()
                        .can_spawn_for_category_global(EntityType::PILLAGER.category)
                };
                let set_spawning = |enabled| {
                    assert!(world.set_game_rule(&GameRule::SpawnMobs, GameRuleValue::Bool(enabled)))
                };
                let before = censuses();
                world.update_active_chunks();
                assert!(eligible());
                set_spawning(false);
                world.update_active_chunks();
                assert!(!eligible());
                set_spawning(true);
                player.gamemode.store(GameMode::Spectator);
                world.update_active_chunks();
                assert!(!eligible());
                assert_eq!(censuses(), before + 1);
                player.gamemode.store(GameMode::Survival);
                world.update_active_chunks();
                assert!(eligible());
                assert_eq!(censuses(), before + 2);
            })?
            .wait()
            .await?;
        sim.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "full")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn distro_gates_active_world_simulation() -> Result<(), Box<dyn std::error::Error>> {
        use crate::{Distro, EngineError};
        use pumpkin_core::{
            block::entities::{BlockEntity, mob_spawner::MobSpawnerBlockEntity},
            entity::r#type::from_type,
            world::raid::RaiderType,
        };
        use pumpkin_util::{
            GameMode,
            math::{position::BlockPos, vector3::Vector3},
        };
        use pumpkin_world::tick::TickPriority;
        use std::sync::atomic::Ordering;

        for distro in [
            Distro::Lobby,
            Distro::Arena,
            Distro::Build,
            Distro::Survival,
            Distro::Dev,
        ] {
            let enabled = matches!(distro, Distro::Survival | Distro::Dev);
            let persistent = enabled || distro == Distro::Build;
            let directory = tempfile::tempdir()?;
            let engine = Engine::start(EngineConfig {
                data_dir: directory.path().into(),
                online_mode: false,
                port: 0,
                view_distance: 3,
                simulation_distance: 2,
                // Keep the fixed test position clear of generated terrain.
                world: if persistent {
                    crate::WorldKind::Flat
                } else {
                    crate::WorldKind::Void
                },
                ..distro.settings()
            })
            .await?;
            assert!(engine.server.plugin_manager.get_loaders().await.is_empty());
            assert_eq!(engine.server.executor_budget().is_some(), persistent);
            let generated = engine.load_chunk(0, 0, true).await;
            if persistent {
                generated?;
            } else {
                assert!(matches!(generated, Err(EngineError::GenerationDisabled)));
                engine.load_chunk(0, 0, false).await?;
            }

            let world = Arc::clone(&engine.server.worlds.load()[0]);
            let player = engine
                .server
                .spawn_simulated_player(
                    &world,
                    "Observer",
                    Vector3::new(8.5, 64.0, 8.5),
                    GameMode::Survival,
                )
                .await?;
            assert_eq!(player.run_command("list").is_ok(), persistent);
            let kind = RaiderType::Pillager.entity_type();
            let entity = from_type(kind, player.position(), &world, uuid::Uuid::from_u128(42));
            let mob = entity.get_mob().ok_or("expected a mob")?.get_mob_entity();
            assert_eq!(mob.goals_selector.is_empty(), !enabled);
            assert_eq!(mob.is_no_ai(), !enabled);
            mob.server_ai_step(entity.get_mob().ok_or("expected a mob")?, entity.as_ref());
            drop(entity);

            // Cross a complete tick with a real player in the simulation area.
            // The spawn cap is deterministic even when a random spawn would fail.
            let clock = Arc::clone(&world);
            let (_, before) = engine
                .commands()
                .try_enqueue(move |_| clock.get_time_of_day())?
                .wait()
                .await?;
            let (_, (after, can_spawn, countdown, block, fluid)) = engine
                .commands()
                .try_enqueue(move |_| {
                    let pos = BlockPos::new(8, 64, 8);
                    let spawner = MobSpawnerBlockEntity::new(pos, Some(kind));
                    spawner.tick(&world);
                    let (block, fluid) = world.get_block_and_fluid(&pos);
                    world.schedule_block_tick(block, pos, 8, TickPriority::Normal);
                    world.schedule_fluid_tick(fluid, pos, 8, TickPriority::Normal);
                    (
                        world.get_time_of_day(),
                        world
                            .spawn_state
                            .load()
                            .can_spawn_for_category_global(kind.category),
                        spawner.delay.load(Ordering::Relaxed)
                            < MobSpawnerBlockEntity::DEFAULT_DELAY,
                        world.is_block_tick_scheduled(&pos, block),
                        world.is_fluid_tick_scheduled(&pos, fluid),
                    )
                })?
                .wait()
                .await?;
            assert!(engine.active_chunks() > 0);
            assert_eq!(after > before, enabled);
            assert_eq!((can_spawn, countdown), (enabled, enabled));
            assert_eq!((block, fluid), (enabled, enabled));
            let work = engine.subsystem_work();
            assert_eq!(work.generation_jobs > 0, persistent);
            assert_eq!(work.mob_ai_steps > 0, enabled);
            assert_eq!(work.spawn_censuses > 0, enabled);
            assert_eq!(work.comparator_passes > 0, enabled);
            player.disconnect().await?;
            engine.shutdown().await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn capabilities_gate_live_ticks_and_dirty_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        for enabled in [false, true] {
            let directory = tempfile::tempdir()?;
            let capabilities = SubsystemCapabilities {
                chunk_saving: enabled,
                daylight_cycle: !enabled,
                weather_cycle: enabled,
                ..Default::default()
            };
            let engine = Engine::start(EngineConfig {
                data_dir: directory.path().into(),
                online_mode: false,
                port: 0,
                capabilities,
                ..Default::default()
            })
            .await?;
            assert_eq!(engine.capabilities(), capabilities);
            let world = Arc::clone(&engine.server.worlds.load()[0]);
            let sample = || {
                let world = Arc::clone(&world);
                engine.commands().try_enqueue(move |_| {
                    let rain = world
                        .weather
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .rain_time;
                    (world.get_world_age(), world.get_time_of_day(), rain)
                })
            };
            let (_, (age, day, rain)) = timeout(Duration::from_secs(5), sample()?.wait()).await??;
            let (_, (next_age, next_day, next_rain)) =
                timeout(Duration::from_secs(5), sample()?.wait()).await??;
            assert!(next_age > age);
            assert_eq!(next_day > day, capabilities.daylight_cycle);
            assert_eq!(next_rain != rain, capabilities.weather_cycle);

            // Exercise the scheduler and entity writer with actual dirty chunks.
            // Checking an idle server's empty region directory would be vacuous.
            let level = &world.level;
            let pos = ChunkPos::new(0, 0);
            timeout(
                Duration::from_secs(15),
                level.try_get_or_fetch_chunk(pos, |chunk| chunk.mark_dirty(true)),
            )
            .await?
            .ok_or("terrain chunk failed to load")?;
            level.get_entity_chunk(pos).await.mark_dirty(true);
            world.save().await?;
            if !enabled {
                assert!(matches!(
                    engine.checkpoint().await,
                    Err(crate::EngineError::Checkpoint(_))
                ));
            }
            engine.shutdown().await?;
            assert_eq!(
                directory.path().join("world/.atoll/CURRENT").is_file(),
                enabled
            );

            for path in [
                &level.level_folder.region_folder,
                &level.level_folder.entities_folder,
            ] {
                assert_eq!(
                    fs::read_dir(path)?.next().transpose()?.is_some(),
                    capabilities.chunk_saving
                );
            }
            if !capabilities.chunk_saving {
                assert!(
                    fs::read_dir(&level.level_folder.poi_folder)?
                        .next()
                        .is_none()
                );
            }
        }
        Ok(())
    }
}
