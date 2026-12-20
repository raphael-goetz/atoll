use std::{fs, path::Path};

use pumpkin_config::BasicConfiguration;
use pumpkin_world::world_info::{
    GeneratorSettings, LevelData, WorldInfoWriter,
    anvil::{AnvilLevelInfo, LEVEL_DAT_FILE_NAME},
    data_files::read_world_gen_settings,
};

use crate::{EngineError, WorldKind};

const OVERWORLD: &str = "minecraft:overworld";

// Pumpkin otherwise creates a noise world before any host callback can select a preset.
pub(crate) fn prepare(
    path: &Path,
    config: &BasicConfiguration,
    kind: WorldKind,
) -> Result<(), EngineError> {
    if path.join(LEVEL_DAT_FILE_NAME).try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    if fs::read_dir(path)?.next().transpose()?.is_some() {
        return Err(EngineError::InvalidConfig(
            "refusing to initialize a nonempty world without level.dat",
        ));
    }

    let mut level = LevelData::default_with_preset(config.seed, "minecraft:flat");
    let overworld = level
        .world_gen_settings
        .dimensions
        .get_mut(OVERWORLD)
        .filter(|dim| dim.generator.generator_type == "minecraft:flat")
        .ok_or(EngineError::Preset)?;
    if kind == WorldKind::Void {
        overworld.generator.settings =
            Some(GeneratorSettings::Reference("minecraft:the_void".into()));
    }
    AnvilLevelInfo
        .write_world_info(&level, path)
        .map_err(|error| EngineError::Setup(Box::new(error)))?;

    // The writer only logs some secondary-file failures. Catch a missing or
    // unusable generator here instead of serving a silently substituted preset.
    let saved = read_world_gen_settings(path).ok_or(EngineError::Preset)?;
    let settings = saved
        .dimensions
        .get(OVERWORLD)
        .filter(|dim| dim.generator.generator_type == "minecraft:flat")
        .and_then(|dim| dim.generator.settings.as_ref())
        .and_then(GeneratorSettings::as_flat_settings)
        .ok_or(EngineError::Preset)?;
    let expected = match kind {
        WorldKind::Void => "minecraft:the_void",
        WorldKind::Flat => "minecraft:plains",
    };
    if settings.biome != expected {
        return Err(EngineError::Preset);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_world::world_info::WorldInfoReader;

    #[test]
    fn new_world_uses_requested_layers_and_reopens_unchanged()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = BasicConfiguration::default();
        for (kind, top_block) in [
            (WorldKind::Void, "minecraft:air"),
            (WorldKind::Flat, "minecraft:grass_block"),
        ] {
            let dir = tempfile::tempdir()?;
            prepare(dir.path(), &config, kind)?;
            prepare(dir.path(), &config, WorldKind::Flat)?;
            let info = AnvilLevelInfo.read_world_info(dir.path())?;
            let generator = &info.world_gen_settings.dimensions[OVERWORLD].generator;
            assert_eq!(generator.generator_type, "minecraft:flat");
            let settings = generator
                .settings
                .as_ref()
                .and_then(GeneratorSettings::as_flat_settings)
                .ok_or(EngineError::Preset)?;
            assert_eq!(
                settings.layers.last().map(|layer| layer.block.as_str()),
                Some(top_block)
            );
        }
        Ok(())
    }
}
