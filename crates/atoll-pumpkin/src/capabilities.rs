use pumpkin_world::level::SubsystemCapabilities as LevelCapabilities;
use serde::Deserialize;

use crate::RunningEngine;

/// Subsystems available to an instance for its full lifetime.
///
/// Each flag defaults to enabled. Game rules can pause an available subsystem.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SubsystemCapabilities {
    /// Persist chunk, entity and POI regions and their dependent dimension data.
    /// Disabling this still allows writes to player data and world metadata.
    pub chunk_saving: bool,
    /// Advance the day clock automatically while simulation runs.
    pub daylight_cycle: bool,
    /// Advance rain and thunder timers.
    pub weather_cycle: bool,
}

impl Default for SubsystemCapabilities {
    fn default() -> Self {
        Self::from_level(LevelCapabilities::default())
    }
}

impl SubsystemCapabilities {
    pub(crate) fn for_level(self) -> LevelCapabilities {
        LevelCapabilities {
            chunk_saving: self.chunk_saving,
            daylight_cycle: self.daylight_cycle,
            weather_cycle: self.weather_cycle,
        }
    }

    fn from_level(level: LevelCapabilities) -> Self {
        Self {
            chunk_saving: level.chunk_saving,
            daylight_cycle: level.daylight_cycle,
            weather_cycle: level.weather_cycle,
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
mod tests {
    use std::{fs, sync::Arc, time::Duration};

    use pumpkin_world::{chunk::io::Dirtiable, chunk_system::ChunkPos};
    use tokio::time::timeout;

    use crate::{Engine, EngineConfig, SubsystemCapabilities};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn capabilities_gate_live_ticks_and_dirty_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        for enabled in [false, true] {
            let directory = tempfile::tempdir()?;
            let capabilities = SubsystemCapabilities {
                chunk_saving: enabled,
                daylight_cycle: !enabled,
                weather_cycle: enabled,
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
