//! Validate native light once, before admitting players. No generator or
//! propagation queues are needed by a static server.

use std::{fs, path::Path, sync::atomic::Ordering};

use pumpkin_core::server::MatchTerrain;
use pumpkin_data::{BlockDirection, BlockStateId, chunk::ChunkStatus, dimension::Dimension};
use pumpkin_world::{
    chunk::{
        ChunkData, ChunkLight,
        format::{
            anvil::{CHUNK_COUNT, REGION_SIZE},
            pump::PumpFile,
        },
        io::{
            RegionFile,
            converter::{RegionFormat, parse_region_file_name},
        },
        palette::BlockPalette,
    },
    chunk_system::ChunkPos,
    level::Level,
    lighting::{LightEngine, decayed, sky_descended},
};

use crate::{EngineError, RunningEngine, setup_error};

type PinnedChunks = Vec<(ChunkPos, bool)>;

/// Read only the native location tables, under the match's snapshot lease.
/// The immutable revision index used by deployment is not needed at runtime.
pub(crate) fn match_terrain(
    root: &Path,
    lighting: bool,
) -> Result<(MatchTerrain, PinnedChunks), EngineError> {
    let mut map = atoll_types::play::LitMap::default();
    let mut stored = std::collections::BTreeSet::new();
    let regions = Level::dimension_folder(root, &Dimension::OVERWORLD).join("region");
    if regions.try_exists()? {
        for entry in fs::read_dir(regions)? {
            let entry = entry?;
            let Some((region, RegionFormat::Pump)) =
                entry.file_name().to_str().and_then(parse_region_file_name)
            else {
                continue;
            };
            let file = PumpFile::open_read_only(&entry.path(), region).map_err(setup_error)?;
            for slot in (0..CHUNK_COUNT).filter(|&slot| file.has_chunk(slot)) {
                // A strict, full-bright host only needs to know whether
                // there is any terrain. It has no lit-map size limit.
                if !lighting {
                    return Ok((MatchTerrain::Stored, Vec::new()));
                }
                stored.insert(
                    map.include([region.x, region.y], slot)
                        .map_err(setup_error)?,
                );
            }
        }
    }
    if stored.is_empty() {
        return Ok((MatchTerrain::Empty, Vec::new()));
    }
    Ok((
        MatchTerrain::Lit,
        map.pinned_chunks()
            .map(|[x, z]| (ChunkPos::new(x, z), stored.contains(&[x, z])))
            .collect(),
    ))
}

/// Which part of the overworld a snapshot stores.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Coverage {
    /// No chunk at all.
    Empty,
    /// Chunks, but no complete one at the spawn.
    Elsewhere,
    /// A complete chunk at the spawn.
    Spawn,
}

/// The adapter enables only the overworld. Visit one chunk at a time from the
/// locked base, using the same legacy/canonical path selection as the loader.
/// Return whether the map has chunks and whether a complete one covers the
/// configured spawn.
pub(crate) fn validate_snapshot(
    root: &Path,
    [sx, _, sz]: [i32; 3],
) -> Result<Coverage, EngineError> {
    let spawn = ChunkPos::new(sx.div_euclid(16), sz.div_euclid(16));
    let mut coverage = Coverage::Empty;
    let regions = Level::dimension_folder(root, &Dimension::OVERWORLD).join("region");
    if !regions.try_exists()? {
        return Ok(coverage);
    }
    for entry in fs::read_dir(regions)? {
        let entry = entry?;
        let Some((region, RegionFormat::Pump)) =
            entry.file_name().to_str().and_then(parse_region_file_name)
        else {
            continue;
        };
        let first = |coord: i32| {
            coord
                .checked_mul(REGION_SIZE as i32)
                .ok_or(EngineError::InvalidConfig("region coordinate out of range"))
        };
        let (x, z) = (first(region.x)?, first(region.y)?);
        let file = PumpFile::open_read_only(&entry.path(), region).map_err(setup_error)?;
        for index in 0..CHUNK_COUNT {
            let Some(frame) = file.read_chunk(index).map_err(setup_error)? else {
                continue;
            };
            if coverage == Coverage::Empty {
                coverage = Coverage::Elsewhere;
            }
            let pos = ChunkPos::new(
                x + (index % REGION_SIZE) as i32,
                z + (index / REGION_SIZE) as i32,
            );
            let bytes = PumpFile::decode_chunk(frame).map_err(setup_error)?;
            // Use the live loader's decoder. Native regions can hold either
            // a PCHK payload or current Java NBT from a generated map.
            let chunk = ChunkData::internal_from_bytes(&bytes, pos).map_err(setup_error)?;
            // Generation saves unfinished neighbours. A stored-only worker
            // refuses those tickets before publishing any terrain.
            if chunk.status == ChunkStatus::Full {
                validate_chunk(&chunk)?;
                if pos == spawn {
                    coverage = Coverage::Spawn;
                }
            }
        }
    }
    Ok(coverage)
}

fn validate_chunk(chunk: &ChunkData) -> Result<(), EngineError> {
    let dimension = Dimension::OVERWORLD;
    let count = dimension.height as usize / 16;
    let light = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let blocks = chunk
        .section
        .block_sections
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !chunk.light_populated.load(Ordering::Relaxed)
        || chunk.section.min_y != dimension.min_y
        || blocks.len() != count
        || light.sky_light.len() != count
        || light.block_light.len() != count
    {
        return Err(EngineError::InvalidConfig(
            "lobby requires baked overworld light in every complete chunk",
        ));
    }

    // Skip the common run of empty sections above the map. A source just
    // below an empty section may still light its bottom cells.
    let mut open = true;
    for section in (0..count).rev() {
        open &= blocks[section].non_air_block_count() == 0
            && light.sky_light[section].uniform_level() == Some(15)
            && light.block_light[section].uniform_level() == Some(0);
        if open && (section == 0 || light.block_light[section - 1].uniform_level() == Some(0)) {
            continue;
        }
        for y in section * 16..(section + 1) * 16 {
            for z in 0..16 {
                for x in 0..16 {
                    if !valid_cell(&blocks, &light, x, y, z) {
                        return Err(EngineError::InvalidConfig(
                            "lobby snapshot light disagrees with block opacity, emission or propagation",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

// Check the local fixed point of both vanilla light layers. Incoming light
// across a horizontal chunk edge is bounded by the brightest possible neighbour.
// This keeps validation independent of region order and map size.
fn valid_cell(blocks: &[BlockPalette], light: &ChunkLight, x: usize, y: usize, z: usize) -> bool {
    let at = |x: usize, y: usize, z: usize| {
        (
            blocks[y / 16].get(x, y % 16, z).to_state(),
            light.sky_light[y / 16].get(x, y % 16, z),
            light.block_light[y / 16].get(x, y % 16, z),
        )
    };
    let (state, sky, block) = at(x, y, z);
    if state.opacity == 15 {
        return (sky, block) == (0, state.luminance);
    }
    let (mut expected_sky, mut expected_block, mut outside) = (0, state.luminance, 0);
    for face in BlockDirection::all() {
        let delta = face.to_offset();
        let (nx, ny, nz) = (x as i32 + delta.x, y as i32 + delta.y, z as i32 + delta.z);
        if !(0..16).contains(&nx) || !(0..16).contains(&nz) {
            outside = decayed(15, state.opacity);
            continue;
        }
        if ny < 0 {
            continue;
        }
        let (from, source_sky, source_block) = if ny as usize == blocks.len() * 16 {
            (BlockStateId::AIR.to_state(), 15, 0)
        } else {
            at(nx as usize, ny as usize, nz as usize)
        };
        let opacity =
            if from.use_shape_for_light_occlusion() || state.use_shape_for_light_occlusion() {
                LightEngine::get_light_dampening_into(from, state, face.opposite(), state.opacity)
            } else {
                state.opacity
            };
        expected_block = expected_block.max(decayed(source_block, opacity));
        expected_sky = expected_sky.max(if face == BlockDirection::Up {
            sky_descended(source_sky, opacity)
        } else {
            decayed(source_sky, opacity)
        });
    }
    (expected_sky..=expected_sky.max(outside)).contains(&sky)
        && (expected_block..=expected_block.max(outside)).contains(&block)
}

impl RunningEngine {
    /// Sample the overworld's raw (sky, block) light levels at a block. Each
    /// value is in 0..=15 before time-of-day or weather darkening.
    pub async fn light_at(&self, x: i32, y: i32, z: i32) -> Result<(u8, u8), EngineError> {
        let worlds = self.server.worlds.load_full();
        let level = &worlds.first().ok_or(EngineError::ChunkUnavailable)?.level;
        let pos = ChunkPos::new(x.div_euclid(16), z.div_euclid(16));
        let (x, z) = (x.rem_euclid(16) as usize, z.rem_euclid(16) as usize);
        level
            .try_get_or_fetch_chunk(pos, |chunk| {
                let y = usize::try_from(y.checked_sub(chunk.section.min_y)?).ok()?;
                let light = chunk
                    .light_engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Some((
                    light.sky_light.get(y / 16)?.get(x, y % 16, z),
                    light.block_light.get(y / 16)?.get(x, y % 16, z),
                ))
            })
            .await
            .flatten()
            .ok_or(EngineError::ChunkUnavailable)
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use std::sync::PoisonError;

    use pumpkin_data::Block;
    use pumpkin_world::chunk::format::LightContainer;

    use super::*;
    use crate::{WorldKind, world};

    // Two stone pillars for the collision lanes, plus an isolated opaque
    // emitter above them. In air the block layer is a Manhattan-distance
    // gradient. Each shadowed column has an open neighbour (sky 14).
    fn terrain() -> ChunkData {
        let mut chunk = ChunkData::empty(0, 0);
        for z in [8, 10] {
            for y in [64, 65] {
                chunk.set_block_absolute_y(7, y, z, Block::STONE.default_state.id);
            }
        }
        chunk.set_block_absolute_y(8, 80, 8, Block::GLOWSTONE.default_state.id);
        let light = chunk
            .light_engine
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        light.sky_light = vec![LightContainer::Empty(15); 24].into_boxed_slice();
        light.block_light = vec![LightContainer::Empty(0); 24].into_boxed_slice();
        for (x, z, bottom, top) in [(7, 8, 128, 129), (7, 10, 128, 129), (8, 8, 144, 144)] {
            for y in 0..=top {
                light.sky_light[y / 16].set(x, y % 16, z, if y < bottom { 14 } else { 0 });
            }
        }
        for y in 130_usize..=158 {
            for z in 0_usize..16 {
                for x in 0_usize..16 {
                    let distance = x.abs_diff(8) + y.abs_diff(144) + z.abs_diff(8);
                    light.block_light[y / 16].set(
                        x,
                        y % 16,
                        z,
                        15_u8.saturating_sub(distance as u8),
                    );
                }
            }
        }
        chunk.light_populated.store(true, Ordering::Relaxed);
        chunk
    }

    pub(crate) fn publish(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
        write_snapshot(root, &terrain())
    }

    fn write_snapshot(root: &Path, chunk: &ChunkData) -> Result<(), Box<dyn std::error::Error>> {
        write_row(root, &[chunk])
    }

    fn write_row(root: &Path, chunks: &[&ChunkData]) -> Result<(), Box<dyn std::error::Error>> {
        world::prepare(root, &Default::default(), WorldKind::Void)?;
        let regions = root.join("dimensions/minecraft/overworld/region");
        fs::create_dir_all(&regions)?;
        let pos = ChunkPos::new(0, 0);
        let mut file = PumpFile::open(&regions.join(PumpFile::file_name(pos)), pos)?;
        for chunk in chunks {
            let index =
                pumpkin_world::chunk::io::region_chunk_index(ChunkPos::new(chunk.x, chunk.z));
            let payload = chunk.internal_to_pump_bytes()?;
            file.stage_chunk(index, PumpFile::encode_chunk(payload, &())?);
        }
        file.flush(true)?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lobby_bake_matches_an_independent_arena_light_pass()
    -> Result<(), Box<dyn std::error::Error>> {
        use atoll_world::{Cuboid, MapStore, Platform, chunk::ChunkKind};

        let directory = tempfile::tempdir()?;
        let maps = MapStore::new(atoll_store::Store::open(directory.path().join("maps"))?);
        let cuboid = |min, max, block| Cuboid { min, max, block };
        // Two torch shafts meet the chunk seam. Only the matching slabs
        // admit light. The window also lights the section above the lamp.
        let bottom = "minecraft:oak_slab[type=bottom,waterlogged=false]";
        let top = "minecraft:oak_slab[type=top,waterlogged=false]";
        let mut blocks = vec![
            cuboid([0, 63, 0], [31, 63, 15], "minecraft:stone"),
            cuboid([13, 64, 6], [17, 68, 10], "minecraft:stone"),
            cuboid([15, 79, 4], [15, 79, 4], "minecraft:glowstone"),
            cuboid([16, 79, 4], [16, 79, 4], "minecraft:glass"),
        ];
        for (z, slab) in [(7, bottom), (9, top)] {
            blocks.extend([
                cuboid([14, 65, z], [14, 68, z], "minecraft:air"),
                cuboid([14, 64, z], [14, 64, z], "minecraft:torch"),
                cuboid([15, 64, z], [15, 64, z], bottom),
                cuboid([16, 64, z], [16, 64, z], slab),
            ]);
        }
        let revision = maps
            .stage_lobby(&Platform {
                blocks,
                metadata: Default::default(),
                spawn: [8, 64, 8],
            })?
            .id();
        let mut baked = Vec::new();
        let mut unlit = Vec::new();
        for x in 0..2 {
            let data = maps
                .chunk(revision, "minecraft:overworld", ChunkKind::Terrain, x, 0)?
                .into_data()?;
            let mut chunk = ChunkData::internal_from_bytes(&data.nbt, ChunkPos::new(x, 0))?;
            validate_chunk(&chunk)?;
            // Leave no baked samples for the match to reuse.
            let light = chunk
                .light_engine
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            baked.push(light.clone());
            light.sky_light.fill(LightContainer::Empty(0));
            light.block_light.fill(LightContainer::Empty(0));
            chunk.light_populated.store(false, Ordering::Relaxed);
            unlit.push(chunk);
        }
        let source = directory.path().join("unlit");
        write_row(&source, &[&unlit[0], &unlit[1]])?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        let id = server
            .create_match(crate::MatchTemplate {
                map: "unlit".into(),
                map_id: None,
                revision: 1,
                snapshot: Some(source),
            })
            .await?
            .id;
        let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
        assert_eq!(server.subsystem_work().stored_relights, 2);
        for (x, expected) in baked.iter().enumerate() {
            let actual = world
                .level
                .read_chunk_sync(&ChunkPos::new(x as i32, 0), |chunk| {
                    chunk
                        .light_engine
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                })
                .ok_or("missing match chunk")?;
            for (layer, saved, fresh) in [
                ("sky", &expected.sky_light, &actual.sky_light),
                ("block", &expected.block_light, &actual.block_light),
            ] {
                assert_eq!(saved.len(), fresh.len());
                for (section, (a, b)) in saved.iter().zip(fresh.iter()).enumerate() {
                    for i in 0..4096 {
                        let at = |s: &LightContainer| s.get(i % 16, i / 256, i / 16 % 16);
                        assert_eq!(
                            at(a),
                            at(b),
                            "{layer} chunk {x}, section {section}, cell {i}"
                        );
                    }
                }
            }
        }
        server.close_match(id).await?;
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_candle_goes_dark_across_a_border_and_a_four_chunk_corner()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::position::BlockPos;

        let directory = tempfile::tempdir()?;
        let source = directory.path().join("map");
        let floor = ChunkData::empty(4, 4);
        for z in [8, 15] {
            floor.set_block_absolute_y(15, 63, z, Block::STONE.default_state.id);
        }
        // The two chunks connecting the diagonals are holes in the map,
        // outside the spawn tickets. No player or lookup should have to load them.
        write_row(&source, &[&floor, &ChunkData::empty(5, 5)])?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        let id = server
            .create_match(crate::MatchTemplate {
                map: "corners".into(),
                map_id: None,
                revision: 1,
                snapshot: Some(source),
            })
            .await?
            .id;
        server.start_match(id)?;
        let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
        let sample = |x, z| world.get_block_light_level(&BlockPos::new(x, 64, z));
        let on = crate::game_block_state("minecraft:candle[lit=true]").ok_or("on")?;
        let off = crate::game_block_state("minecraft:candle[lit=false]").ok_or("off")?;
        for (z, far_z, spill) in [(72, 72, 2), (79, 80, 1)] {
            let at = [79, 64, z];
            assert_eq!(sample(80, far_z), Some(0));
            for (state, source, far) in [(on, 3, spill), (off, 0, 0)] {
                let (_, old) = server
                    .commands()
                    .try_enqueue(move |ctx| ctx.set_block_in_match(id, at, state))?
                    .wait()
                    .await?;
                assert!(old.is_some());
                server.commands().try_enqueue(|_| ())?.wait().await?;
                assert_eq!(
                    (sample(79, z), sample(80, far_z)),
                    (Some(source), Some(far))
                );
            }
            let (_, old) = server
                .commands()
                .try_enqueue(move |ctx| {
                    [
                        ctx.set_block_in_match(id, at, on),
                        ctx.set_block_in_match(id, at, off),
                    ]
                })?
                .wait()
                .await?;
            assert_eq!(old, [Some(off), Some(on)]);
            server.commands().try_enqueue(|_| ())?.wait().await?;
            assert_eq!((sample(79, z), sample(80, far_z)), (Some(0), Some(0)));
        }
        server.close_match(id).await?;
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lit_match_pins_the_terrain_and_its_gaps_before_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut settings = crate::Distro::Arena.settings();
        let primary = directory.path().join("primary");
        publish(&primary)?;
        settings.storage.source = Some(primary);
        settings.storage.missing_chunks = crate::MissingChunkPolicy::Reject;
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        let template = |end: i32| -> Result<_, Box<dyn std::error::Error>> {
            let root = directory.path().join(format!("map-{end}"));
            write_row(&root, &[&terrain(), &ChunkData::empty(end, 5)])?;
            Ok(crate::MatchTemplate {
                map: "corners".into(),
                map_id: None,
                revision: 1,
                snapshot: Some(root),
            })
        };
        let error = server.create_match(template(24)?).await.unwrap_err();
        assert!(error.to_string().contains("24 by 24 chunks"), "{error}");
        let id = server.create_match(template(5)?).await?.id;
        let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
        for x in -1..=6 {
            for z in -1..=6 {
                let pos = ChunkPos::new(x, z);
                assert!(world.level.is_chunk_retained(&pos));
                assert!(world.level.is_chunk_loaded(&pos));
            }
        }
        assert!(!world.level.is_chunk_loaded(&ChunkPos::new(7, 7)));
        assert_eq!(world.level.kept_chunk_count(), 0);
        // The ring has sky and no block light. Outside the pinned area the
        // same host still rejects a missing chunk.
        let edge = pumpkin_util::math::position::BlockPos::new(96, 64, 96);
        assert_eq!(world.get_sky_light_level(&edge), 15);
        assert_eq!(world.get_block_light_level(&edge), Some(0));
        let outside = server.match_block(id, [112, 64, 112]).await.unwrap_err();
        assert!(outside.to_string().contains("chunk (7, 7)"), "{outside}");
        server.close_match(id).await?;
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_stored_chunk_reports_its_coordinates_instead_of_timing_out()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("partial");
        let mut unfinished = ChunkData::empty(4, 3);
        unfinished.status = ChunkStatus::Features;
        write_row(&source, &[&terrain(), &unfinished])?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        let opening = server.create_match(crate::MatchTemplate {
            map: "partial".into(),
            map_id: None,
            revision: 1,
            snapshot: Some(source),
        });
        let error = tokio::time::timeout(std::time::Duration::from_secs(20), opening)
            .await?
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("chunk (4, 3)") && error.contains("requires terrain generation"),
            "{error}"
        );
        assert!(server.matches()?.is_empty());
        server.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[cfg(feature = "dynamic-light")]
    async fn arena_reuses_complete_light_and_repairs_partial_layers_before_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        for (case, expected) in [
            ("complete", 0),
            ("block-only", 1),
            ("missing-block", 1),
            ("block-gap", 1),
            ("sky-gap", 1),
        ] {
            let source = directory.path().join(case);
            let mut chunk = terrain();
            let light = chunk
                .light_engine
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            match case {
                "block-only" => {
                    // A generator supplied a nonuniform, approximate block layer.
                    light.sky_light.fill(LightContainer::Empty(0));
                    light.block_light[9].set(9, 0, 8, 2);
                    chunk.light_populated.store(false, Ordering::Relaxed);
                }
                "missing-block" => {
                    // An import retained the completion flag but lost the emitter's layer.
                    light.block_light.fill(LightContainer::Empty(0));
                }
                // Drop just one layer below the emitter, keeping the other intact.
                "block-gap" => light.block_light[8] = LightContainer::Empty(0),
                "sky-gap" => light.sky_light[8] = LightContainer::Empty(0),
                _ => {}
            }
            write_snapshot(&source, &chunk)?;
            let id = server
                .create_match(crate::MatchTemplate {
                    map: case.into(),
                    map_id: None,
                    revision: 1,
                    snapshot: Some(source),
                })
                .await?
                .id;
            let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
            let pos = pumpkin_util::math::position::BlockPos::new(9, 80, 8);
            assert_eq!(world.get_block_light_level(&pos), Some(14), "{case}");
            assert_eq!(world.get_sky_light_level(&pos), 15, "{case}");
            let below = pumpkin_util::math::position::BlockPos::new(9, 79, 8);
            assert_eq!(world.get_block_light_level(&below), Some(13), "{case}");
            assert_eq!(world.get_sky_light_level(&below), 15, "{case}");
            // A missing chunk is initialized air, but the glowstone reaches it.
            let east = pumpkin_util::math::position::BlockPos::new(16, 80, 8);
            assert_eq!(world.get_block_light_level(&east), Some(7), "{case}");
            assert_eq!(server.subsystem_work().stored_relights, expected, "{case}");
            server.close_match(id).await?;
        }
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_marked_layer_can_be_lit_only_from_the_side() -> Result<(), Box<dyn std::error::Error>>
    {
        use pumpkin_util::math::position::BlockPos;

        let directory = tempfile::tempdir()?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        for case in ["side-block", "side-sky"] {
            let source = directory.path().join(case);
            let mut chunk = ChunkData::empty(0, 0);
            chunk.light_populated.store(true, Ordering::Relaxed);
            let light = chunk
                .light_engine
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            light.block_light = vec![LightContainer::Empty(0); 24].into_boxed_slice();
            light.sky_light = vec![LightContainer::Empty(15); 24].into_boxed_slice();
            let (block, sky) = if case == "side-block" {
                // Nothing above or below the gap carries block light. Even
                // the source chunk lacks a bake, so only its blocks can help.
                let east = ChunkData::empty(1, 0);
                east.set_block_absolute_y(7, 72, 8, Block::GLOWSTONE.default_state.id);
                write_row(&source, &[&chunk, &east])?;
                (7, 15)
            } else {
                // Opaque planes seal the top and bottom of the missing sky
                // layer. Open air in the next chunk supplies level 14.
                light.sky_light[8] = LightContainer::Empty(0);
                for x in 0_usize..16 {
                    for z in 0_usize..16 {
                        let distance = x.min(15 - x).min(z).min(15 - z);
                        for y in 0..127 {
                            light.sky_light[y / 16].set(x, y % 16, z, 14 - distance as u8);
                        }
                        light.sky_light[7].set(x, 15, z, 0);
                        light.sky_light[9].set(x, 0, z, 0);
                    }
                }
                chunk.set_blocks_batch([63, 80].into_iter().flat_map(|y| {
                    (0..256).map(move |i| (i % 16, y, i / 16, Block::STONE.default_state.id))
                }));
                write_snapshot(&source, &chunk)?;
                (0, 14)
            };
            let id = server
                .create_match(crate::MatchTemplate {
                    map: case.into(),
                    map_id: None,
                    revision: 1,
                    snapshot: Some(source),
                })
                .await?
                .id;
            let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
            let edge = BlockPos::new(15, 72, 8);
            assert_eq!(world.get_block_light_level(&edge), Some(block), "{case}");
            assert_eq!(world.get_sky_light_level(&edge), sky, "{case}");
            server.close_match(id).await?;
        }
        server.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_strict_host_opens_a_verified_empty_snapshot_as_air()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("empty");
        world::prepare(&source, &Default::default(), WorldKind::Void)?;
        let primary = directory.path().join("primary");
        publish(&primary)?;
        for lighting in [false, true] {
            if lighting && !cfg!(feature = "dynamic-light") {
                continue;
            }
            let mut settings = crate::Distro::Arena.settings();
            settings.data_dir = directory.path().join(format!("arena-{lighting}"));
            settings.storage.source = Some(primary.clone());
            settings.storage.missing_chunks = crate::MissingChunkPolicy::Reject;
            settings.online_mode = false;
            settings.port = 0;
            settings.capabilities.dynamic_light = lighting;
            let server = crate::Engine::start(settings).await?;
            let id = server
                .create_match(crate::MatchTemplate {
                    map: "void".into(),
                    map_id: None,
                    revision: 1,
                    snapshot: Some(source.clone()),
                })
                .await?
                .id;
            let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
            assert!(!world.level.capabilities.dynamic_light);
            assert_eq!(
                world.level.missing_chunks,
                pumpkin_world::level::MissingChunkPolicy::Empty
            );
            assert_eq!(
                server.match_block(id, [160, 64, 160]).await?,
                BlockStateId::AIR.as_u16()
            );
            server.close_match(id).await?;
            server.shutdown().await?;
        }
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_match_without_stored_terrain_stays_bright_on_a_lit_host()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::position::BlockPos;

        let directory = tempfile::tempdir()?;
        let source = directory.path().join("empty");
        world::prepare(&source, &Default::default(), WorldKind::Void)?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        assert!(server.capabilities().dynamic_light);
        for snapshot in [None, Some(source)] {
            let id = server
                .create_match(crate::MatchTemplate {
                    map: "void".into(),
                    map_id: None,
                    revision: 1,
                    snapshot,
                })
                .await?
                .id;
            server.start_match(id)?;
            let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
            let at = BlockPos::new(8, 64, 8);
            assert!(!world.level.capabilities.dynamic_light);
            assert_eq!(world.get_block_light_level(&at), Some(15));
            assert_eq!(world.get_sky_light_level(&at), 15);
            let (_, old) = server
                .commands()
                .try_enqueue(move |ctx| {
                    ctx.set_block_in_match(id, [8, 64, 8], Block::STONE.default_state.id.as_u16())
                })?
                .wait()
                .await?;
            assert!(old.is_some());
            server.commands().try_enqueue(|_| ())?.wait().await?;
            assert_eq!(world.get_block_light_level(&at), Some(15));
            assert_eq!(world.level.work.light_passes.load(Ordering::Relaxed), 0);
            server.close_match(id).await?;
        }
        server.shutdown().await?;
        Ok(())
    }

    #[cfg(feature = "dynamic-light")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lamp_switched_on_and_off_in_one_tick_leaves_no_block_light()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::position::BlockPos;

        let directory = tempfile::tempdir()?;
        let source = directory.path().join("map");
        write_snapshot(&source, &ChunkData::empty(0, 0))?;
        let mut settings = crate::Distro::Arena.settings();
        settings.data_dir = directory.path().join("arena");
        settings.online_mode = false;
        settings.port = 0;
        settings.capabilities.dynamic_light = true;
        let server = crate::Engine::start(settings).await?;
        let id = server
            .create_match(crate::MatchTemplate {
                map: "lamps".into(),
                map_id: None,
                revision: 1,
                snapshot: Some(source),
            })
            .await?
            .id;
        server.start_match(id)?;
        let on = crate::game_block_state("minecraft:redstone_lamp[lit=true]").ok_or("on")?;
        let off = crate::game_block_state("minecraft:redstone_lamp[lit=false]").ok_or("off")?;
        let (_, previous) = server
            .commands()
            .try_enqueue(move |ctx| {
                [
                    ctx.set_block_in_match(id, [2, 64, 2], on),
                    ctx.set_block_in_match(id, [2, 64, 2], off),
                    ctx.set_block_in_match(id, [13, 64, 13], on),
                ]
            })?
            .wait()
            .await?;
        let air = Some(BlockStateId::AIR.as_u16());
        assert_eq!(previous, [air, Some(on), air]);
        // Wait for the simulation phase. The distant lamp proves the flood ran.
        server.commands().try_enqueue(|_| ())?.wait().await?;
        let world = server.arena.as_ref().ok_or("no arena")?.world(id)?;
        let at = |x, z| world.get_block_light_level(&BlockPos::new(x, 64, z));
        assert_eq!((at(13, 13), at(12, 13)), (Some(15), Some(14)));
        assert_eq!((at(2, 2), at(3, 2)), (Some(0), Some(0)));
        drop(world);
        server.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refuse_unlit_snapshot_before_startup() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("published");
        let chunk = terrain();
        chunk.light_populated.store(false, Ordering::Relaxed);
        write_snapshot(&source, &chunk)?;
        let mut settings = crate::Distro::Lobby.settings();
        settings.storage.source = Some(source);
        settings.data_dir = directory.path().join("instance");
        settings.online_mode = false;
        settings.port = 0;
        assert!(matches!(
            crate::Engine::start(settings).await,
            Err(EngineError::InvalidConfig(reason)) if reason.contains("baked overworld light")
        ));
        Ok(())
    }

    #[test]
    fn check_coverage_of_the_spawn_chunk() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        publish(directory.path())?;
        let covered = |spawn| validate_snapshot(directory.path(), spawn);
        assert_eq!(covered([15, 64, 0])?, Coverage::Spawn);
        assert_eq!(covered([-1, 64, 0])?, Coverage::Elsewhere);
        Ok(())
    }

    #[test]
    fn reject_missing_and_inconsistent_layers() -> Result<(), EngineError> {
        let mut chunk = terrain();
        validate_chunk(&chunk)?;
        chunk.light_populated.store(false, Ordering::Relaxed);
        assert!(validate_chunk(&chunk).is_err());
        chunk.light_populated.store(true, Ordering::Relaxed);
        // Even a well-formed 4-bit array can be wrong for these blocks.
        chunk
            .light_engine
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .block_light[9]
            .set(9, 0, 8, 13);
        assert!(validate_chunk(&chunk).is_err());
        let light = chunk
            .light_engine
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        light.block_light[9].set(9, 0, 8, 14);
        light.sky_light[8].set(7, 1, 8, 15);
        assert!(validate_chunk(&chunk).is_err());
        Ok(())
    }
}
