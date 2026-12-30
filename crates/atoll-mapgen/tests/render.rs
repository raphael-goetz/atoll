//! Exercise the public snapshot, compiler, render and streaming boundaries.
//! Fixtures are generated here from scratch. No client archive is required.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    path::PathBuf,
    time::Instant,
};

use atoll_mapgen::{
    Error, RenderConfig, RenderReport, ThumbnailPreset, TileRef, VanillaSource, render,
    render_step,
    wire::{ABSENT, CORRUPT, Detail, EMPTY, OCCUPIED, Surface, TERRAIN, UNSUPPORTED},
};
use atoll_pack::compiler::{CompileOptions, CompiledPack, Overlay, Target, compile};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::ContentId;
use atoll_world::{
    Cuboid, Dependencies, MapMetadata, MapStore, Marker, Placement, Platform, Position,
};
use flate2::{Compression, write::GzEncoder};
use serde_json::json;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
type Row<'a> = (i32, &'a [(u8, &'a str)]);

const DIMENSION: &str = "minecraft:overworld";
const SOLID: &str = "demo:solid";
const CUTOUT: &str = "demo:mask";
const GLASS: &str = "demo:glass";
const COLOR: [u8; 4] = [103, 37, 178, 255];

// One 16³ section. Sparse blocks occupy a single row at Y=5 and Z=6.
// The low four bits carry the first palette index of each big-endian long.
fn chunk(blocks: &[(u8, &str)], repeat_row: bool) -> Vec<u8> {
    let mut palette = vec!["minecraft:air"];
    let mut word = 0u64;
    for &(x, name) in blocks {
        let index = palette.iter().position(|&n| n == name).unwrap_or_else(|| {
            palette.push(name);
            palette.len() - 1
        });
        word |= (index as u64) << (x * 4);
    }
    let mut bytes = b"\x0a\0\0\x09\0\x08sections\x0a\0\0\0\x01\x01\0\x01Y\0".to_vec();
    bytes.extend(b"\x0a\0\x0cblock_states\x09\0\x07palette\x0a");
    bytes.extend((palette.len() as i32).to_be_bytes());
    for name in palette {
        bytes.extend(b"\x08\0\x04Name");
        bytes.extend((name.len() as u16).to_be_bytes());
        bytes.extend(name.as_bytes());
        bytes.push(0);
    }
    bytes.extend(b"\x0c\0\x04data\0\0\x01\0");
    for i in 0..256 {
        bytes.extend(
            if repeat_row || i == 5 * 16 + 6 {
                word
            } else {
                0
            }
            .to_be_bytes(),
        );
    }
    bytes.push(0);
    bytes.extend(b"\x07\0\x0aBlockLight\0\0\x08\0");
    bytes.extend([0x55; 2048]);
    bytes.extend(b"\x07\0\x08SkyLight\0\0\x08\0");
    // Opaque blocks have no sky light inside. Their exposed top faces see
    // sky 11 in the air immediately above the row.
    let mut sky = [0xbb; 2048];
    let row = (5 * 16 + 6) * 8;
    sky[row..row + 8].fill(0);
    bytes.extend(sky);
    bytes.extend([0, 0]);
    bytes
}

// Stage an independent tree, then bind its terrain to the preceding revision
// and the same frozen dependencies. Verify the resulting graph before use.
fn stage(
    store: &Store,
    rows: &[Row<'_>],
    pack: &CompiledPack,
    parent: Option<BlobId>,
) -> Result<BlobId> {
    stage_sections(store, rows, pack, parent, false)
}

fn stage_sections(
    store: &Store,
    rows: &[Row<'_>],
    pack: &CompiledPack,
    parent: Option<BlobId>,
    repeat_row: bool,
) -> Result<BlobId> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("region"))?;
    let mut level = GzEncoder::new(Vec::new(), Compression::fast());
    level.write_all(b"\x0a\0\0\x03\0\x0bDataVersion")?;
    level.write_all(&atoll_world::DATA_VERSION.to_be_bytes())?;
    level.write_all(&[0])?;
    fs::write(root.join("level.dat"), level.finish()?)?;
    let mut regions = BTreeMap::new();
    for &(x, blocks) in rows {
        let bytes = regions
            .entry(x.div_euclid(32))
            .or_insert_with(|| vec![0u8; 8192]);
        let offset = bytes.len() / 4096;
        let slot = 4 * x.rem_euclid(32) as usize;
        let payload = chunk(blocks, repeat_row);
        let sectors = (payload.len() + 5).div_ceil(4096);
        let entry = ((offset << 8) | sectors) as u32;
        bytes[slot..slot + 4].copy_from_slice(&entry.to_be_bytes());
        bytes.extend((payload.len() as u32 + 1).to_be_bytes());
        bytes.push(3); // uncompressed Anvil
        bytes.extend(payload);
        bytes.resize((offset + sectors) * 4096, 0);
    }
    for (x, bytes) in regions {
        fs::write(root.join(format!("region/r.{x}.0.mca")), bytes)?;
    }
    let maps = MapStore::new(store.clone());
    let imported = maps.stage_directory(root)?;
    let mut manifest = maps.manifest(imported.id())?;
    manifest.parents = parent.into_iter().collect();
    manifest.dependencies = pins(store, pack)?;
    let id = store.blobs().put(&serde_json::to_vec(&manifest)?)?;
    Ok(maps.verify(id)?.id())
}

#[test]
fn sparse_and_dense_step_costs_and_checkpoint_replay() -> Result {
    let row: Vec<_> = (0..16).map(|x| (x, SOLID)).collect();
    for dense in [false, true] {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let revision = stage_sections(
            &store,
            &[(0, &row), (1, &row)],
            &pack(&store, COLOR)?,
            None,
            dense,
        )?;
        let config = RenderConfig::default();
        let (plan, _) = render_step(&store, revision, &config, None)?;
        let mut checkpoint = plan;
        let mut metrics = Vec::new();
        // This fixture has exactly one tile per level. Each level ends a batch.
        for level in 0..=config.levels {
            let start = Instant::now();
            let (next, percent) = render_step(&store, revision, &config, Some(checkpoint))?;
            metrics.push((level, start.elapsed()));
            assert!(percent < 100);
            if level == 0 {
                assert_eq!(
                    render_step(&store, revision, &config, Some(plan))?,
                    (next, percent)
                );
            }
            checkpoint = next;
        }
        let (id, percent) = render_step(&store, revision, &config, Some(checkpoint))?;
        assert_eq!(percent, 100);
        let result: RenderReport = serde_json::from_slice(&store.blobs().get(id)?)?;
        let detail = detail(&store, &result, 0)?;
        // Two adjacent sections form a 32 × 16 × 16 solid or a 32 × 1 × 1 bar.
        assert_eq!(detail.passes[0].len(), if dense { 2560 } else { 130 });
        for (level, elapsed) in metrics {
            let bytes = tile(&result, level, 0).bytes;
            println!("dense={dense} level={level} elapsed={elapsed:.3?} bytes={bytes}");
        }
    }
    Ok(())
}

fn pins(store: &Store, pack: &CompiledPack) -> Result<Dependencies> {
    pack.manifest.verify(&pack.zip, &pack.registry)?;
    Ok(Dependencies {
        pack: Some(store.blobs().put(&pack.zip)?),
        registry: Some(store.blobs().put(&pack.registry)?),
        ..Default::default()
    })
}

fn png(color: [u8; 4], cutout: bool) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    let mut pixels = color.repeat(4);
    if cutout {
        pixels[3] = 0;
    }
    writer.write_image_data(&pixels)?;
    writer.finish()?;
    Ok(bytes)
}

fn pack(store: &Store, color: [u8; 4]) -> Result<CompiledPack> {
    pack_with_solid(store, png(color, false)?)
}

fn pack_with_solid(store: &Store, solid: Vec<u8>) -> Result<CompiledPack> {
    let mut overlay = Overlay::default();
    let faces = ["up", "down", "north", "south", "west", "east"]
        .map(|side| (side, json!({"texture":"#image","cullface":side})));
    let faces = BTreeMap::from(faces);
    for (name, pixels) in [
        ("solid", solid),
        ("mask", png([74, 166, 29, 255], true)?),
        ("glass", png([3, 186, 233, 128], false)?),
    ] {
        let model = format!("demo:block/{name}");
        overlay.files.insert(
            format!("assets/demo/blockstates/{name}.json"),
            serde_json::to_vec(&json!({"variants":{"":{"model":model}}}))?,
        );
        overlay.files.insert(
            format!("assets/demo/models/block/{name}.json"),
            serde_json::to_vec(&json!({
                "textures":{"image":model},
                "elements":[{"from":[0,0,0],"to":[16,16,16],"faces":faces}]
            }))?,
        );
        overlay
            .files
            .insert(format!("assets/demo/textures/block/{name}.png"), pixels);
    }
    let mut options = CompileOptions::new(Target::Java26_4_1);
    options.overlays = std::slice::from_ref(&overlay);
    Ok(compile(&Default::default(), store.blobs(), options)?)
}

fn tile(report: &RenderReport, level: u8, x: i32) -> &TileRef {
    report
        .tiles
        .iter()
        .find(|r| {
            r.tile.dimension == DIMENSION && r.tile.level == level && r.tile.x == x && r.tile.z == 0
        })
        .unwrap_or_else(|| panic!("missing tile at level {level}, x={x}"))
}

fn detail(store: &Store, report: &RenderReport, x: i32) -> Result<Detail> {
    let reference = tile(report, 0, x);
    let bytes = store.blobs().get(reference.blob)?;
    assert_eq!(bytes.len() as u64, reference.bytes);
    let decoded = Detail::decode(&bytes)?;
    assert_eq!(decoded.grid, [x, 0]);
    assert!(Detail::decode(&bytes[..bytes.len() - 1]).is_err());
    Ok(decoded)
}

fn surface(store: &Store, report: &RenderReport, level: u8, x: i32) -> Result<Surface> {
    let bytes = store.blobs().get(tile(report, level, x).blob)?;
    let decoded = Surface::decode(&bytes)?;
    assert_eq!(decoded.level, level);
    assert_eq!(decoded.grid, [x, 0]);
    assert!(Surface::decode(&bytes[..bytes.len() - 1]).is_err());
    Ok(decoded)
}

#[test]
fn shared_faces_and_samples_survive_chunk_tile_and_level_boundaries() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let rows: &[Row<'_>] = &[
        (0, &[(15, SOLID)]),
        (1, &[(0, SOLID), (15, SOLID)]),
        (2, &[(0, SOLID)]),
        (8, &[]),
        (15, &[(15, SOLID)]),
        (16, &[(0, SOLID)]),
    ];
    let revision = stage(&store, rows, &pack(&store, COLOR)?, None)?;
    let config = RenderConfig::default();
    let report = render(&store, revision, &config)?;
    assert_eq!(report.changed_chunks.len(), rows.len());
    let west = detail(&store, &report, 0)?;
    let east = detail(&store, &report, 1)?;
    assert_eq!(west.passes[0].len(), 15);
    assert_eq!(east.passes[0].len(), 5);
    for (mesh, seam) in [(&west, 16.), (&west, 32.), (&east, 0.)] {
        assert!(
            !mesh.passes[0]
                .iter()
                .any(|face| { face.vertices.iter().all(|v| v.position[0] == seam) })
        );
    }
    assert!(
        west.passes[0]
            .iter()
            .flat_map(|f| f.vertices)
            .any(|v| v.light == 0xb5)
    );
    assert!(west.atlas.as_chunks::<4>().0.contains(&COLOR));
    let left = surface(&store, &report, 1, 0)?;
    let right = surface(&store, &report, 1, 1)?;
    for z in 0..=256 {
        assert_eq!(left.get(256, z), right.get(0, z));
    }
    let sample = left.get(256, 6).ok_or("missing shared sample")?;
    assert_eq!(
        (sample.flags, sample.height, sample.light),
        (OCCUPIED, 6., 0xb5)
    );
    assert_eq!(sample.rgba, COLOR);
    assert_eq!(left.get(128, 6).ok_or("missing empty sample")?.flags, EMPTY);
    assert_eq!(
        left.get(64, 6).ok_or("missing absent sample")?.flags,
        ABSENT
    );
    for level in [2, 3] {
        let coarse = surface(&store, &report, level, 0)?;
        let scale = 1 << (level - 1);
        let mixed = coarse
            .get(256 / scale, 6 / scale)
            .ok_or("missing coarse sample")?;
        assert_eq!(mixed.flags, OCCUPIED | EMPTY);
        assert_eq!(mixed.height, 6.);
        assert_eq!(
            coarse
                .get(64 / scale, 6 / scale)
                .ok_or("missing coarse hole")?
                .flags,
            ABSENT
        );
    }
    let image = image::load_from_memory(&store.blobs().get(report.thumbnail)?)?.into_rgba8();
    assert!(image.pixels().any(|p| p[3] > 0));
    let repeated = render(&store, revision, &config)?;
    assert_eq!(repeated.thumbnail, report.thumbnail);
    assert_eq!(repeated.isometric, report.isometric);
    let angled = report.isometric.ok_or("missing isometric preview")?;
    assert_ne!(angled, report.thumbnail);
    let image = image::load_from_memory(&store.blobs().get(angled)?)?.into_rgba8();
    assert!(image.pixels().any(|p| p[3] > 0));
    assert_ne!(
        report.thumbnail_key(ThumbnailPreset::Overhead)?,
        report.thumbnail_key(ThumbnailPreset::Isometric)?
    );
    Ok(())
}

/// A writer leaves out the sky light of sections in full daylight above the
/// last one that is not, and of completely dark ones below it.
#[test]
fn missing_sky_light_is_open_above_the_last_array_and_dark_below_it() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let stone = |min, max| Cuboid {
        min,
        max,
        block: "minecraft:stone",
    };
    let platform = Platform {
        blocks: vec![
            // It fills one tile, so that all its sides face another one.
            stone([0, 63, 0], [31, 63, 31]),
            // Daylight reaches 15 blocks below a roof and never the hall.
            stone([64, 100, 0], [111, 100, 47]),
            stone([80, 63, 16], [95, 63, 31]),
        ],
        spawn: [0, 64, 0],
        metadata: MapMetadata::default(),
    };
    let revision = MapStore::new(store.clone()).stage_platform(&platform)?.id();
    let report = render(&store, revision, &RenderConfig::default())?;
    // The top of a floor block and its four sides end at Y=64.
    let light = |x| -> Result<Vec<u8>> {
        Ok(detail(&store, &report, x)?.passes[0]
            .iter()
            .filter(|face| face.vertices.iter().any(|v| v.position[1] == 64.))
            .map(|face| face.vertices[0].light)
            .collect())
    };
    let (field, hall) = (light(0)?, light(2)?);
    assert_eq!(
        (field.len(), hall.len()),
        (32 * 32 + 4 * 32, 16 * 16 + 4 * 16)
    );
    assert!(field.iter().all(|&light| light == 0xf0), "{field:x?}");
    assert!(hall.iter().all(|&light| light == 0), "{hall:x?}");
    let above = surface(&store, &report, 1, 0)?;
    let sample = above.get(0, 0).ok_or("missing field sample")?;
    assert_eq!((sample.height, sample.light), (64., 0xf0));
    Ok(())
}

#[test]
fn separates_alpha_passes_and_contains_missing_and_oversized_geometry() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let revision = stage(
        &store,
        &[
            (0, &[(3, SOLID), (6, CUTOUT), (9, GLASS)]),
            (2, &[(2, "demo:missing")]),
        ],
        &pack(&store, COLOR)?,
        None,
    )?;
    let mut config = RenderConfig::default();
    assert_eq!(config.memory_bytes, 512 << 20);
    let report = render(&store, revision, &config)?;
    let mesh = detail(&store, &report, 0)?;
    assert_eq!(mesh.passes.each_ref().map(Vec::len), [6, 6, 6]);
    let materials: BTreeSet<_> = mesh
        .passes
        .iter()
        .flatten()
        .map(|face| face.material)
        .collect();
    assert_eq!(materials.len(), 3);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.tile.as_ref() == Some(&tile(&report, 0, 1).tile)
                && d.message.contains("demo:missing"))
    );
    assert_eq!(
        detail(&store, &report, 1)?
            .passes
            .iter()
            .map(Vec::len)
            .sum::<usize>(),
        6
    );
    config.max_quads = 6;
    let bounded = render(&store, revision, &config)?;
    assert!(
        bounded
            .diagnostics
            .iter()
            .any(|d| d.tile.as_ref() == Some(&tile(&bounded, 0, 0).tile))
    );
    let count = detail(&store, &bounded, 0)?
        .passes
        .iter()
        .map(Vec::len)
        .sum::<usize>();
    assert!((1..=config.max_quads).contains(&count));
    assert_eq!(tile(&bounded, 0, 1).blob, tile(&report, 0, 1).blob);
    config.memory_bytes = 1024;
    assert!(matches!(
        render(&store, revision, &config),
        Err(Error::Budget)
    ));
    Ok(())
}

#[test]
fn corrupt_unsupported_absent_and_air_are_distinct_through_the_pyramid() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let base = stage(
        &store,
        &[(0, &[]), (1, &[]), (2, &[])],
        &pack(&store, COLOR)?,
        None,
    )?;
    let mut manifest = maps.manifest(base)?;
    // Simulate records that have become unreadable to the running decoder
    // since capture. The index and every immutable object remain intact.
    let index = manifest
        .regions
        .get_mut("region/r.0.0.mca")
        .ok_or("missing fixture region")?;
    let mut region = maps.index(*index)?;
    region.slots.get_mut(&1).ok_or("missing fixture slot")?.blob =
        store.blobs().put(b"invalid NBT")?;
    region.slots.get_mut(&2).ok_or("missing fixture slot")?.blob = store
        .blobs()
        .put(b"\x0a\0\0\x03\0\x0bDataVersion\x7f\xff\xff\xff\0")?;
    *index = store.blobs().put(&serde_json::to_vec(&region)?)?;
    let revision = store.blobs().put(&serde_json::to_vec(&manifest)?)?;
    let report = render(&store, revision, &RenderConfig::default())?;
    for level in 1..=3 {
        let surface = surface(&store, &report, level, 0)?;
        for (x, expected) in [(0, EMPTY), (16, CORRUPT), (32, UNSUPPORTED), (48, ABSENT)] {
            let sample = surface.get(x >> (level - 1), 0).ok_or("missing coverage")?;
            assert_eq!(sample.flags, expected);
            assert_eq!(sample.rgba[3], 0);
        }
    }
    Ok(())
}

fn client_archive(pack: CompiledPack) -> Result<Vec<u8>> {
    let mut jar = zip::ZipWriter::new_append(std::io::Cursor::new(pack.zip))?;
    for (name, value) in [
        ("version.json", json!({"id": atoll_world::GAME_VERSION})),
        (
            "assets/minecraft/blockstates/stone.json",
            json!({"variants":{"":{"model":"block/stone"}}}),
        ),
        (
            "assets/minecraft/models/block/stone.json",
            json!({"textures":{"all":"block/stone"}}),
        ),
    ] {
        jar.start_file(name, zip::write::SimpleFileOptions::DEFAULT)?;
        serde_json::to_writer(&mut jar, &value)?;
    }
    jar.start_file(
        "assets/minecraft/textures/block/stone.png",
        zip::write::SimpleFileOptions::DEFAULT,
    )?;
    jar.write_all(&png([117, 119, 123, 255], false)?)?;
    Ok(jar.finish()?.into_inner())
}

#[test]
fn picture_atlas_leaves_out_a_large_sprite_without_losing_the_cards() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let mut large = Vec::new();
    let mut encoder = png::Encoder::new(&mut large, 256, 256);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&COLOR.repeat(256 * 256))?;
    writer.finish()?;
    let pack = pack_with_solid(&store, large)?;
    let base = stage(&store, &[(0, &[(4, SOLID)])], &pack, None)?;
    let revision = MapStore::new(store.clone())
        .stage_dependencies(base, Dependencies::default())?
        .id();
    let path = dir.path().join("client.jar");
    fs::write(&path, client_archive(pack)?)?;
    let report = render(
        &store,
        revision,
        &RenderConfig {
            vanilla: VanillaSource::Local { path },
            ..Default::default()
        },
    )?;
    assert!(report.isometric.is_some());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.message.contains("average color"))
    );
    assert_eq!(
        store.blobs().get(report.atlas.ok_or("missing atlas")?)?,
        b"ATMA\x01\0\0\0"
    );
    let tile = detail(&store, &report, 0)?;
    assert_eq!(
        tile.materials[usize::from(tile.passes[0][0].material)].average,
        COLOR
    );
    Ok(())
}

#[test]
fn local_client_pixels_stay_private_and_project_overrides_win() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let project = [31, 27, 249, 255];
    let base = stage(&store, &[(0, &[(4, SOLID)])], &pack(&store, project)?, None)?;
    let client_only = maps.stage_dependencies(base, Dependencies::default())?.id();
    let path = dir.path().join("original-fixture.jar");
    fs::write(&path, client_archive(pack(&store, COLOR)?)?)?;
    let config = RenderConfig {
        vanilla: VanillaSource::Local { path },
        ..Default::default()
    };
    let report = render(&store, client_only, &config)?;
    for image in [report.thumbnail, report.isometric.ok_or("missing angle")?] {
        let png = store.blobs().get(image)?;
        let rgba = image::load_from_memory(&png)?.into_rgba8();
        assert_eq!(rgba.dimensions(), (512, 512));
        assert!(rgba.pixels().any(|p| p[3] == 0));
        assert!(
            rgba.pixels()
                .any(|p| p[2] > p[0] && p[0] > p[1] && p[3] == 255)
        );
    }
    let cached = render(&store, client_only, &config)?;
    assert_eq!(cached.thumbnail, report.thumbnail);
    assert_eq!(cached.isometric, report.isometric);
    let private = detail(&store, &report, 0)?;
    let sprite = &private.materials[usize::from(private.passes[0][0].material)];
    assert_eq!(
        sprite.vanilla_path.as_deref(),
        Some("assets/demo/textures/block/solid.png")
    );
    assert_eq!(sprite.rect, [0; 4]);
    assert!(!private.atlas.as_chunks::<4>().0.contains(&COLOR));
    let atlas = store
        .blobs()
        .get(report.atlas.ok_or("missing private atlas")?)?;
    // All six faces share one 2x2 sprite. Neither of the other two sprites
    // present in this client should appear in the report.
    assert_eq!(&atlas[..8], b"ATMA\x01\0\x01\0");
    assert_eq!(&atlas[8..72], sprite.id.to_string().as_bytes());
    assert_eq!(&atlas[72..76], &[2, 0, 2, 0]);
    assert_eq!(&atlas[76..], &COLOR.repeat(4));
    let replaced = render(&store, base, &config)?;
    assert_eq!(
        store
            .blobs()
            .get(replaced.atlas.ok_or("missing empty atlas")?)?,
        b"ATMA\x01\0\0\0"
    );
    assert!(
        render(&store, base, &RenderConfig::default())?
            .atlas
            .is_none()
    );
    let overridden = detail(&store, &replaced, 0)?;
    let sprite = &overridden.materials[usize::from(overridden.passes[0][0].material)];
    assert!(sprite.vanilla_path.is_none());
    assert!(overridden.atlas.as_chunks::<4>().0.contains(&project));
    Ok(())
}

fn changed(before: &RenderReport, after: &RenderReport) -> BTreeSet<(u8, i32)> {
    assert_eq!(before.tiles.len(), after.tiles.len());
    before
        .tiles
        .iter()
        .filter_map(|r| {
            let id = &r.tile;
            let next = tile(after, id.level, id.x);
            if r.key == next.key {
                assert_eq!(r.blob, next.blob);
                None
            } else {
                Some((id.level, id.x))
            }
        })
        .collect()
}

#[test]
fn edits_invalidate_only_the_sampled_seam_and_ancestors() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let original = pack(&store, COLOR)?;
    let mut rows: [Row<'_>; 5] = [
        (0, &[(4, SOLID)]),
        (1, &[(15, SOLID)]),
        (2, &[(0, SOLID)]),
        (16, &[(5, CUTOUT)]),
        (145, &[(6, CUTOUT)]),
    ];
    let base = stage(&store, &rows, &original, None)?;
    let config = RenderConfig::default();
    let before = render(&store, base, &config)?;
    // Both chunks on the seam are inputs to the broad lookup. Changing a
    // different cell in one of them must not invalidate the adjacent mesh.
    rows[1] = (1, &[(4, SOLID), (15, SOLID)]);
    let interior = stage(&store, &rows, &original, Some(base))?;
    let inside = render(&store, interior, &config)?;
    assert_eq!(
        changed(&before, &inside),
        BTreeSet::from([(0, 0), (1, 0), (2, 0), (3, 0)])
    );
    let expected = BTreeSet::from([(0, 0), (0, 1), (1, 0), (2, 0), (3, 0)]);
    rows[1] = (1, &[]);
    let edited = stage(&store, &rows, &original, Some(base))?;
    let after = render(&store, edited, &config)?;
    assert_eq!(after.changed_chunks.len(), 1);
    assert_eq!(after.changed_chunks[0].x, 1);
    assert_eq!(changed(&before, &after), expected);
    assert_eq!(detail(&store, &after, 1)?.passes[0].len(), 6);

    // Reconstruct from the immutable inputs in a store with no cache.
    let fresh = tempfile::tempdir()?;
    let clean = Store::open(fresh.path())?;
    let clean_base = stage(&clean, &rows, &original, None)?;
    let clean_after = render(&clean, clean_base, &config)?;
    assert!(changed(&after, &clean_after).is_empty());
    assert_eq!(after.thumbnail, clean_after.thumbnail);
    assert_eq!(after.isometric, clean_after.isometric);

    let recolored = pack(&store, [200, 45, 38, 255])?;
    let replacement = maps
        .stage_dependencies(base, pins(&store, &recolored)?)?
        .id();
    let refreshed = render(&store, replacement, &config)?;
    assert!(refreshed.changed_chunks.is_empty());
    assert_eq!(changed(&before, &refreshed), expected);
    assert_ne!(before.thumbnail, refreshed.thumbnail);
    assert_ne!(before.isometric, refreshed.isometric);
    assert_ne!(
        before.thumbnail_key(ThumbnailPreset::Isometric)?,
        refreshed.thumbnail_key(ThumbnailPreset::Isometric)?
    );

    let mut metadata = maps.metadata(base)?;
    metadata.markers.insert(
        "start".into(),
        Marker {
            position: Position {
                dimension: DIMENSION.into(),
                xyz: [4., 6., 6.],
            },
            label: "Start".into(),
            public: false,
        },
    );
    let annotated = maps.stage_metadata(base, &metadata)?.id();
    let unchanged = render(&store, annotated, &config)?;
    assert!(unchanged.changed_chunks.is_empty());
    assert!(changed(&before, &unchanged).is_empty());
    assert_eq!(unchanged.thumbnail, before.thumbnail);
    assert_eq!(unchanged.isometric, before.isometric);
    assert_ne!(
        unchanged.thumbnail_key(ThumbnailPreset::Overhead)?,
        before.thumbnail_key(ThumbnailPreset::Overhead)?
    );
    Ok(())
}

#[test]
fn negative_grid_overlap_reduces_the_same_footprint_at_every_level() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let frozen = pack(&store, COLOR)?;
    let revision = stage(
        &store,
        &[(-1, &[(15, SOLID)]), (0, &[(0, SOLID), (1, GLASS)])],
        &frozen,
        None,
    )?;
    let config = RenderConfig {
        levels: 4,
        ..Default::default()
    };
    let initial = render(&store, revision, &config)?;
    for level in 1..=4 {
        let west = surface(&store, &initial, level, -1)?;
        let east = surface(&store, &initial, level, 0)?;
        for z in 0..=256 {
            assert_eq!(west.get(256, z), east.get(0, z));
        }
        assert_ne!(
            west.get(256, 6 >> (level - 1))
                .ok_or("missing overlap")?
                .flags
                & OCCUPIED,
            0
        );
    }
    // Removing the final saved chunk on a side removes its whole branch.
    let removed = stage(&store, &[(-1, &[(15, SOLID)])], &frozen, Some(revision))?;
    let next = render(&store, removed, &config)?;
    assert_eq!(next.changed_chunks.len(), 1);
    assert_eq!(next.changed_chunks[0].x, 0);
    assert_eq!(next.tiles.len(), 5);
    for level in 1..=4 {
        let west = surface(&store, &next, level, -1)?;
        assert_eq!(
            west.get(256, 6 >> (level - 1))
                .ok_or("missing overlap")?
                .flags,
            ABSENT
        );
    }
    Ok(())
}

fn panel(store: &Store, color: [u8; 4]) -> Result<(CompiledPack, Placement)> {
    let asset = ContentId::generate();
    let item = ContentId::generate();
    let revision = store.blobs().put(&serde_json::to_vec(&json!({
        "meta":{"format_version":"5.0"}, "resolution":{"width":16,"height":16},
        "textures":[{"name":"panel.png","relative_path":"textures/panel.png"}],
        "outliner":[{"uuid":"frame","name":"frame","origin":[0,0,0],"children":["panel"]}],
        "elements":[{"uuid":"panel","from":[0,0,0],"to":[16,8,2],
                     "faces":{"north":{"texture":0,"uv":[0,0,16,8]}}}]
    }))?)?;
    let represented = store.blobs().put(
        br#"{"parent":"minecraft:item/generated","textures":{"layer0":"minecraft:item/paper"}}"#,
    )?;
    let texture = store.blobs().put(&png(color, false)?)?;
    let content = serde_json::from_value(json!({
        "assets":{"demo:panel.bbmodel":revision,"demo:textures/panel.png":texture,
                  "demo:card.json":represented},
        "entries":[
            {"id":asset,"key":"demo:sign","schema_version":1,
             "definition":{"kind":"furniture","data":{"rotation":"free",
                "model":{"path":"demo:panel.bbmodel","hash":revision}}}},
            {"id":item,"key":"demo:card","schema_version":1,
             "definition":{"kind":"item","data":{"material":"minecraft:paper",
               "display_name":[{"text":"Panel"}],
               "model":{"path":"demo:card.json","hash":represented}}}}
        ]
    }))?;
    let built = compile(
        &content,
        store.blobs(),
        CompileOptions::new(Target::Java26_4_1),
    )?;
    Ok((
        built,
        Placement {
            position: Position {
                dimension: DIMENSION.into(),
                xyz: [-4., 9., 6.],
            },
            asset,
            item,
            revision,
            transform: [[1., 0., 0., 0.25], [0., 1., 0., 0.], [0., 0., 1., 0.]],
        },
    ))
}

#[test]
fn invisible_furniture_preserves_the_terrain_below_it() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let (built, panel) = panel(&store, [0; 4])?;
    let base = stage(&store, &[(-1, &[(12, "minecraft:stone")])], &built, None)?;
    let mut metadata = maps.metadata(base)?;
    metadata.placements.insert("sign".into(), panel);
    let pinned = maps.stage_metadata(base, &metadata)?.id();
    let config = RenderConfig::default();
    let before = render(&store, base, &config)?;
    let after = render(&store, pinned, &config)?;
    let ground = surface(&store, &before, 1, -1)?.get(252, 6).unwrap();
    assert_eq!(ground.rgba[3], 255);
    assert_eq!(surface(&store, &after, 1, -1)?.get(252, 6), Some(ground));
    assert!(
        detail(&store, &after, -1)?
            .passes
            .iter()
            .flatten()
            .any(|face| face.placement != TERRAIN)
    );
    Ok(())
}

#[test]
fn compiler_baked_furniture_keeps_its_anchor_transform_and_represented_item() -> Result {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let (built, panel) = panel(&store, COLOR)?;
    let base = stage(&store, &[(-1, &[])], &built, None)?;
    let mut metadata = maps.metadata(base)?;
    metadata.placements.insert("sign".into(), panel);
    let pinned = maps.stage_metadata(base, &metadata)?.id();
    let report = render(&store, pinned, &RenderConfig::default())?;
    let mesh = detail(&store, &report, -1)?;
    assert_eq!(mesh.placements, metadata.placements);
    assert_eq!(mesh.passes.each_ref().map(Vec::len), [1, 0, 0]);
    let face = &mesh.passes[0][0];
    assert_ne!(face.placement, TERRAIN);
    assert_eq!(mesh.materials[usize::from(face.material)].average, COLOR);
    assert!(face.vertices.iter().any(|v| v.position == [28.25, 9.5, 6.]));
    Ok(())
}

#[test]
#[ignore = "requires ATOLL_WORLD_CORPUS, ATOLL_VANILLA_CLIENT_JAR and ATOLL_RENDER_OUT"]
fn render_local_corpus() -> Result {
    let paths = env::var_os("ATOLL_WORLD_CORPUS").ok_or("missing ATOLL_WORLD_CORPUS")?;
    let jar = env::var_os("ATOLL_VANILLA_CLIENT_JAR").ok_or("missing ATOLL_VANILLA_CLIENT_JAR")?;
    let output = PathBuf::from(env::var_os("ATOLL_RENDER_OUT").ok_or("missing ATOLL_RENDER_OUT")?);
    fs::create_dir_all(&output)?;
    let config = RenderConfig {
        vanilla: VanillaSource::Local { path: jar.into() },
        ..Default::default()
    };
    let mut worlds = 0;
    for root in env::split_paths(&paths) {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let maps = MapStore::new(store.clone());
        let revision = if root.is_dir() {
            maps.stage_directory(&root)?
        } else {
            maps.stage_zip(fs::File::open(&root)?)?
        }
        .id();
        let start = Instant::now();
        let report = render(&store, revision, &config)?;
        let elapsed = start.elapsed();
        let target = if worlds == 0 {
            output.clone()
        } else {
            output.join(format!("world-{worlds}"))
        };
        fs::create_dir_all(&target)?;
        fs::write(
            target.join("thumbnail.png"),
            store.blobs().get(report.thumbnail)?,
        )?;
        fs::write(
            target.join("isometric.png"),
            store
                .blobs()
                .get(report.isometric.ok_or("missing angle")?)?,
        )?;
        let atlas = store
            .blobs()
            .get(report.atlas.ok_or("missing private atlas")?)?;
        assert_eq!(&atlas[..6], b"ATMA\x01\0");
        let sprites = u16::from_le_bytes([atlas[6], atlas[7]]);
        let mut details: Vec<_> = report.tiles.iter().filter(|r| r.tile.level == 0).collect();
        details.sort_by_key(|r| std::cmp::Reverse(r.coverage.occupied));
        assert!(!details.is_empty(), "expected at least one detailed tile");
        for (index, reference) in details.into_iter().take(4).enumerate() {
            let bytes = store.blobs().get(reference.blob)?;
            Detail::decode(&bytes)?;
            fs::write(target.join(format!("hires-{index}.atmd")), bytes)?;
        }
        let mut levels = BTreeMap::<u8, (usize, u64)>::new();
        for reference in &report.tiles {
            let (count, bytes) = levels.entry(reference.tile.level).or_default();
            *count += 1;
            *bytes += reference.bytes;
        }
        println!(
            "world {worlds}, render {elapsed:.3?}, tiles and bytes per level {levels:?}, {sprites} sprites in {} bytes, {} diagnostics",
            atlas.len(),
            report.diagnostics.len()
        );
        worlds += 1;
    }
    assert!(worlds > 0);
    Ok(())
}

#[test]
fn comparison_normalizes_palette_indices_and_pages_real_block_changes() -> Result {
    use atoll_world::{Compare, ReviewTarget};
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let maps = MapStore::new(store.clone());
    let assets = pack(&store, COLOR)?;
    let base = stage(
        &store,
        &[(-1, &[(0, SOLID), (1, GLASS)]), (0, &[(1, SOLID)])],
        &assets,
        None,
    )?;
    let reordered = stage(
        &store,
        &[(-1, &[(1, GLASS), (0, SOLID)]), (0, &[(1, SOLID)])],
        &assets,
        Some(base),
    )?;
    let mut rows: Vec<Row<'_>> = vec![(-1, &[(0, GLASS), (2, SOLID)]), (0, &[(1, SOLID)])];
    rows.extend((1..=16).map(|x| (x, &[(1, SOLID)][..])));
    let changed = stage(&store, &rows, &assets, Some(reordered))?;
    let pack_only =
        maps.stage_dependencies(changed, pins(&store, &pack(&store, [5, 60, 98, 255])?)?)?;
    let map = store.write(|tx| Ok(maps.create(tx, "local", "Audit", None, &pack_only)?))?;
    let compare = |revision, cursor| {
        maps.compare(
            "local",
            "reviewer",
            Compare {
                target: ReviewTarget {
                    map: map.id,
                    branch: "main".into(),
                    revision,
                },
                base: None,
                cursor,
            },
        )
    };
    let reordered = compare(reordered, None)?;
    assert!(reordered.chunks.is_empty());
    assert!(!reordered.pack && !reordered.metadata);
    let first = compare(changed, None)?;
    assert_eq!(first.chunks.len(), 16);
    let diff = &first.chunks[0];
    assert_eq!(diff.added.positions, [[-14, 5, 6]]);
    assert_eq!(diff.removed.positions, [[-15, 5, 6]]);
    assert_eq!(diff.modified.positions, [[-16, 5, 6]]);
    assert_eq!(
        (diff.added.count, diff.removed.count, diff.modified.count),
        (1, 1, 1)
    );
    assert!(first.next.is_some());
    let last = compare(changed, first.next)?;
    assert_eq!(last.chunks.len(), 1);
    assert_eq!(last.chunks[0].chunk, [16, 0]);
    assert!(last.next.is_none());
    let recolored = compare(pack_only.id(), None)?;
    assert!(recolored.pack && !recolored.metadata && recolored.chunks.is_empty());
    Ok(())
}
