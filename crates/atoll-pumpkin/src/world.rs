use std::{fs, path::Path};

use pumpkin_config::BasicConfiguration;
use pumpkin_world::world_info::{
    GeneratorSettings, LevelData, WorldInfoWriter,
    anvil::{AnvilLevelInfo, LEVEL_DAT_FILE_NAME},
    data_files::read_world_gen_settings,
};

use crate::{EngineError, WorldKind};

const OVERWORLD: &str = "minecraft:overworld";

// Choose a preset only on a fresh world. For normal terrain Pumpkin must
// run its own spawn search before it writes the initial metadata.
pub(crate) fn prepare(
    path: &Path,
    config: &BasicConfiguration,
    kind: WorldKind,
) -> Result<(), EngineError> {
    if path.join(LEVEL_DAT_FILE_NAME).try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    for entry in fs::read_dir(path)? {
        if entry?.file_name() != ".atoll" {
            return Err(EngineError::InvalidConfig(
                "refusing to initialize a nonempty world without level.dat",
            ));
        }
    }

    let expected = match kind {
        WorldKind::Normal => return Ok(()),
        WorldKind::Void => "minecraft:the_void",
        WorldKind::Flat => "minecraft:plains",
    };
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

    // Verify that the persisted generator resolves to the requested preset.
    let saved = read_world_gen_settings(path).ok_or(EngineError::Preset)?;
    let settings = saved
        .dimensions
        .get(OVERWORLD)
        .filter(|dim| dim.generator.generator_type == "minecraft:flat")
        .and_then(|dim| dim.generator.settings.as_ref())
        .and_then(GeneratorSettings::as_flat_settings)
        .ok_or(EngineError::Preset)?;
    if settings.biome != expected {
        return Err(EngineError::Preset);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_world::world_info::{FlatLevelGeneratorPreset, WorldInfoReader, WorldPreset};

    // The engine embeds these files from the vanilla datapack that its build
    // script extracts once. Damaged files still compile, and the engine then
    // falls back to another preset without an error.
    #[test]
    fn embedded_vanilla_presets_are_readable() {
        const HINT: &str = "is unreadable: the extracted files in vendor/pumpkin/assets/datapack are empty or damaged";
        for name in ["normal", "flat"] {
            assert!(WorldPreset::from_name(name).is_some(), "{name} {HINT}");
        }
        let void = FlatLevelGeneratorPreset::from_name("the_void");
        assert!(void.is_some(), "the_void {HINT}");
    }

    #[test]
    fn normal_terrain_cannot_replace_world_data_missing_its_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = BasicConfiguration::default();
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("region"))?;
        assert!(matches!(
            prepare(dir.path(), &config, WorldKind::Normal),
            Err(EngineError::InvalidConfig(_))
        ));
        assert!(!dir.path().join(LEVEL_DAT_FILE_NAME).exists());
        Ok(())
    }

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
            prepare(dir.path(), &config, WorldKind::Normal)?;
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
