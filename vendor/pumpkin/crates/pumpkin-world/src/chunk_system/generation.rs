use crate::ProtoChunk;
use crate::generation::generator::WorldGenerator;
use crate::world::WorldPortalExt;
use pumpkin_config::lighting::LightingEngineConfig;

use super::{Cache, Chunk, StagedChunkEnum};

pub fn generate_single_chunk(
    generator: &WorldGenerator,
    block_registry: &dyn WorldPortalExt,
    chunk_x: i32,
    chunk_z: i32,
    target_stage: StagedChunkEnum,
) -> Chunk {
    generate_single_chunk_with_radius(
        generator,
        block_registry,
        chunk_x,
        chunk_z,
        target_stage,
        target_stage.get_direct_radius(),
    )
}

pub fn generate_single_chunk_with_radius(
    generator: &WorldGenerator,
    block_registry: &dyn WorldPortalExt,
    chunk_x: i32,
    chunk_z: i32,
    target_stage: StagedChunkEnum,
    radius: i32,
) -> Chunk {
    let mut cache = Cache::new(chunk_x - radius, chunk_z - radius, radius * 2 + 1);

    for dx in -radius..=radius {
        for dz in -radius..=radius {
            let new_x = chunk_x + dx;
            let new_z = chunk_z + dz;

            let proto_chunk = Box::new(ProtoChunk::new(new_x, new_z, generator));

            cache.chunks.push(Chunk::Proto(proto_chunk));
        }
    }

    let stages = [
        StagedChunkEnum::Biomes,
        StagedChunkEnum::StructureStart,
        StagedChunkEnum::StructureReferences,
        StagedChunkEnum::Noise,
        StagedChunkEnum::Surface,
        StagedChunkEnum::Carvers,
        StagedChunkEnum::Features,
        StagedChunkEnum::Lighting,
        StagedChunkEnum::Spawn,
        StagedChunkEnum::Full,
    ];

    for &stage in &stages {
        if stage as u8 > target_stage as u8 {
            break;
        }

        if matches!(
            stage,
            StagedChunkEnum::Biomes
                | StagedChunkEnum::StructureStart
                | StagedChunkEnum::StructureReferences
        ) {
            cache.advance_all(
                stage,
                generator,
                block_registry,
                &LightingEngineConfig::Default,
            );
        } else if !cache.advance(
            stage,
            generator,
            block_registry,
            &LightingEngineConfig::Default,
        ) {
            break;
        }
    }

    let mid = ((cache.size * cache.size) >> 1) as usize;
    cache.chunks.swap_remove(mid)
}

#[cfg(test)]
mod tests {
    use crate::chunk::ChunkHeightmapType;
    use crate::chunk_system::Chunk;
    use crate::chunk_system::{
        StagedChunkEnum, generate_single_chunk, generation::generate_single_chunk_with_radius,
    };
    use crate::generation::get_world_gen;
    use crate::world::WorldPortalExt;
    use pumpkin_data::BlockStateId;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::world_seed::Seed;
    use std::sync::Arc;

    struct BlockRegistry;
    impl WorldPortalExt for BlockRegistry {
        fn can_place_at(
            &self,
            _block: &pumpkin_data::Block,
            _state: &pumpkin_data::BlockState,
            _block_accessor: &dyn crate::world::BlockAccessor,
            _block_pos: &pumpkin_util::math::position::BlockPos,
        ) -> bool {
            true
        }

        fn mirror(
            &self,
            block: &pumpkin_data::Block,
            state_id: BlockStateId,
            mirror: pumpkin_data::Mirror,
        ) -> &'static pumpkin_data::BlockState {
            block.mirror(state_id, mirror)
        }

        fn rotate(
            &self,
            block: &pumpkin_data::Block,
            state_id: BlockStateId,
            rotation: pumpkin_data::Rotation,
        ) -> &'static pumpkin_data::BlockState {
            block.rotate(state_id, rotation)
        }

        fn spawn_mobs_for_chunk_generation(
            &self,
            _cache: &mut dyn crate::generation::proto_chunk::GenerationCache,
            _biome: &'static pumpkin_data::chunk::Biome,
            _chunk_x: i32,
            _chunk_z: i32,
        ) {
        }
    }

    #[tokio::test]
    async fn missing_chunk_policy_controls_real_tickets_and_explicit_generation()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::chunk::io::Dirtiable;
        use crate::chunk_system::{ChunkLoading, ChunkPos};
        use crate::level::{ChunkRequestError, Level, LevelOptions, MissingChunkPolicy};
        use pumpkin_data::Block;
        use std::time::Duration;
        use tokio::time::timeout;

        fn add_view_ticket(level: &Level, pos: ChunkPos) {
            let mut loading = level.chunk_loading.lock().unwrap();
            loading.add_ticket(pos, ChunkLoading::FULL_CHUNK_LEVEL);
            loading.send_change();
        }

        let dir = tempfile::tempdir()?;
        let data = crate::world_info::LevelData::default_with_preset(Seed(0), "minecraft:flat");
        let open = |missing_chunks| {
            Level::from_root_folder_with_generator_and_options(
                &pumpkin_config::world::LevelConfig::default(),
                dir.path().to_owned(),
                0,
                Dimension::OVERWORLD,
                Some(&data.world_gen_settings.dimensions["minecraft:overworld"].generator),
                &LevelOptions {
                    missing_chunks,
                    ..Default::default()
                },
            )
        };
        let saved = ChunkPos::new(0, 0);
        let missing = ChunkPos::new(64, -64);
        let limit = Duration::from_secs(15);
        let level = open(MissingChunkPolicy::Generate)?;
        level
            .world_portal
            .store(Arc::new(Some(Arc::new(BlockRegistry))));
        let chunk = timeout(limit, level.request_generation(saved)).await??;
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::BEDROCK.default_state.id)
        );
        chunk.mark_dirty(true);
        level.shutdown().await;

        for policy in [MissingChunkPolicy::Empty, MissingChunkPolicy::Reject] {
            // No world portal is installed. A generation task could never complete.
            let level = open(policy)?;
            let existing = timeout(limit, level.try_get_or_fetch_chunk(saved, Arc::clone))
                .await?
                .ok_or("existing terrain was refused")?;
            assert_eq!(
                existing.section.get_block_absolute_y(0, -64, 0),
                Some(Block::BEDROCK.default_state.id)
            );
            assert!(matches!(
                level.request_generation(missing).await,
                Err(ChunkRequestError::GenerationDisabled)
            ));
            add_view_ticket(&level, missing);
            // A repeated request must also finish while the view ticket is held.
            for _ in 0..2 {
                let result =
                    timeout(limit, level.try_get_or_fetch_chunk(missing, Arc::clone)).await?;
                if policy == MissingChunkPolicy::Empty {
                    let empty = result.ok_or("empty terrain was refused")?;
                    assert_eq!(
                        empty.section.get_block_absolute_y(0, -64, 0),
                        Some(BlockStateId::AIR)
                    );
                    assert!(!empty.is_dirty());
                } else {
                    assert!(result.is_none());
                    assert!(!level.is_chunk_loaded(&missing));
                }
            }
            assert!(!level.is_chunk_loaded(&missing.add_raw(1, 0)));
            level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_managed_level_does_not_generate_over_unreadable_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::chunk_system::ChunkPos;
        use crate::level::{Level, LevelOptions, StoragePolicy};
        use std::time::Duration;

        let dir = tempfile::tempdir()?;
        let level = Level::from_root_folder_with_options(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_owned(),
            0,
            Dimension::OVERWORLD,
            &LevelOptions {
                storage: StoragePolicy::Managed { base: None },
                ..Default::default()
            },
        )?;
        let path = level.level_folder.region_folder.join("r.0.0.pump");
        std::fs::create_dir(&path)?;
        // Keep the entire dependency ring in the unreadable region.
        let pos = ChunkPos::new(15, 15);
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            level.try_get_or_fetch_chunk(pos, Arc::clone),
        )
        .await?;
        assert!(result.is_none());
        assert!(!level.is_chunk_loaded(&pos));
        level.shutdown().await;
        assert!(path.is_dir());
        Ok(())
    }

    #[test]
    fn nether_lighting_clears_stale_sky_light_and_preserves_block_light() {
        use crate::chunk_system::Cache;
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::Block;

        let dimension = Dimension::THE_NETHER;
        let world_gen = get_world_gen(
            Seed(42),
            dimension.clone(),
            false,
            Vec::new(),
            String::new(),
        );
        let mut cache = Cache::new(-1, -1, 3);
        for x in -1..=1 {
            for z in -1..=1 {
                cache
                    .chunks
                    .push(Chunk::Proto(Box::new(crate::ProtoChunk::new(
                        x, z, &world_gen,
                    ))));
            }
        }
        let chunk = cache.chunks[4].get_proto_chunk_mut();
        chunk.stage = StagedChunkEnum::Features;
        for section in &mut chunk.light.sky_light {
            section.fill(15);
        }
        let y = dimension.min_y + 1;
        chunk.set_block_state(8, y, 8, Block::LAVA.default_state);
        cache.advance(
            StagedChunkEnum::Lighting,
            &world_gen,
            &BlockRegistry,
            &LightingEngineConfig::Default,
        );
        let chunk = cache.chunks[4].get_proto_chunk_mut();
        assert_eq!(chunk.light.sky_light.len(), dimension.height as usize / 16);
        assert!(
            chunk.light.sky_light.iter().all(|section| {
                matches!(section, crate::chunk::format::LightContainer::Empty(0))
            })
        );
        assert_eq!(
            chunk.light.block_light[0].get(8, 1, 8),
            Block::LAVA.default_state.luminance
        );
    }

    #[test]
    fn dimensions_taller_than_their_noise_settings_generate_all_sections() {
        for (dimension, terrain_state) in [
            (
                Dimension::THE_NETHER,
                pumpkin_data::Block::NETHERRACK.default_state.id,
            ),
            (
                Dimension::THE_END,
                pumpkin_data::Block::END_STONE.default_state.id,
            ),
        ] {
            let seed = Seed(42);
            let block_registry = Arc::new(BlockRegistry);
            let world_gen =
                get_world_gen(seed, dimension.clone(), false, Vec::new(), String::new());

            let chunk = generate_single_chunk(
                &world_gen,
                block_registry.as_ref(),
                0,
                0,
                StagedChunkEnum::Full,
            );
            let Chunk::Level(chunk) = chunk else {
                panic!("full generation must return a level chunk");
            };

            assert_eq!(chunk.section.min_y, dimension.min_y);
            assert_eq!(chunk.section.count, dimension.height as usize / 16);
            assert_eq!(
                chunk.light_engine.lock().unwrap().sky_light.len(),
                chunk.section.count
            );

            let dumped = chunk.section.dump_blocks();
            assert!(dumped.contains(&terrain_state));
            let top_section = &dumped[dumped.len() - 16 * 16 * 16..];
            assert!(top_section.iter().all(|&state| state == BlockStateId::AIR));
        }
    }

    #[test]
    fn generate_chunk_should_return() {
        let dimension = Dimension::OVERWORLD;
        let seed = Seed(42);
        let block_registry = Arc::new(BlockRegistry);
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());

        let chunk = generate_single_chunk(
            &world_gen,
            block_registry.as_ref(),
            0,
            0,
            StagedChunkEnum::Full,
        );
        let Chunk::Level(chunk) = chunk else {
            panic!("full generation must return a level chunk");
        };
        let recalculated = chunk.calculate_heightmap();
        let generated = chunk.heightmap.lock().unwrap();
        for x in 0..16 {
            for z in 0..16 {
                for heightmap_type in [
                    ChunkHeightmapType::WorldSurface,
                    ChunkHeightmapType::MotionBlocking,
                    ChunkHeightmapType::MotionBlockingNoLeaves,
                ] {
                    assert_eq!(
                        generated.get(heightmap_type, x, z, chunk.section.min_y),
                        recalculated.get(heightmap_type, x, z, chunk.section.min_y),
                    );
                }
            }
        }
    }

    #[test]
    fn configured_seed_generates_vanilla_ancient_city_chunk() {
        let dimension = Dimension::OVERWORLD;
        let seed = Seed(1_782_124_772_053_846_960);
        let block_registry = Arc::new(BlockRegistry);
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());

        let chunk = generate_single_chunk(
            &world_gen,
            block_registry.as_ref(),
            31,
            -12,
            StagedChunkEnum::Features,
        );
        let super::Chunk::Proto(chunk) = chunk else {
            panic!("features stage should return a proto chunk");
        };

        let mut city_blocks = 0;
        let mut jigsaw_blocks = 0;
        for x in 496..512 {
            for z in -192..-176 {
                for y in -64..320 {
                    let block = chunk
                        .get_block_state(&pumpkin_util::math::vector3::Vector3::new(x, y, z))
                        .to_block_id();
                    if [
                        pumpkin_data::Block::DEEPSLATE_BRICKS.id,
                        pumpkin_data::Block::POLISHED_DEEPSLATE.id,
                        pumpkin_data::Block::REINFORCED_DEEPSLATE.id,
                        pumpkin_data::Block::SCULK.id,
                    ]
                    .contains(&block)
                    {
                        city_blocks += 1;
                    }
                    if block == pumpkin_data::Block::JIGSAW.id {
                        jigsaw_blocks += 1;
                    }
                }
            }
        }

        assert!(
            city_blocks > 0,
            "reference chunk contains no Ancient City blocks"
        );
        assert_eq!(jigsaw_blocks, 0, "jigsaw blocks were not replaced");
    }

    #[test]
    fn seed_zero_generates_the_vanilla_pillager_outpost_chunk() {
        let dimension = Dimension::OVERWORLD;
        let seed = Seed(1_782_124_772_053_846_960);
        let block_registry = Arc::new(BlockRegistry);
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());

        let chunk = generate_single_chunk_with_radius(
            &world_gen,
            block_registry.as_ref(),
            73,
            -82,
            StagedChunkEnum::Spawn,
            16,
        );
        let super::Chunk::Proto(chunk) = chunk else {
            panic!("spawn stage should return a proto chunk");
        };
        let mut outpost_blocks = 0;
        let mut jigsaw_blocks = 0;
        for x in 1168..1184 {
            for z in -1328..-1312 {
                for y in -64..320 {
                    let block = chunk
                        .get_block_state(&pumpkin_util::math::vector3::Vector3::new(x, y, z))
                        .to_block_id();
                    if [
                        pumpkin_data::Block::DARK_OAK_LOG.id,
                        pumpkin_data::Block::DARK_OAK_PLANKS.id,
                        pumpkin_data::Block::DARK_OAK_FENCE.id,
                    ]
                    .contains(&block)
                    {
                        outpost_blocks += 1;
                    }
                    if block == pumpkin_data::Block::JIGSAW.id {
                        jigsaw_blocks += 1;
                    }
                }
            }
        }

        assert!(
            outpost_blocks > 0,
            "reference chunk contains no outpost blocks"
        );
        assert_eq!(jigsaw_blocks, 0, "jigsaw blocks were not replaced");
    }

    #[test]
    fn fixed_seed_generates_vanilla_end_ship_chunk() {
        // Vanilla 26.2 places this seed's ship in chunk (-306, -275).
        let dimension = Dimension::THE_END;
        let seed = Seed(12_345);
        let block_registry = Arc::new(BlockRegistry);
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());
        let chunk = generate_single_chunk_with_radius(
            &world_gen,
            block_registry.as_ref(),
            -306,
            -275,
            StagedChunkEnum::Features,
            16,
        );
        let Chunk::Proto(chunk) = chunk else {
            panic!("features stage should return a proto chunk");
        };
        let mut hash = 0xcbf29ce484222325u64;
        let mut non_air = 0;
        for y in 123..=146 {
            for x in -4896..=-4881 {
                for z in -4400..=-4393 {
                    let state =
                        chunk.get_block_state(&pumpkin_util::math::vector3::Vector3::new(x, y, z));
                    hash ^= u64::from(state.as_u16());
                    hash = hash.wrapping_mul(0x100000001b3);
                    non_air += usize::from(!state.to_state().is_air());
                }
            }
        }
        assert_eq!(non_air, 59);
        // Depends on block state ids, so it moves whenever the registry is renumbered.
        assert_eq!(hash, 0xdbc1_532a_033d_9d9c);
        assert!(chunk.pending_block_entities.iter().any(|nbt| {
            nbt.get_string("id") == Some("minecraft:skull")
                && nbt.get_int("x") == Some(-4888)
                && nbt.get_int("y") == Some(131)
                && nbt.get_int("z") == Some(-4399)
        }));
        assert_eq!(
            chunk
                .pending_block_entities
                .iter()
                .filter(
                    |nbt| nbt.get_string("LootTable") == Some("minecraft:chests/end_city_treasure")
                )
                .count(),
            2
        );
    }

    #[test]
    fn pillager_outpost_features_shape_ground_at_vanilla_height() {
        let dimension = Dimension::OVERWORLD;
        let seed = Seed(1_782_124_772_053_846_960);
        let block_registry = Arc::new(BlockRegistry);
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());

        let chunk = generate_single_chunk(
            &world_gen,
            block_registry.as_ref(),
            73,
            -82,
            StagedChunkEnum::Features,
        );
        let super::Chunk::Proto(chunk) = chunk else {
            panic!("features stage should return a proto chunk");
        };

        for (x, y, z) in [(1173, 70, -1311), (1173, 70, -1305)] {
            let state = chunk.get_block_state(&pumpkin_util::math::vector3::Vector3::new(x, y, z));
            assert_eq!(state.to_block_id(), pumpkin_data::Block::GRASS_BLOCK.id);
        }

        let cage_chunk = generate_single_chunk(
            &world_gen,
            block_registry.as_ref(),
            73,
            -84,
            StagedChunkEnum::Features,
        );
        let super::Chunk::Proto(cage_chunk) = cage_chunk else {
            panic!("features stage should return a proto chunk");
        };
        let state =
            cage_chunk.get_block_state(&pumpkin_util::math::vector3::Vector3::new(1183, 68, -1330));
        assert_eq!(state.to_block_id(), pumpkin_data::Block::GRASS_BLOCK.id);
    }

    /// The blocks of a chunk, always in the same order.
    fn blocks(chunk: &Chunk) -> Vec<BlockStateId> {
        let chunk = match chunk {
            Chunk::Level(chunk) => return chunk.section.dump_blocks(),
            Chunk::Proto(chunk) => chunk,
        };
        let mut blocks = Vec::new();
        for y in -64..320 {
            for x in 0..16 {
                for z in 0..16 {
                    let pos = pumpkin_util::math::vector3::Vector3::new(x, y, z);
                    blocks.push(chunk.get_block_state(&pos));
                }
            }
        }
        blocks
    }

    /// A finished chunk of stone with a building at each edge. The rest of the edge is free,
    /// so trees beside it have room to grow over it.
    fn built_chunk(chunk_x: i32, chunk_z: i32) -> crate::chunk::ChunkData {
        use crate::chunk::format::LightContainer;
        use pumpkin_data::Block;

        let chunk = crate::chunk::ChunkData::empty(chunk_x, chunk_z);
        let edge = |n: usize| n == 0 || n == 15;
        let wall = |n: usize| (4..8).contains(&n);
        let mut placed = Vec::new();
        for x in 0..16usize {
            for z in 0..16usize {
                for y in -64..60 {
                    placed.push((x, y, z, Block::STONE.default_state.id));
                }
                if (edge(x) && wall(z)) || (edge(z) && wall(x)) {
                    for y in 60..90 {
                        placed.push((x, y, z, Block::OAK_PLANKS.default_state.id));
                    }
                }
            }
        }
        chunk.set_blocks_batch(placed);
        let count = chunk.section.count;
        let mut light = chunk.light_engine.lock().unwrap();
        light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        chunk
    }

    /// Trees and ores of new terrain reach into the chunks beside it. A finished chunk can
    /// have a building there.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn new_terrain_changes_nothing_in_the_finished_chunks_beside_it() {
        use crate::chunk_system::Cache;
        use crate::generation::get_world_gen_with_all_settings;
        use crate::world_info::BiomeSource;
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::Block;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Beside {
            /// The same blocks in a chunk that is still being generated.
            Unfinished,
            Finished,
            /// Finished, and back at an earlier stage to be lit again.
            LitAgain,
        }

        let forest = BiomeSource::Fixed {
            biome: "minecraft:forest".into(),
            biome_type: "minecraft:fixed".into(),
        };
        // On land, without structures.
        let world_gen = get_world_gen_with_all_settings(
            Seed(1_782_124_772_053_846_960),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
            None,
            Some(&forest),
            Some(&[]),
        );
        let (mut leaves, mut ores) = (0, 0);
        for (center_x, center_z) in [(73, -82), (73, -84)] {
            for beside in [Beside::Unfinished, Beside::Finished, Beside::LitAgain] {
                let mut cache = Cache::new(center_x - 1, center_z - 1, 3);
                for x in center_x - 1..=center_x + 1 {
                    for z in center_z - 1..=center_z + 1 {
                        let chunk = crate::ProtoChunk::new(x, z, &world_gen);
                        cache.chunks.push(Chunk::Proto(Box::new(chunk)));
                    }
                }
                let light = LightingEngineConfig::Default;
                for stage in [
                    StagedChunkEnum::Biomes,
                    StagedChunkEnum::StructureStart,
                    StagedChunkEnum::StructureReferences,
                ] {
                    cache.advance_all(stage, &world_gen, &BlockRegistry, &light);
                }
                for stage in [
                    StagedChunkEnum::Noise,
                    StagedChunkEnum::Surface,
                    StagedChunkEnum::Carvers,
                ] {
                    assert!(cache.advance(stage, &world_gen, &BlockRegistry, &light));
                }
                for (index, chunk) in cache.chunks.iter_mut().enumerate() {
                    if index == 4 {
                        continue;
                    }
                    let index = index as i32;
                    let data = built_chunk(center_x - 1 + index / 3, center_z - 1 + index % 3);
                    *chunk = if beside == Beside::Finished {
                        Chunk::Level(Arc::new(data))
                    } else {
                        let mut proto = crate::ProtoChunk::from_chunk_data(&data, &world_gen);
                        assert!(proto.finished);
                        proto.finished = beside == Beside::LitAgain;
                        proto.stage = StagedChunkEnum::Features;
                        Chunk::Proto(Box::new(proto))
                    };
                }
                let before: Vec<_> = cache.chunks.iter().map(blocks).collect();
                assert!(cache.advance(
                    StagedChunkEnum::Features,
                    &world_gen,
                    &BlockRegistry,
                    &light
                ));
                for (index, (before, chunk)) in before.iter().zip(&cache.chunks).enumerate() {
                    if index == 4 {
                        continue;
                    }
                    let after = blocks(chunk);
                    if beside != Beside::Unfinished {
                        assert!(*before == after, "{beside:?}: chunk {index} was changed");
                        continue;
                    }
                    for (old, new) in before.iter().zip(&after) {
                        let new = new.to_block_id();
                        leaves += usize::from(
                            new == Block::OAK_LEAVES.id || new == Block::BIRCH_LEAVES.id,
                        );
                        ores += usize::from(
                            *old == Block::STONE.default_state.id && new != Block::STONE.id,
                        );
                    }
                }
            }
        }
        // Without this the terrain had nothing to write there, and the test shows nothing.
        assert!(leaves > 0, "no tree reached into the next chunk");
        assert!(ores > 0, "no ore reached into the next chunk");
    }

    /// A stored chunk without light passes the last stages once more. It is lit there, and
    /// its blocks and its animals stay as they were.
    #[test]
    fn a_finished_chunk_is_lit_again_without_new_animals() {
        use crate::chunk::format::LightContainer;
        use crate::chunk_system::Cache;
        use pumpkin_config::lighting::LightingEngineConfig;

        /// Generation must not ask for animals.
        struct NoAnimals;
        impl WorldPortalExt for NoAnimals {
            fn can_place_at(
                &self,
                block: &pumpkin_data::Block,
                state: &pumpkin_data::BlockState,
                block_accessor: &dyn crate::world::BlockAccessor,
                block_pos: &pumpkin_util::math::position::BlockPos,
            ) -> bool {
                BlockRegistry.can_place_at(block, state, block_accessor, block_pos)
            }

            fn mirror(
                &self,
                block: &pumpkin_data::Block,
                state_id: BlockStateId,
                mirror: pumpkin_data::Mirror,
            ) -> &'static pumpkin_data::BlockState {
                block.mirror(state_id, mirror)
            }

            fn rotate(
                &self,
                block: &pumpkin_data::Block,
                state_id: BlockStateId,
                rotation: pumpkin_data::Rotation,
            ) -> &'static pumpkin_data::BlockState {
                block.rotate(state_id, rotation)
            }

            fn spawn_mobs_for_chunk_generation(
                &self,
                _cache: &mut dyn crate::generation::proto_chunk::GenerationCache,
                _biome: &'static pumpkin_data::chunk::Biome,
                chunk_x: i32,
                chunk_z: i32,
            ) {
                panic!("animals for the finished chunk {chunk_x}, {chunk_z}");
            }
        }

        let world_gen = get_world_gen(
            Seed(42),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut cache = Cache::new(-1, -1, 3);
        for x in -1..=1 {
            for z in -1..=1 {
                let data = built_chunk(x, z);
                let mut proto = crate::ProtoChunk::from_chunk_data(&data, &world_gen);
                proto.stage = StagedChunkEnum::Features;
                for section in &mut proto.light.sky_light {
                    *section = LightContainer::new_empty(0);
                }
                cache.chunks.push(Chunk::Proto(Box::new(proto)));
            }
        }
        for stage in [
            StagedChunkEnum::Features,
            StagedChunkEnum::Lighting,
            StagedChunkEnum::Spawn,
            StagedChunkEnum::Full,
        ] {
            let light = LightingEngineConfig::Default;
            assert!(cache.advance(stage, &world_gen, &NoAnimals, &light));
        }
        let Chunk::Level(chunk) = &cache.chunks[4] else {
            panic!("full generation must return a level chunk");
        };
        assert!(blocks(&cache.chunks[4]) == built_chunk(0, 0).section.dump_blocks());
        assert!(
            chunk
                .light_populated
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        // Y 200 is open sky, Y 8 is inside the stone.
        let light = chunk.light_engine.lock().unwrap();
        assert_eq!(light.sky_light[(200 + 64) / 16].get(8, 8, 8), 15);
        assert_eq!(light.sky_light[(8 + 64) / 16].get(8, 8, 8), 0);
        drop(light);
        let tags = chunk.preserved_tags.lock().unwrap();
        assert!(!tags.child_tags.contains_key("PumpkinFinished"));
    }
}
