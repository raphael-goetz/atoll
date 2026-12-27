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
    use atoll_store::Store;
    use atoll_world::{MapStore, chunk::ChunkKind};
    use pumpkin_data::{Block, chunk::ChunkStatus};
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world_info::{FlatLevelGeneratorPreset, WorldInfoReader, WorldPreset};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    // Import one unlit stone section and give Pumpkin the actual staged bytes.
    fn imported_status(version: i32, status: &[u8]) -> TestResult<ChunkStatus> {
        let dir = tempfile::tempdir()?;
        let maps = MapStore::new(Store::open(dir.path().join("store"))?);
        let world = dir.path().join("source");
        fs::create_dir_all(world.join("region"))?;
        let mut nbt = b"\x0a\0\0\x03\0\x0bDataVersion\0\0\x14\x15".to_vec();
        fs::write(world.join("level.dat"), [&nbt[..], &[0]].concat())?;
        // Old chunks can remain in a world whose level.dat is already current.
        nbt.truncate(nbt.len() - 4);
        nbt.extend(version.to_be_bytes());
        for key in ["xPos", "yPos", "zPos"] {
            nbt.extend([3, 0, 4]);
            nbt.extend(key.as_bytes());
            nbt.extend([0; 4]);
        }
        nbt.extend(status);
        nbt.extend(b"\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0");
        nbt.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a\0\0\0\x01");
        nbt.extend(b"\x08\0\x04Name\0\x0fminecraft:stone\0\0\0\0");
        let mut region = vec![0; 8192];
        region[..4].copy_from_slice(&[0, 0, 2, 1]);
        region.extend((nbt.len() as u32 + 1).to_be_bytes());
        region.push(3);
        region.extend(nbt);
        region.resize(12288, 0);
        fs::write(world.join("region/r.0.0.mca"), region)?;
        let revision = maps.stage_directory(&world)?.id();
        let data = maps
            .chunk(revision, OVERWORLD, ChunkKind::Terrain, 0, 0)?
            .into_data()?;
        let chunk = ChunkData::internal_from_bytes(&data.nbt, Vector2::new(0, 0))?;
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::STONE.default_state.id)
        );
        Ok(chunk.status)
    }

    #[test]
    fn imported_bare_full_keeps_the_build() -> TestResult {
        for version in [4671, 5141] {
            for key in [b"status", b"Status"] {
                let tag = [&b"\x08\0\x06"[..], key, b"\0\x04full"].concat();
                assert_eq!(imported_status(version, &tag)?, ChunkStatus::Full);
            }
        }
        Ok(())
    }

    #[test]
    fn imported_blocks_without_status_keep_the_build() -> TestResult {
        for version in [4671, 5141] {
            assert_eq!(imported_status(version, &[])?, ChunkStatus::Full);
        }
        Ok(())
    }

    #[test]
    fn imported_unfinished_terrain_keeps_its_stage() -> TestResult {
        for version in [4671, 5141] {
            for tag in [
                &b"\x08\0\x06Status\0\x12minecraft:features"[..],
                b"\x08\0\x06status\0\x08features",
            ] {
                assert_eq!(imported_status(version, tag)?, ChunkStatus::Features);
            }
        }
        Ok(())
    }

    #[test]
    fn imported_retrogen_uses_the_finished_target() -> TestResult {
        for (version, key) in [
            (4671, "below_zero_retrogen"),
            (5115, "retrogen"),
            (5141, "retrogen"),
        ] {
            let mut tags = b"\x08\0\x06status\0\x16minecraft:noise_biomes\x0a".to_vec();
            tags.extend((key.len() as u16).to_be_bytes());
            tags.extend(key.as_bytes());
            tags.extend(b"\x08\0\x0dtarget_status\0\x04full\0");
            assert_eq!(imported_status(version, &tags)?, ChunkStatus::Full);
        }
        Ok(())
    }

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
